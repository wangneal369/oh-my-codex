//! Observes logical Codex credential operations without inspecting authentication material.

use super::AuthDocument;
use super::AuthDotJson;
use super::AuthStorageBackend;
use super::storage_error;
use omc_config::types::AuthCredentialsStoreMode;
use omc_config::types::AuthKeyringBackendKind;
use std::error::Error;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StoreMode {
    File,
    Auto,
    Keyring,
    Ephemeral,
}

impl StoreMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Auto => "auto",
            Self::Keyring => "keyring",
            Self::Ephemeral => "ephemeral",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Store {
    File,
    DirectKeyring,
    Secrets,
    Ephemeral,
    Multiple,
}

impl Store {
    fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::DirectKeyring => "direct_keyring",
            Self::Secrets => "secrets",
            Self::Ephemeral => "ephemeral",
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
}

impl Operation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Load => "load",
            Self::Save => "save",
            Self::Delete => "delete",
            Self::Cleanup => "cleanup",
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

/// Emits local fallback warnings on drop without recording or exporting any metrics.
#[derive(Debug)]
pub(super) struct StorageTelemetry {
    mode: StoreMode,
    selected_store: Store,
    actual_store: Store,
    operation: Operation,
    secure_outcome: Outcome,
    outcome: Outcome,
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
            secure_error: "none",
        }
    }

    pub(super) fn record_secure_error(&mut self, error: &(dyn Error + 'static)) {
        let mut cause = Some(error);
        while let Some(error) = cause {
            if let Some(error) = error.downcast_ref::<std::io::Error>() {
                if let Some(category) = storage_error::secure_error_kind(error.kind()) {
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

    pub(super) fn record_save_failure(
        &mut self,
        _stage: &'static str,
        _reason: Option<&'static str>,
    ) {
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
        let fallback = match (self.mode, self.actual_store, self.secure_outcome) {
            (StoreMode::Auto, Store::File, Outcome::Error) => "secure_error",
            (StoreMode::Auto, Store::File, Outcome::NotFound) => "secure_entry_missing",
            _ => "none",
        };
        if fallback != "none" {
            tracing::warn!(
                credential_kind = "codex",
                store_mode = self.mode.as_str(),
                selected_store = self.selected_store.as_str(),
                actual_store = self.actual_store.as_str(),
                operation = self.operation.as_str(),
                secure_outcome = self.secure_outcome.as_str(),
                outcome = self.outcome.as_str(),
                fallback_reason = fallback,
                secure_error = self.secure_error,
                storage_phase = "policy",
                originator = "none",
                "credential storage file fallback completed"
            );
        }
    }
}

pub(super) fn keyring_store(kind: AuthKeyringBackendKind) -> Store {
    match kind {
        AuthKeyringBackendKind::Direct => Store::DirectKeyring,
        AuthKeyringBackendKind::Secrets => Store::Secrets,
    }
}

pub(super) fn record_save_attempt(
    telemetry: &mut StorageTelemetry,
    store: Store,
    result: &std::io::Result<()>,
) {
    telemetry.record_save_attempt(store, result);
    if let Err(error) = result {
        let stage = match store {
            Store::DirectKeyring => "keyring_write",
            Store::Secrets => "secrets_write",
            Store::File | Store::Ephemeral | Store::Multiple => return,
        };
        record_secure_failure(telemetry, error, stage);
    }
}

fn record_secure_failure(
    telemetry: &mut StorageTelemetry,
    error: &std::io::Error,
    stage: &'static str,
) {
    telemetry.record_secure_error(error);
    let (stage, reason) = storage_error::save_failure(error, stage);
    telemetry.record_save_failure(stage, reason);
}

pub(super) fn record_save_read_error(
    telemetry: &mut StorageTelemetry,
    kind: AuthKeyringBackendKind,
    error: &std::io::Error,
) {
    telemetry.record_save_attempt(keyring_store(kind), &Err(error));
    record_secure_failure(telemetry, error, "document_load");
}

pub(super) fn load_for_sign_in(
    secure: &dyn AuthStorageBackend,
    mode: AuthCredentialsStoreMode,
    kind: AuthKeyringBackendKind,
) -> std::io::Result<Option<AuthDocument>> {
    // Leave the guard empty when the subsequent write will record this save.
    let mut telemetry = telemetry(mode, kind, Operation::Save);
    secure.load_document().inspect_err(|error| {
        if !storage_error::is_invalid_json(error) {
            record_save_read_error(&mut telemetry, kind, error);
        }
    })
}

pub(super) fn telemetry(
    mode: AuthCredentialsStoreMode,
    kind: AuthKeyringBackendKind,
    operation: Operation,
) -> StorageTelemetry {
    let mode = match mode {
        AuthCredentialsStoreMode::File => StoreMode::File,
        AuthCredentialsStoreMode::Auto => StoreMode::Auto,
        AuthCredentialsStoreMode::Keyring => StoreMode::Keyring,
        AuthCredentialsStoreMode::Ephemeral => StoreMode::Ephemeral,
    };
    StorageTelemetry::new(mode, keyring_store(kind), operation)
}

pub(super) fn observe(
    inner: Arc<dyn AuthStorageBackend>,
    mode: AuthCredentialsStoreMode,
    kind: AuthKeyringBackendKind,
) -> Arc<dyn AuthStorageBackend> {
    // Auto records both attempts together so file fallback cannot hide a secure-store failure.
    if mode == AuthCredentialsStoreMode::Auto {
        return inner;
    }
    Arc::new(ObservedStorage { inner, mode, kind })
}

#[derive(Debug)]
struct ObservedStorage {
    inner: Arc<dyn AuthStorageBackend>,
    mode: AuthCredentialsStoreMode,
    kind: AuthKeyringBackendKind,
}

impl ObservedStorage {
    fn store(&self) -> Store {
        match self.mode {
            AuthCredentialsStoreMode::File => Store::File,
            AuthCredentialsStoreMode::Ephemeral => Store::Ephemeral,
            AuthCredentialsStoreMode::Keyring | AuthCredentialsStoreMode::Auto => {
                keyring_store(self.kind)
            }
        }
    }
}

impl AuthStorageBackend for ObservedStorage {
    fn persistent_home(&self) -> Option<&std::path::Path> {
        self.inner.persistent_home()
    }

    fn load(&self) -> std::io::Result<Option<AuthDotJson>> {
        self.load_active(/*enabled*/ false)
    }

    fn load_active(&self, enabled: bool) -> std::io::Result<Option<AuthDotJson>> {
        let mut telemetry = telemetry(self.mode, self.kind, Operation::Load);
        let result = self.inner.load_active(enabled);
        telemetry.record_load_attempt(self.store(), &result);
        if self.mode == AuthCredentialsStoreMode::Keyring
            && let Err(error) = &result
        {
            telemetry.record_secure_error(error);
        }
        result
    }
    fn save(&self, auth: &AuthDotJson) -> std::io::Result<()> {
        let mut telemetry = telemetry(self.mode, self.kind, Operation::Save);
        let result = self.inner.save(auth);
        record_save_attempt(&mut telemetry, self.store(), &result);
        result
    }
    fn load_document(&self) -> std::io::Result<Option<AuthDocument>> {
        self.inner.load_document()
    }

    fn load_document_for_sign_in(&self) -> std::io::Result<Option<AuthDocument>> {
        if self.mode == AuthCredentialsStoreMode::Keyring {
            load_for_sign_in(self.inner.as_ref(), self.mode, self.kind)
        } else {
            self.inner.load_document()
        }
    }

    fn save_linked(&self, auth: &AuthDocument) -> std::io::Result<()> {
        let mut telemetry = telemetry(self.mode, self.kind, Operation::Save);
        let result = self.inner.save_linked(auth);
        record_save_attempt(&mut telemetry, self.store(), &result);
        result
    }

    fn edit_document(&self, edit: &mut super::DocumentEdit<'_>) -> std::io::Result<()> {
        let mut telemetry = telemetry(self.mode, self.kind, Operation::Save);
        // An edit counts as one save even if the read or the edit itself fails.
        let mut stage = "document_load";
        let result = self.inner.edit_document(&mut |document| {
            stage = "document_edit";
            edit(document)?;
            stage = if document.is_some() {
                "document_write"
            } else {
                "document_delete"
            };
            Ok(())
        });
        telemetry.record_save_attempt(self.store(), &result);
        if self.mode == AuthCredentialsStoreMode::Keyring
            && let Err(error) = &result
        {
            let (stage, reason) = storage_error::save_failure(error, stage);
            telemetry.record_save_failure(stage, reason);
        }
        result
    }

    fn delete_for_logout(&self, grants: Option<&mut Vec<AuthDotJson>>) -> std::io::Result<bool> {
        let store = match self.mode {
            AuthCredentialsStoreMode::File | AuthCredentialsStoreMode::Ephemeral => self.store(),
            AuthCredentialsStoreMode::Auto | AuthCredentialsStoreMode::Keyring => Store::Multiple,
        };
        let mut telemetry = telemetry(self.mode, self.kind, Operation::Delete);
        let result = self.inner.delete_for_logout(grants);
        telemetry.record_delete_attempt(store, &result);
        result
    }
}
