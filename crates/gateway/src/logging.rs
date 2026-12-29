//! Secret-redacting Gateway diagnostics and model-call audit logs.

use crate::sync_util::UnpoisonedMutexExt;
use std::sync::{Arc, Mutex};

use monoharness_protocol::Time;
use monoharness_protocol::redact::PreparedRedactor;
use monoharness_reason::{ModelCallRecord, ProviderSecrets, SecretString, redact_secrets_prepared};
use serde::{Deserialize, Serialize};

/// Severity level for Gateway diagnostic entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

/// Structured, secret-redacted Gateway diagnostic record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticRecord {
    pub timestamp_ms: Time,
    pub level: LogLevel,
    pub component: String,
    pub message: String,
}

struct DiagnosticSecrets {
    list: Vec<SecretString>,
    redactor: PreparedRedactor,
}

impl Default for DiagnosticSecrets {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            redactor: PreparedRedactor::default(),
        }
    }
}

impl DiagnosticSecrets {
    fn new(list: Vec<SecretString>) -> Self {
        let refs: Vec<&str> = list.iter().map(SecretString::expose).collect();
        let redactor = PreparedRedactor::new(&refs);
        Self { list, redactor }
    }

    fn push_if_new(&mut self, secret: SecretString) -> bool {
        if secret.is_empty() || self.list.iter().any(|existing| existing == &secret) {
            return false;
        }
        self.list.push(secret);
        true
    }

    fn rebuild(&mut self) {
        let refs: Vec<&str> = self.list.iter().map(SecretString::expose).collect();
        self.redactor = PreparedRedactor::new(&refs);
    }
}

/// Thread-safe Gateway diagnostic and audit sink that scrubs all secrets before recording.
#[derive(Clone, Default)]
pub struct DiagnosticSink {
    secrets: Arc<Mutex<DiagnosticSecrets>>,
    records: Arc<Mutex<Vec<DiagnosticRecord>>>,
    model_calls: Arc<Mutex<Vec<ModelCallRecord>>>,
    emit_stderr: bool,
    mirror: Arc<Mutex<Option<DiagnosticMirror>>>,
}

/// Callback receiving every redacted [`DiagnosticRecord`] as it is logged.
pub type DiagnosticMirror = Arc<dyn Fn(&DiagnosticRecord) + Send + Sync>;

impl std::fmt::Debug for DiagnosticSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiagnosticSink")
            .field(
                "record_count",
                &self.records.lock().map(|r| r.len()).unwrap_or(0),
            )
            .field(
                "model_call_count",
                &self.model_calls.lock().map(|m| m.len()).unwrap_or(0),
            )
            .finish()
    }
}

impl DiagnosticSink {
    /// Creates an in-memory redacting diagnostic sink (suitable for tests and embedded runtimes).
    #[must_use]
    pub fn new(secrets: &ProviderSecrets) -> Self {
        let cloned: Vec<SecretString> = secrets.all_secrets().into_iter().cloned().collect();
        Self {
            secrets: Arc::new(Mutex::new(DiagnosticSecrets::new(cloned))),
            records: Arc::new(Mutex::new(Vec::new())),
            model_calls: Arc::new(Mutex::new(Vec::new())),
            emit_stderr: false,
            mirror: Arc::new(Mutex::new(None)),
        }
    }

    /// Installs a callback mirroring every future redacted record (e.g. into the runtime log).
    pub fn set_mirror(&self, mirror: DiagnosticMirror) {
        *self.mirror.lock_unpoisoned("diagnostic mirror lock") = Some(mirror);
    }

    /// Registers additional secrets to scrub from all future log lines.
    pub fn register_secrets(&self, secrets: &ProviderSecrets) {
        let mut guard = self.secrets.lock_unpoisoned("diagnostic secrets lock");
        let mut changed = false;
        for sec in secrets.all_secrets() {
            changed |= guard.push_if_new(sec.clone());
        }
        if changed {
            guard.rebuild();
        }
    }

    /// Registers a single secret (such as an attachment master key) for output redaction.
    pub fn register_secret(&self, secret: &SecretString) {
        if secret.is_empty() {
            return;
        }
        let mut guard = self.secrets.lock_unpoisoned("diagnostic secrets lock");
        if guard.push_if_new(secret.clone()) {
            guard.rebuild();
        }
    }

    /// Registers multiple raw secret string values (such as `[env]` plugin secrets) for output redaction.
    pub fn register_secret_values<'a>(&self, values: impl IntoIterator<Item = &'a str>) {
        let mut guard = self.secrets.lock_unpoisoned("diagnostic secrets lock");
        let mut changed = false;
        for raw in values {
            if !raw.is_empty() {
                changed |= guard.push_if_new(SecretString::new(raw.to_owned()));
            }
        }
        if changed {
            guard.rebuild();
        }
    }

    /// Scrubs all registered secrets and common token shapes from `text`.
    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        let guard = self.secrets.lock_unpoisoned("diagnostic secrets lock");
        redact_secrets_prepared(text, &guard.redactor)
    }

    /// Records a diagnostic event after redacting any secret material.
    pub fn log(
        &self,
        timestamp_ms: Time,
        level: LogLevel,
        component: impl Into<String>,
        message: &str,
    ) {
        let component = component.into();
        let redacted_msg = self.redact(message);
        if self.emit_stderr {
            let lvl = match level {
                LogLevel::Info => "INFO",
                LogLevel::Warn => "WARN",
                LogLevel::Error => "ERROR",
            };
            eprintln!(
                "[{lvl}][{component}][{}] {redacted_msg}",
                timestamp_ms.as_millis()
            );
        }
        let record = DiagnosticRecord {
            timestamp_ms,
            level,
            component,
            message: redacted_msg,
        };
        let mirror = self
            .mirror
            .lock_unpoisoned("diagnostic mirror lock")
            .clone();
        if let Some(mirror) = mirror {
            mirror(&record);
        }
        self.records
            .lock_unpoisoned("diagnostic records lock")
            .push(record);
    }

    /// Records a completed or failed [`ModelCallRecord`] (with model name scrubbed defensively).
    pub fn record_model_call(&self, mut record: ModelCallRecord) {
        record.model = self.redact(&record.model);
        self.model_calls
            .lock_unpoisoned("diagnostic model_calls lock")
            .push(record);
    }

    /// Returns a snapshot of all recorded diagnostic entries.
    #[must_use]
    pub fn records(&self) -> Vec<DiagnosticRecord> {
        self.records
            .lock_unpoisoned("diagnostic records lock")
            .clone()
    }

    /// Returns a snapshot of all recorded model-call audit records.
    #[must_use]
    pub fn model_calls(&self) -> Vec<ModelCallRecord> {
        self.model_calls
            .lock_unpoisoned("diagnostic model_calls lock")
            .clone()
    }
}
