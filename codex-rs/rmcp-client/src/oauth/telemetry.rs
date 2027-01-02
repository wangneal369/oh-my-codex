//! Maps MCP storage policy, pinned stores, and typed failures to local fallback diagnostics.

use super::EnabledStoreMode;
use super::OAuthKeyringLoadError;
use super::OAuthStoreLockFailure;
use super::ResolvedOAuthCredentialStore;
use super::resolved_store::Backend;
use omc_config::types::AuthKeyringBackendKind;
use std::error::Error;
use std::io::ErrorKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StoreMode {
    File,
    Auto,
    Keyring,
}

impl StoreMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Auto => "auto",
            Self::Keyring => "keyring",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Store {
    File,
    DirectKeyring,
    Secrets,
    Multiple,
}

impl Store {
    fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::DirectKeyring => "direct_keyring",
            Self::Secrets => "secrets",
            Self::Multiple => "multiple",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Operation {
    Load,
    Save,
    Delete,
    Cleanup,
    RefreshPersist,
}

impl Operation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Load => "load",
            Self::Save => "save",
            Self::Delete => "delete",
            Self::Cleanup => "cleanup",
            Self::RefreshPersist => "refresh_persist",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    NotAttempted,
    Success,
    NotFound,
    Error,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::NotAttempted => "not_attempted",
            Self::Success => "success",
            Self::NotFound => "not_found",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StoragePhase {
    Policy,
    Pinned,
}

impl StoragePhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Policy => "policy",
            Self::Pinned => "pinned",
        }
    }
}

fn secure_error_kind(kind: ErrorKind) -> Option<&'static str> {
    match kind {
        ErrorKind::PermissionDenied => Some("access_denied"),
        ErrorKind::NotConnected => Some("unavailable"),
        ErrorKind::WouldBlock => Some("locked"),
        ErrorKind::Unsupported => Some("unsupported"),
        ErrorKind::TimedOut => Some("timeout"),
        _ => None,
    }
}

#[derive(Debug)]
pub(super) struct StorageTelemetry {
    mode: StoreMode,
    selected_store: Store,
    actual_store: Store,
    operation: Operation,
    secure_outcome: Outcome,
    outcome: Outcome,
    phase: StoragePhase,
    secure_error: &'static str,
}

impl StorageTelemetry {
    fn new(mode: StoreMode, selected_store: Store, operation: Operation) -> Self {
        Self {
            mode,
            selected_store,
            actual_store: selected_store,
            operation,
            secure_outcome: Outcome::NotAttempted,
            outcome: Outcome::NotAttempted,
            phase: StoragePhase::Policy,
            secure_error: "none",
        }
    }

    fn with_phase(mut self, phase: StoragePhase) -> Self {
        self.phase = phase;
        self
    }

    fn record_secure_error_inner(&mut self, error: &(dyn Error + 'static)) {
        let mut cause = Some(error);
        while let Some(error) = cause {
            if let Some(error) = error.downcast_ref::<std::io::Error>() {
                if let Some(category) = secure_error_kind(error.kind()) {
                    self.secure_error = category;
                    return;
                }
                cause = error.get_ref().map(|error| error as &dyn Error);
            } else {
                cause = error.source();
            }
        }
        self.secure_error = "other";
    }

    pub(super) fn record_load_attempt<T, E>(&mut self, store: Store, result: &Result<Option<T>, E>) {
        let outcome = match result {
            Ok(Some(_)) => Outcome::Success,
            Ok(None) => Outcome::NotFound,
            Err(_) => Outcome::Error,
        };
        self.record_attempt(store, outcome);
    }

    pub(super) fn record_save_attempt<E>(&mut self, store: Store, result: &Result<(), E>) {
        let outcome = match result {
            Ok(()) => Outcome::Success,
            Err(_) => Outcome::Error,
        };
        self.record_attempt(store, outcome);
    }

    pub(super) fn record_delete_attempt<E>(&mut self, store: Store, result: &Result<bool, E>) {
        let outcome = match result {
            Ok(true) => Outcome::Success,
            Ok(false) => Outcome::NotFound,
            Err(_) => Outcome::Error,
        };
        self.record_attempt(store, outcome);
    }

    fn record_attempt(&mut self, store: Store, outcome: Outcome) {
        self.actual_store = store;
        self.outcome = outcome;
        if matches!(store, Store::DirectKeyring | Store::Secrets) {
            self.secure_outcome = outcome;
            if outcome != Outcome::Error {
                self.secure_error = "none";
            } else if self.secure_error == "none" {
                self.secure_error = "other";
            }
        }
    }
}

impl Drop for StorageTelemetry {
    fn drop(&mut self) {
        if self.outcome == Outcome::NotAttempted {
            return;
        }
        let fallback = match (
            self.mode,
            self.phase,
            self.actual_store,
            self.secure_outcome,
        ) {
            (StoreMode::Auto, StoragePhase::Policy, Store::File, Outcome::Error) => "secure_error",
            (StoreMode::Auto, StoragePhase::Policy, Store::File, Outcome::NotFound) => {
                "secure_entry_missing"
            }
            _ => "none",
        };
        if fallback != "none" {
            tracing::warn!(
                credential_kind = "mcp",
                store_mode = self.mode.as_str(),
                selected_store = self.selected_store.as_str(),
                actual_store = self.actual_store.as_str(),
                operation = self.operation.as_str(),
                secure_outcome = self.secure_outcome.as_str(),
                outcome = self.outcome.as_str(),
                fallback_reason = fallback,
                secure_error = self.secure_error,
                storage_phase = self.phase.as_str(),
                originator = "none",
                "credential storage file fallback completed"
            );
        }
    }
}

/// Preserve aggregate-lock categories even when a transparent load error hides their source.
pub(super) fn record_secure_error(
    observation: &mut StorageTelemetry,
    error: &(dyn Error + 'static),
) {
    let mut cause = Some(error);
    while let Some(current) = cause {
        let lock = match current.downcast_ref::<OAuthKeyringLoadError>() {
            Some(OAuthKeyringLoadError::StoreLock(lock)) => Some(lock),
            Some(OAuthKeyringLoadError::Backend(_)) | None => {
                current.downcast_ref::<OAuthStoreLockFailure>()
            }
        };
        if let Some(OAuthStoreLockFailure::Timeout {
            acquire_timeout, ..
        }) = lock
        {
            let kind = if acquire_timeout.is_zero() {
                ErrorKind::WouldBlock
            } else {
                ErrorKind::TimedOut
            };
            observation.record_secure_error_inner(&std::io::Error::from(kind));
            return;
        }
        cause = current.source();
    }
    observation.record_secure_error_inner(error);
}

pub(super) fn keyring(kind: AuthKeyringBackendKind) -> Store {
    match kind {
        AuthKeyringBackendKind::Direct => Store::DirectKeyring,
        AuthKeyringBackendKind::Secrets => Store::Secrets,
    }
}

pub(super) fn store(store: ResolvedOAuthCredentialStore) -> Store {
    match store.backend {
        Backend::File => Store::File,
        Backend::Keyring(kind) => keyring(kind),
    }
}

pub(super) fn policy(
    mode: EnabledStoreMode,
    kind: AuthKeyringBackendKind,
    operation: Operation,
) -> StorageTelemetry {
    StorageTelemetry::new(store_mode(mode), keyring(kind), operation)
}

pub(super) fn resolved(
    source: ResolvedOAuthCredentialStore,
    operation: Operation,
) -> StorageTelemetry {
    StorageTelemetry::new(store_mode(source.mode), keyring(source.kind), operation)
        .with_phase(StoragePhase::Pinned)
}

fn store_mode(mode: EnabledStoreMode) -> StoreMode {
    match mode {
        EnabledStoreMode::File => StoreMode::File,
        EnabledStoreMode::Auto => StoreMode::Auto,
        EnabledStoreMode::Keyring => StoreMode::Keyring,
    }
}
