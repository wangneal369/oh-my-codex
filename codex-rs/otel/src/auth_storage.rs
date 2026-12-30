//! Credential-storage classifications with no-op metrics and local fallback diagnostics.

use std::error::Error;
use std::future::Future;
use strum_macros::AsRefStr;

/// A bounded client identity retained for auth-storage callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthStorageOriginator(&'static str);

impl AuthStorageOriginator {
    pub fn from_client_name(name: &str) -> Self {
        let name = match name {
            "Codex Desktop" => "codex_desktop",
            _ => name,
        };
        Self(crate::bounded_originator_tag_value(name))
    }

    pub fn current() -> Self {
        Self("none")
    }

    pub fn as_str(self) -> &'static str {
        self.0
    }

    pub async fn scope<F: Future>(self, future: F) -> F::Output {
        future.await
    }

    pub fn sync_scope<R>(self, operation: impl FnOnce() -> R) -> R {
        operation()
    }
}

#[derive(Clone, Copy, Debug, AsRefStr)]
#[strum(serialize_all = "snake_case")]
pub enum CredentialKind {
    Codex,
    Mcp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, AsRefStr)]
#[strum(serialize_all = "snake_case")]
pub enum StoreMode {
    File,
    Auto,
    Keyring,
    Ephemeral,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, AsRefStr)]
#[strum(serialize_all = "snake_case")]
pub enum Store {
    File,
    DirectKeyring,
    Secrets,
    Ephemeral,
    Multiple,
}

#[derive(Clone, Copy, Debug, AsRefStr)]
#[strum(serialize_all = "snake_case")]
pub enum Operation {
    Load,
    Save,
    Delete,
    Cleanup,
    RefreshPersist,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, AsRefStr)]
#[strum(serialize_all = "snake_case")]
enum Outcome {
    NotAttempted,
    Success,
    NotFound,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, AsRefStr)]
#[strum(serialize_all = "snake_case")]
pub enum StoragePhase {
    Policy,
    Pinned,
}

/// Stable secure-store categories retained for callers.
pub fn secure_error_kind(kind: std::io::ErrorKind) -> Option<&'static str> {
    match kind {
        std::io::ErrorKind::PermissionDenied => Some("access_denied"),
        std::io::ErrorKind::NotConnected => Some("unavailable"),
        std::io::ErrorKind::WouldBlock => Some("locked"),
        std::io::ErrorKind::Unsupported => Some("unsupported"),
        std::io::ErrorKind::TimedOut => Some("timeout"),
        _ => None,
    }
}

/// Emits local fallback warnings on drop without recording or exporting any metrics.
#[derive(Debug)]
pub struct StorageTelemetry {
    credential_kind: CredentialKind,
    mode: StoreMode,
    selected_store: Store,
    actual_store: Store,
    operation: Operation,
    secure_outcome: Outcome,
    outcome: Outcome,
    phase: StoragePhase,
    secure_error: &'static str,
    originator: AuthStorageOriginator,
}

impl StorageTelemetry {
    pub fn new(
        credential_kind: CredentialKind,
        mode: StoreMode,
        selected_store: Store,
        operation: Operation,
        originator: AuthStorageOriginator,
    ) -> Self {
        Self {
            credential_kind,
            mode,
            selected_store,
            actual_store: selected_store,
            operation,
            secure_outcome: Outcome::NotAttempted,
            outcome: Outcome::NotAttempted,
            phase: StoragePhase::Policy,
            secure_error: "none",
            originator,
        }
    }

    pub fn with_phase(mut self, phase: StoragePhase) -> Self {
        self.phase = phase;
        self
    }

    pub fn record_secure_error(&mut self, error: &(dyn Error + 'static)) {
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

    pub fn record_save_failure(&mut self, _stage: &'static str, _reason: Option<&'static str>) {}

    pub fn record_load_attempt<T, E>(&mut self, store: Store, result: &Result<Option<T>, E>) {
        let outcome = match result {
            Ok(Some(_)) => Outcome::Success,
            Ok(None) => Outcome::NotFound,
            Err(_) => Outcome::Error,
        };
        self.record_attempt(store, outcome);
    }

    pub fn record_save_attempt<E>(&mut self, store: Store, result: &Result<(), E>) {
        let outcome = match result {
            Ok(()) => Outcome::Success,
            Err(_) => Outcome::Error,
        };
        self.record_attempt(store, outcome);
    }

    pub fn record_delete_attempt<E>(&mut self, store: Store, result: &Result<bool, E>) {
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
                credential_kind = self.credential_kind.as_ref(),
                store_mode = self.mode.as_ref(),
                selected_store = self.selected_store.as_ref(),
                actual_store = self.actual_store.as_ref(),
                operation = self.operation.as_ref(),
                secure_outcome = self.secure_outcome.as_ref(),
                outcome = self.outcome.as_ref(),
                fallback_reason = fallback,
                secure_error = self.secure_error,
                storage_phase = self.phase.as_ref(),
                originator = self.originator.as_str(),
                "credential storage file fallback completed"
            );
        }
    }
}
