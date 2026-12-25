//! Scope-keyed `BLAKE3` AEAD-at-rest attachment custody, `<= 256 KiB` inline stripping,
//! `blob/put`/`blob/get` staging (10 minutes, SHA-256 verification), SQLite `attachment_refs`,
//! and synchronous `hard_forget` cascade erasure (`4.4`, `R-37`).

use crate::sync_util::UnpoisonedMutexExt;
use core::fmt;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chacha20poly1305::aead::{Aead, Generate, Key, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use monoharness_protocol::{
    ActorId, AttachmentHandle, BlobGetParams, BlobGetResult, BlobPutParams, BlobPutResult, BodyId,
    EventId, MAX_INLINE_ATTACHMENT_BYTES, MetaValue, ModalitySlot, OpaquePayload, Percept, PlaceId,
    Time, Waist2Error,
};
use monoharness_reason::{AttachmentBlobStore, AttachmentError, EMBEDDING_GEMMA_2_VER};
use rusqlite::{Connection, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::clock::Clock;
use crate::seams::SeamError;
use crate::secrets::AttachmentSecrets;

/// Default out-of-band staging TTL (10 minutes).
pub const STAGING_TTL_MS: u64 = 600_000;

/// Default persisted attachment handle expiry (`365` days if not specified).
pub const DEFAULT_CUSTODY_TTL_MS: u64 = 365 * 24 * 3600 * 1_000;

/// Maximum accepted owner-staged upload size (WebUI-first chat attachments: 50 MiB).
pub const MAX_UPLOAD_ATTACHMENT_BYTES: usize = monoharness_protocol::MAX_FILE_BYTES as usize;

/// Pictures, the only attachments that go to the model as they are. Files are read with tools.
pub const PASSTHROUGH_IMAGE_MIME_TYPES: [&str; 4] =
    ["image/png", "image/jpeg", "image/webp", "image/gif"];

const ATTACHMENTS_DIR_NAME: &str = "attachments";
const STAGING_DIR_NAME: &str = "_staging";
const ATTACHMENTS_DB_FILENAME: &str = "attachments.db";
const AEAD_FILE_MAGIC: &[u8; 5] = b"MAGA1";
const AEAD_NONCE_LEN: usize = 24;
const AEAD_TAG_LEN: usize = 16;
const SCOPE_META_KEY: &str = "scope_id";
const NAMESPACED_SCOPE_META_KEY: &str = "monoharness.scope_id";

/// Errors returned by the Gateway attachment custody store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachmentCustodyError {
    MissingMasterKey,
    EntropyFailure(String),
    Io {
        path: String,
        detail: String,
    },
    Sqlite(String),
    InlineLimitExceeded {
        byte_len: usize,
        max_bytes: usize,
    },
    NotFound {
        scope_id: String,
        handle_id: String,
    },
    Expired {
        handle_id: String,
        expires_at_ms: Time,
        now_ms: Time,
    },
    AeadTamper {
        path: String,
        detail: String,
    },
    HashMismatch {
        expected: String,
        actual: String,
    },
    InvalidScope(String),
}

impl fmt::Display for AttachmentCustodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingMasterKey => f.write_str(
                "attachment AEAD master key missing; configure [attachments].master_key in secrets.toml or MONOHARNESS_ATTACHMENT_MASTER_KEY",
            ),
            Self::EntropyFailure(detail) => write!(f, "CSPRNG error: {detail}"),
            Self::Io { path, detail } => write!(f, "attachment I/O error at '{path}': {detail}"),
            Self::Sqlite(detail) => write!(f, "attachment sqlite error: {detail}"),
            Self::InlineLimitExceeded {
                byte_len,
                max_bytes,
            } => write!(
                f,
                "inline payload {byte_len} bytes exceeds {max_bytes}-byte limit; transfer via blob/put instead"
            ),
            Self::NotFound {
                scope_id,
                handle_id,
            } => write!(
                f,
                "attachment '{handle_id}' not found in scope '{scope_id}'"
            ),
            Self::Expired {
                handle_id,
                expires_at_ms,
                now_ms,
            } => write!(
                f,
                "attachment '{handle_id}' expired at {expires_at_ms} (now {now_ms})"
            ),
            Self::AeadTamper { path, detail } => write!(
                f,
                "AEAD authentication/integrity failure for '{path}': {detail}"
            ),
            Self::HashMismatch { expected, actual } => {
                write!(f, "hash mismatch: expected {expected}, got {actual}")
            }
            Self::InvalidScope(msg) => write!(f, "invalid attachment scope: {msg}"),
        }
    }
}

impl std::error::Error for AttachmentCustodyError {}

/// Zeroizing 32-byte master key loaded from the secrets layer (`secrets.toml` / env)
/// or generated via OS CSPRNG for ephemeral/test stores.
#[derive(Clone)]
pub struct AttachmentMasterKey([u8; 32]);

impl AttachmentMasterKey {
    /// Derives the 32-byte master key from [`AttachmentSecrets`] (never hardcoded in repo).
    pub fn from_secrets(secrets: &AttachmentSecrets) -> Result<Self, AttachmentCustodyError> {
        let Some(raw) = &secrets.master_key else {
            return Err(AttachmentCustodyError::MissingMasterKey);
        };
        Ok(Self::from_secret_str(raw.expose()))
    }

    /// Derives a 32-byte master key from a secret string (64-hex raw key or BLAKE3 KDF).
    #[must_use]
    pub fn from_secret_str(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.len() == 64
            && let Some(decoded) = decode_hex_32(trimmed)
        {
            return Self(decoded);
        }
        let derived = blake3::derive_key("monoharness.attachments.master.v1", trimmed.as_bytes());
        Self(derived)
    }

    /// Generates a fresh 256-bit random master key via OS CSPRNG (for tests / ephemeral runs).
    pub fn generate_ephemeral() -> Result<Self, AttachmentCustodyError> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)
            .map_err(|e| AttachmentCustodyError::EntropyFailure(e.to_string()))?;
        Ok(Self(bytes))
    }

    /// Derives a scope-specific 32-byte salt for `blake3::keyed_hash`.
    fn scope_salt(&self, scope_id: &str) -> [u8; 32] {
        derive_scoped_subkey(&self.0, b"monoharness.attachments.scope_salt.v1", scope_id)
    }

    /// Derives a scope-specific 32-byte `XChaCha20Poly1305` key.
    fn scope_aead_key(&self, scope_id: &str) -> [u8; 32] {
        derive_scoped_subkey(&self.0, b"monoharness.attachments.aead_key.v1", scope_id)
    }

    /// Derives the staging AEAD key.
    fn staging_aead_key(&self) -> [u8; 32] {
        derive_scoped_subkey(
            &self.0,
            b"monoharness.attachments.staging_aead.v1",
            "_staging",
        )
    }
}

impl Drop for AttachmentMasterKey {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

impl fmt::Debug for AttachmentMasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AttachmentMasterKey([REDACTED])")
    }
}

/// Audit summary returned by synchronous [`AttachmentStore::hard_forget`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HardForgetAttachmentReport {
    pub removed_refs: usize,
    pub wiped_blobs: usize,
    pub wiped_staged_blobs: usize,
    pub wiped_cache_entries: usize,
    pub overwritten_bytes: u64,
}

/// Scope-keyed `BLAKE3` + `XChaCha20Poly1305` AEAD attachment store backed by SQLite
/// `attachment_refs` and synchronous `hard_forget` wiping (`4.4`).
pub struct AttachmentStore {
    root_dir: PathBuf,
    master_key: AttachmentMasterKey,
    conn: Connection,
    decoded_cache: BTreeMap<(String, String), Vec<u8>>,
    next_staging_seq: u64,
    /// Name and type of staged blobs, while they are kept.
    staged_names: BTreeMap<String, (Option<String>, Option<String>)>,
    /// Where a staged blob was sent to, and the handle it got. It can be taken only once.
    sent: BTreeMap<String, (PlaceId, String)>,
    default_embed_model_ver: String,
}

impl fmt::Debug for AttachmentStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttachmentStore")
            .field("root_dir", &self.root_dir)
            .field("cached_entries", &self.decoded_cache.len())
            .finish()
    }
}

impl Drop for AttachmentStore {
    fn drop(&mut self) {
        for (_, mut bytes) in std::mem::take(&mut self.decoded_cache) {
            zero_bytes(&mut bytes);
        }
    }
}

impl AttachmentStore {
    /// Opens or initializes an [`AttachmentStore`] under `root_dir` (`<root_dir>/attachments/`).
    pub fn open(
        root_dir: impl Into<PathBuf>,
        master_key: AttachmentMasterKey,
    ) -> Result<Self, AttachmentCustodyError> {
        let root_dir = root_dir.into();
        let att_dir = root_dir.join(ATTACHMENTS_DIR_NAME);
        let staging_dir = att_dir.join(STAGING_DIR_NAME);
        fs::create_dir_all(&staging_dir).map_err(|e| AttachmentCustodyError::Io {
            path: staging_dir.display().to_string(),
            detail: e.to_string(),
        })?;

        let db_path = att_dir.join(ATTACHMENTS_DB_FILENAME);
        let conn = Connection::open(&db_path)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = FULL;
            PRAGMA secure_delete = ON;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS attachment_blobs (
                scope_id TEXT NOT NULL,
                blob_hex TEXT NOT NULL,
                handle_id TEXT UNIQUE NOT NULL,
                modality_slot TEXT NOT NULL,
                byte_len INTEGER NOT NULL,
                sha256_hex TEXT NOT NULL,
                rel_path TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL,
                expires_at_ms INTEGER NOT NULL,
                filename TEXT,
                mime_type TEXT,
                PRIMARY KEY (scope_id, blob_hex)
            );

            CREATE TABLE IF NOT EXISTS attachment_refs (
                ref_id INTEGER PRIMARY KEY AUTOINCREMENT,
                scope_id TEXT NOT NULL,
                blob_hex TEXT NOT NULL,
                handle_id TEXT NOT NULL,
                event_id INTEGER,
                actor_id TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_att_refs_scope_hex
                ON attachment_refs(scope_id, blob_hex);
            CREATE INDEX IF NOT EXISTS idx_att_refs_actor
                ON attachment_refs(actor_id);
            CREATE INDEX IF NOT EXISTS idx_att_refs_event
                ON attachment_refs(event_id);

            CREATE TABLE IF NOT EXISTS staged_blobs (
                blob_ref TEXT PRIMARY KEY,
                scope_id TEXT,
                sha256_hex TEXT NOT NULL,
                byte_len INTEGER NOT NULL,
                rel_path TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL,
                expires_at_ms INTEGER NOT NULL
            );
            ",
        )
        .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;

        // Idempotent migration for stores created before `filename`/`mime_type` columns existed.
        for col_sql in [
            "ALTER TABLE attachment_blobs ADD COLUMN filename TEXT",
            "ALTER TABLE attachment_blobs ADD COLUMN mime_type TEXT",
        ] {
            if let Err(err) = conn.execute_batch(col_sql) {
                let msg = err.to_string();
                if !msg.contains("duplicate column") {
                    return Err(AttachmentCustodyError::Sqlite(msg));
                }
            }
        }

        Ok(Self {
            root_dir,
            master_key,
            conn,
            decoded_cache: BTreeMap::new(),
            next_staging_seq: 1,
            staged_names: BTreeMap::new(),
            sent: BTreeMap::new(),
            default_embed_model_ver: EMBEDDING_GEMMA_2_VER.to_owned(),
        })
    }

    /// Returns the data root this store was opened on.
    #[must_use]
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Returns the attachments directory `<root_dir>/attachments`.
    #[must_use]
    pub fn attachments_dir(&self) -> PathBuf {
        self.root_dir.join(ATTACHMENTS_DIR_NAME)
    }

    /// Computes the scope-keyed `BLAKE3` hex digest and canonical relative path
    /// `attachments/<scope_id>/<prefix>/<hex>`.
    pub fn scoped_digest_and_rel_path(
        &self,
        scope_id: &str,
        plaintext: &[u8],
    ) -> Result<(String, PathBuf), AttachmentCustodyError> {
        let dir_scope = sanitize_scope_dir(scope_id)?;
        let salt = self.master_key.scope_salt(scope_id);
        let hex = blake3::keyed_hash(&salt, plaintext).to_hex().to_string();
        let prefix = &hex[..2];
        let rel = PathBuf::from(ATTACHMENTS_DIR_NAME)
            .join(dir_scope)
            .join(prefix)
            .join(&hex);
        Ok((hex, rel))
    }

    /// Stores inline media bytes (`<= 256 KiB`) into `attachments/<scope_id>/<prefix>/<hex>`
    /// encrypted with AEAD at rest, registers `attachment_refs`, and returns an opaque [`AttachmentHandle`].
    ///
    /// Rejects any inline payload larger than `256 KiB` (`MAX_INLINE_ATTACHMENT_BYTES`).
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_inline_bytes(
        &mut self,
        scope_id: &str,
        actor_id: &ActorId,
        event_id: Option<EventId>,
        modality_slot: ModalitySlot,
        bytes: &[u8],
        now_ms: Time,
    ) -> Result<AttachmentHandle, AttachmentCustodyError> {
        self.ingest_inline_bytes_named(
            scope_id,
            actor_id,
            event_id,
            modality_slot,
            bytes,
            now_ms,
            None,
            None,
        )
    }

    /// Stores inline media bytes (`<= 256 KiB`) with optional sanitized `filename` and `mime_type`.
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_inline_bytes_named(
        &mut self,
        scope_id: &str,
        actor_id: &ActorId,
        event_id: Option<EventId>,
        modality_slot: ModalitySlot,
        bytes: &[u8],
        now_ms: Time,
        filename: Option<&str>,
        mime_type: Option<&str>,
    ) -> Result<AttachmentHandle, AttachmentCustodyError> {
        if bytes.len() > MAX_INLINE_ATTACHMENT_BYTES {
            return Err(AttachmentCustodyError::InlineLimitExceeded {
                byte_len: bytes.len(),
                max_bytes: MAX_INLINE_ATTACHMENT_BYTES,
            });
        }
        self.persist_scoped_blob(
            scope_id,
            actor_id,
            event_id,
            modality_slot,
            bytes,
            now_ms,
            now_ms.saturating_add_ms(DEFAULT_CUSTODY_TTL_MS),
            filename,
            mime_type,
        )
    }

    /// Strips inline media from `percept.payload` (enforcing `<= 256 KiB`) into `scope_id`,
    /// replacing raw bytes with an opaque [`AttachmentHandle`] and clearing `percept.payload`.
    pub fn strip_inline_media_from_percept(
        &mut self,
        scope_id: &str,
        modality_slot: ModalitySlot,
        percept: &mut Percept,
    ) -> Result<AttachmentHandle, AttachmentCustodyError> {
        let handle = self.ingest_inline_bytes(
            scope_id,
            &percept.actor,
            None,
            modality_slot,
            percept.payload.as_bytes(),
            percept.timestamp_ms,
        )?;
        percept.payload = OpaquePayload::default();
        percept.attachments.push(handle.clone());
        Ok(handle)
    }

    /// Persists an already-validated blob (inline `<= 256 KiB` or promoted out-of-band)
    /// into scope custody (`attachments/<scope_id>/<prefix>/<hex>` + SQLite `attachment_refs`).
    #[allow(clippy::too_many_arguments)]
    fn persist_scoped_blob(
        &mut self,
        scope_id: &str,
        actor_id: &ActorId,
        event_id: Option<EventId>,
        modality_slot: ModalitySlot,
        plaintext: &[u8],
        now_ms: Time,
        expires_at_ms: Time,
        filename: Option<&str>,
        mime_type: Option<&str>,
    ) -> Result<AttachmentHandle, AttachmentCustodyError> {
        let (blob_hex, rel_path) = self.scoped_digest_and_rel_path(scope_id, plaintext)?;
        let abs_path = self.root_dir.join(&rel_path);
        let handle_id = format!("att:{}:{}", sanitize_scope_dir(scope_id)?, &blob_hex[..32]);
        let sha256_hex = sha256_hex(plaintext);
        let clean_filename = filename
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let clean_mime = mime_type
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        if !abs_path.exists() {
            let aead_key = self.master_key.scope_aead_key(scope_id);
            let aad = build_custody_aad(scope_id, &blob_hex);
            let sealed = encrypt_aead(&aead_key, &aad, plaintext)?;
            write_atomic_bytes(&abs_path, &sealed)?;
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;

        tx.execute(
            "INSERT OR IGNORE INTO attachment_blobs
             (scope_id, blob_hex, handle_id, modality_slot, byte_len, sha256_hex, rel_path, created_at_ms, expires_at_ms, filename, mime_type)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                scope_id,
                &blob_hex,
                &handle_id,
                modality_to_str(modality_slot),
                plaintext.len() as i64,
                &sha256_hex,
                rel_path.to_string_lossy().as_ref(),
                now_ms.as_millis() as i64,
                expires_at_ms.as_millis() as i64,
                clean_filename.as_deref(),
                clean_mime.as_deref(),
            ],
        )
        .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        if clean_filename.is_some() || clean_mime.is_some() {
            tx.execute(
                "UPDATE attachment_blobs
                 SET filename = COALESCE(filename, ?1), mime_type = COALESCE(mime_type, ?2)
                 WHERE scope_id = ?3 AND blob_hex = ?4",
                params![
                    clean_filename.as_deref(),
                    clean_mime.as_deref(),
                    scope_id,
                    &blob_hex,
                ],
            )
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        }

        tx.execute(
            "INSERT INTO attachment_refs (scope_id, blob_hex, handle_id, event_id, actor_id, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                scope_id,
                &blob_hex,
                &handle_id,
                event_id.map(|id| id.as_u64() as i64),
                actor_id.as_str(),
                now_ms.as_millis() as i64,
            ],
        )
        .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;

        tx.commit()
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;

        Ok(AttachmentHandle {
            handle_id,
            modality_slot,
            byte_len: plaintext.len() as u64,
            expires_at_ms,
            embed_model_ver: self.default_embed_model_ver.clone(),
            filename: clean_filename,
        })
    }

    /// Stages an out-of-band blob via Waist-2 `blob/put` with SHA-256 verification and a time to live of 10 minutes.
    pub fn put_staged_blob(
        &mut self,
        scope_id: Option<&str>,
        params: BlobPutParams,
        now_ms: Time,
    ) -> Result<BlobPutResult, Waist2Error> {
        let bytes = match params.inline_bytes {
            Some(payload) => payload.0,
            None if params.byte_len == 0 => Vec::new(),
            None => {
                return Err(Waist2Error::hash_mismatch(
                    &params.sha256,
                    "missing_inline_bytes",
                ));
            }
        };

        if bytes.len() as u64 != params.byte_len {
            return Err(Waist2Error::hash_mismatch(
                &params.sha256,
                &format!("byte_len_mismatch:{}", bytes.len()),
            ));
        }

        let actual_sha = sha256_hex(&bytes);
        if !actual_sha.eq_ignore_ascii_case(&params.sha256) {
            return Err(Waist2Error::hash_mismatch(&params.sha256, &actual_sha));
        }

        let explicit_scope = scope_id.or_else(|| extract_scope_from_meta(&params.headers.meta));
        if let Some(sc) = explicit_scope
            && let Err(err) = sanitize_scope_dir(sc)
        {
            return Err(Waist2Error::invalid_receipt_transition(err.to_string()));
        }

        let seq = self.next_staging_seq;
        self.next_staging_seq = self.next_staging_seq.saturating_add(1);
        let stage_id = format!("stg_{}_{}_{}", now_ms.as_millis(), seq, &actual_sha[..16]);
        let blob_ref = format!("blob://staged/{stage_id}");
        let rel_path = PathBuf::from(ATTACHMENTS_DIR_NAME)
            .join(STAGING_DIR_NAME)
            .join(&stage_id);
        let abs_path = self.root_dir.join(&rel_path);

        let key = self.master_key.staging_aead_key();
        let aad = build_staging_aad(explicit_scope, &blob_ref, &actual_sha);
        let sealed = encrypt_aead(&key, &aad, &bytes)
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
        write_atomic_bytes(&abs_path, &sealed)
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;

        let meta = &params.headers.meta;
        let known = (meta_text(meta, "filename"), meta_text(meta, "mime_type"));
        self.staged_names.insert(blob_ref.clone(), known);
        let expires_at_ms = now_ms.saturating_add_ms(STAGING_TTL_MS);
        self.conn
            .execute(
                "INSERT INTO staged_blobs
                 (blob_ref, scope_id, sha256_hex, byte_len, rel_path, created_at_ms, expires_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    &blob_ref,
                    explicit_scope,
                    &actual_sha,
                    bytes.len() as i64,
                    rel_path.to_string_lossy().as_ref(),
                    now_ms.as_millis() as i64,
                    expires_at_ms.as_millis() as i64,
                ],
            )
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;

        Ok(BlobPutResult {
            blob_ref,
            sha256: actual_sha,
            expires_at_ms,
        })
    }

    /// Retrieves a staged or committed blob via Waist-2 `blob/get`, enforcing scope isolation
    /// (zero cross-tenant oracle), staging TTL, AEAD integrity, and optional `expected_sha256`.
    pub fn get_blob(
        &self,
        scope_id: Option<&str>,
        params: BlobGetParams,
        now_ms: Time,
    ) -> Result<BlobGetResult, Waist2Error> {
        let requester_scope = scope_id.or_else(|| extract_scope_from_meta(&params.headers.meta));

        // 1. Check staged blobs first.
        if params.blob_ref.starts_with("blob://staged/") {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT scope_id, sha256_hex, byte_len, rel_path, expires_at_ms
                     FROM staged_blobs WHERE blob_ref = ?1",
                )
                .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
            let mut rows = stmt
                .query(params![&params.blob_ref])
                .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
            let Some(row) = rows
                .next()
                .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?
            else {
                return Err(Waist2Error::invalid_receipt_transition(format!(
                    "blob '{}' not found",
                    params.blob_ref
                )));
            };

            let bound_scope: Option<String> = row
                .get(0)
                .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
            let stored_sha: String = row
                .get(1)
                .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
            let byte_len: i64 = row
                .get(2)
                .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
            let rel_path: String = row
                .get(3)
                .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
            let expires_ms: i64 = row
                .get(4)
                .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;

            // Zero cross-tenant oracle: mismatched scope receives the exact same not-found error.
            if let Some(bound) = bound_scope.as_deref()
                && requester_scope != Some(bound)
            {
                return Err(Waist2Error::invalid_receipt_transition(format!(
                    "blob '{}' not found",
                    params.blob_ref
                )));
            }
            if now_ms > Time::from_millis(expires_ms as u64) {
                return Err(Waist2Error::invalid_receipt_transition(format!(
                    "blob '{}' staging TTL expired",
                    params.blob_ref
                )));
            }

            let abs_path = self.root_dir.join(&rel_path);
            let sealed = fs::read(&abs_path)
                .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
            let key = self.master_key.staging_aead_key();
            let aad = build_staging_aad(bound_scope.as_deref(), &params.blob_ref, &stored_sha);
            let plaintext = decrypt_aead(&key, &aad, &sealed, &abs_path)
                .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;

            let actual_sha = sha256_hex(&plaintext);
            if let Some(expected) = &params.expected_sha256
                && !actual_sha.eq_ignore_ascii_case(expected)
            {
                return Err(Waist2Error::hash_mismatch(expected, &actual_sha));
            }
            return Ok(BlobGetResult {
                blob_ref: params.blob_ref,
                sha256: actual_sha,
                byte_len: byte_len as u64,
                bytes: Some(OpaquePayload::from_bytes(plaintext)),
            });
        }

        // 2. Committed custody lookup by handle id. A caller that asserts a
        // scope (meta) must match the row's scope exactly — mismatches get the
        // same not-found as a missing blob (zero cross-tenant oracle). A
        // caller without scope meta (body-side `blob/get` bridges, e.g.
        // `pdf.index`) resolves by possession: the handle id embeds the
        // sanitized scope plus 128 bits of scope-keyed BLAKE3, so knowing the
        // full handle is the authorization, mirroring staged refs above.
        let mut stmt = self
            .conn
            .prepare(
                "SELECT scope_id, blob_hex, sha256_hex, byte_len, rel_path, expires_at_ms
                 FROM attachment_blobs WHERE handle_id = ?1",
            )
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
        let mut rows = stmt
            .query(params![&params.blob_ref])
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
        let Some(row) = rows
            .next()
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?
        else {
            return Err(Waist2Error::invalid_receipt_transition(format!(
                "blob '{}' not found",
                params.blob_ref
            )));
        };

        let row_scope: String = row
            .get(0)
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
        if let Some(req_scope) = requester_scope
            && req_scope != row_scope
        {
            return Err(Waist2Error::invalid_receipt_transition(format!(
                "blob '{}' not found",
                params.blob_ref
            )));
        }
        let blob_hex: String = row
            .get(1)
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
        let stored_sha: String = row
            .get(2)
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
        let byte_len: i64 = row
            .get(3)
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
        let rel_path: String = row
            .get(4)
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;
        let expires_ms: i64 = row
            .get(5)
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;

        if now_ms > Time::from_millis(expires_ms as u64) {
            return Err(Waist2Error::invalid_receipt_transition(format!(
                "blob '{}' expired",
                params.blob_ref
            )));
        }

        let plaintext = self
            .decrypt_custody_file(&row_scope, &blob_hex, &self.root_dir.join(&rel_path))
            .map_err(|e| Waist2Error::invalid_receipt_transition(e.to_string()))?;

        let actual_sha = sha256_hex(&plaintext);
        if !actual_sha.eq_ignore_ascii_case(&stored_sha) {
            return Err(Waist2Error::hash_mismatch(&stored_sha, &actual_sha));
        }
        if let Some(expected) = &params.expected_sha256
            && !actual_sha.eq_ignore_ascii_case(expected)
        {
            return Err(Waist2Error::hash_mismatch(expected, &actual_sha));
        }

        Ok(BlobGetResult {
            blob_ref: params.blob_ref,
            sha256: actual_sha,
            byte_len: byte_len as u64,
            bytes: Some(OpaquePayload::from_bytes(plaintext)),
        })
    }

    /// Promotes a staged `blob/put` blob into permanent scope custody (`attachments/<scope_id>/<prefix>/<hex>`)
    /// and wipes the staging copy.
    pub fn promote_staged_blob(
        &mut self,
        blob_ref: &str,
        target_scope_id: &str,
        actor_id: &ActorId,
        event_id: Option<EventId>,
        modality_slot: ModalitySlot,
        now_ms: Time,
    ) -> Result<AttachmentHandle, AttachmentCustodyError> {
        self.promote_staged_blob_named(
            blob_ref,
            target_scope_id,
            actor_id,
            event_id,
            modality_slot,
            now_ms,
            None,
            None,
        )
    }

    /// The name and type that the plugin gave with a staged blob.
    #[must_use]
    pub fn staged_name(&self, blob_ref: &str) -> (Option<String>, Option<String>) {
        self.staged_names.get(blob_ref).cloned().unwrap_or_default()
    }

    /// Turns the bytes in `media.bytes_base64` of a connected app's message into an attachment,
    /// so that neither the log nor a prompt carries them as text.
    fn take_media_out(
        &mut self,
        scope_id: &str,
        percept: &mut Percept,
        now: Time,
    ) -> Result<(), AttachmentCustodyError> {
        let Ok(mut message) =
            serde_json::from_slice::<serde_json::Value>(percept.payload.as_bytes())
        else {
            return Ok(());
        };
        let Some(encoded) = message
            .get_mut("media")
            .and_then(serde_json::Value::as_object_mut)
            .and_then(|media| media.remove("bytes_base64"))
        else {
            return Ok(());
        };
        let bytes = encoded.as_str().and_then(|text| {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.decode(text).ok()
        });
        if let Some(bytes) = bytes {
            let mime = message["mime_type"]
                .as_str()
                .map(ToOwned::to_owned)
                .or_else(|| sniff_attachment_mime(&bytes).map(ToOwned::to_owned));
            let slot = match mime.as_deref().and_then(|mime| mime.split('/').next()) {
                Some("image") => ModalitySlot::Image,
                Some("audio") => ModalitySlot::AudioVoice,
                Some("video") => ModalitySlot::Video,
                _ => ModalitySlot::SensorBlob,
            };
            let handle = self.persist_scoped_blob(
                scope_id,
                &percept.actor,
                None,
                slot,
                &bytes,
                now,
                now.saturating_add_ms(DEFAULT_CUSTODY_TTL_MS),
                message["filename"].as_str(),
                mime.as_deref(),
            )?;
            percept.attachments.push(handle);
        }
        percept.payload = OpaquePayload::from_bytes(message.to_string().into_bytes());
        Ok(())
    }

    /// Remembers that a staged blob was sent to `place`, and the handle it got.
    pub fn note_sent(&mut self, blob_ref: &str, place: PlaceId, handle_id: &str) {
        self.sent
            .insert(blob_ref.to_owned(), (place, handle_id.to_owned()));
    }

    /// Where a staged blob was sent to before, and its handle.
    #[must_use]
    pub fn sent(&self, blob_ref: &str) -> Option<&(PlaceId, String)> {
        self.sent.get(blob_ref)
    }

    /// Promotes a staged `blob/put` blob with optional original `filename` and `mime_type`.
    #[allow(clippy::too_many_arguments)]
    pub fn promote_staged_blob_named(
        &mut self,
        blob_ref: &str,
        target_scope_id: &str,
        actor_id: &ActorId,
        event_id: Option<EventId>,
        modality_slot: ModalitySlot,
        now_ms: Time,
        filename: Option<&str>,
        mime_type: Option<&str>,
    ) -> Result<AttachmentHandle, AttachmentCustodyError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT scope_id, sha256_hex, rel_path, expires_at_ms
                 FROM staged_blobs WHERE blob_ref = ?1",
            )
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let mut rows = stmt
            .query(params![blob_ref])
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let Some(row) = rows
            .next()
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?
        else {
            return Err(AttachmentCustodyError::NotFound {
                scope_id: target_scope_id.to_owned(),
                handle_id: blob_ref.to_owned(),
            });
        };

        let bound_scope: Option<String> = row
            .get(0)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let stored_sha: String = row
            .get(1)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let rel_path: String = row
            .get(2)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let expires_ms: i64 = row
            .get(3)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        drop(rows);
        drop(stmt);

        if let Some(bound) = bound_scope.as_deref()
            && bound != target_scope_id
        {
            return Err(AttachmentCustodyError::NotFound {
                scope_id: target_scope_id.to_owned(),
                handle_id: blob_ref.to_owned(),
            });
        }
        let expires_at = Time::from_millis(expires_ms as u64);
        if now_ms > expires_at {
            return Err(AttachmentCustodyError::Expired {
                handle_id: blob_ref.to_owned(),
                expires_at_ms: expires_at,
                now_ms,
            });
        }

        let abs_stage_path = self.root_dir.join(&rel_path);
        let sealed = fs::read(&abs_stage_path).map_err(|e| AttachmentCustodyError::Io {
            path: abs_stage_path.display().to_string(),
            detail: e.to_string(),
        })?;
        let key = self.master_key.staging_aead_key();
        let aad = build_staging_aad(bound_scope.as_deref(), blob_ref, &stored_sha);
        let mut plaintext = decrypt_aead(&key, &aad, &sealed, &abs_stage_path)?;

        let handle = self.persist_scoped_blob(
            target_scope_id,
            actor_id,
            event_id,
            modality_slot,
            &plaintext,
            now_ms,
            now_ms.saturating_add_ms(DEFAULT_CUSTODY_TTL_MS),
            filename,
            mime_type,
        )?;
        zero_bytes(&mut plaintext);

        self.staged_names.remove(blob_ref);
        self.conn
            .execute(
                "DELETE FROM staged_blobs WHERE blob_ref = ?1",
                params![blob_ref],
            )
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let _ = secure_overwrite_and_unlink(&abs_stage_path)?;
        Ok(handle)
    }

    /// Overwrites and unlinks all staged blobs whose time is over (`now_ms > expires_at_ms`).
    pub fn purge_expired_staging(&mut self, now_ms: Time) -> Result<usize, AttachmentCustodyError> {
        let mut stmt = self
            .conn
            .prepare("SELECT blob_ref, rel_path FROM staged_blobs WHERE expires_at_ms < ?1")
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map(params![now_ms.as_millis() as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let mut expired = Vec::new();
        for item in rows {
            expired.push(item.map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?);
        }
        drop(stmt);

        if expired.is_empty() {
            return Ok(0);
        }

        for (blob_ref, rel_path) in &expired {
            self.staged_names.remove(blob_ref);
            let _ = secure_overwrite_and_unlink(&self.root_dir.join(rel_path))?;
            self.conn
                .execute(
                    "DELETE FROM staged_blobs WHERE blob_ref = ?1",
                    params![blob_ref],
                )
                .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        }
        Ok(expired.len())
    }

    /// Fetches and decrypts bytes for `handle_id` strictly within `scope_id`, verifying
    /// TTL, AEAD tag, and keyed-BLAKE3 digest, and populating the decoded cache.
    pub fn fetch_scoped_bytes(
        &mut self,
        scope_id: &str,
        handle_id: &str,
        now_ms: Time,
    ) -> Result<Vec<u8>, AttachmentCustodyError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT blob_hex, rel_path, expires_at_ms
                 FROM attachment_blobs WHERE scope_id = ?1 AND handle_id = ?2",
            )
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let mut rows = stmt
            .query(params![scope_id, handle_id])
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let Some(row) = rows
            .next()
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?
        else {
            return Err(AttachmentCustodyError::NotFound {
                scope_id: scope_id.to_owned(),
                handle_id: handle_id.to_owned(),
            });
        };

        let blob_hex: String = row
            .get(0)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let rel_path: String = row
            .get(1)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let expires_ms: i64 = row
            .get(2)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        drop(rows);
        drop(stmt);

        let expires_at = Time::from_millis(expires_ms as u64);
        let cache_key = (scope_id.to_owned(), handle_id.to_owned());
        if now_ms > expires_at {
            if let Some(mut old) = self.decoded_cache.remove(&cache_key) {
                zero_bytes(&mut old);
            }
            return Err(AttachmentCustodyError::Expired {
                handle_id: handle_id.to_owned(),
                expires_at_ms: expires_at,
                now_ms,
            });
        }

        if let Some(cached) = self.decoded_cache.get(&cache_key) {
            return Ok(cached.clone());
        }
        let abs_path = self.root_dir.join(&rel_path);
        let plaintext = self.decrypt_custody_file(scope_id, &blob_hex, &abs_path)?;
        self.remember_decoded(cache_key, &plaintext);
        Ok(plaintext)
    }

    /// Keeps decoded bytes in memory, and wipes the others when they take too much of it.
    fn remember_decoded(&mut self, key: (String, String), bytes: &[u8]) {
        const MOST_BYTES: usize = 32 * 1024 * 1024;
        let kept: usize = self.decoded_cache.values().map(Vec::len).sum();
        if kept + bytes.len() > MOST_BYTES {
            for (_, mut old) in std::mem::take(&mut self.decoded_cache) {
                zero_bytes(&mut old);
            }
        }
        if bytes.len() <= MOST_BYTES {
            self.decoded_cache.insert(key, bytes.to_vec());
        }
    }

    /// Looks up custody handle metadata for `(scope_id, handle_id)` without fetching bytes.
    pub fn handle_for_scope_id(
        &self,
        scope_id: &str,
        handle_id: &str,
    ) -> Result<AttachmentHandle, AttachmentCustodyError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT modality_slot, byte_len, expires_at_ms, filename FROM attachment_blobs WHERE scope_id = ?1 AND handle_id = ?2",
            )
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let mut rows = stmt
            .query(params![scope_id, handle_id])
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let Some(row) = rows
            .next()
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?
        else {
            return Err(AttachmentCustodyError::NotFound {
                scope_id: scope_id.to_owned(),
                handle_id: handle_id.to_owned(),
            });
        };
        let slot_name: String = row
            .get(0)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let byte_len: i64 = row
            .get(1)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let expires_ms: i64 = row
            .get(2)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let filename: Option<String> = row
            .get(3)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let modality_slot = match slot_name.as_str() {
            "image" => ModalitySlot::Image,
            "audio_voice" => ModalitySlot::AudioVoice,
            "video" => ModalitySlot::Video,
            _ => ModalitySlot::SensorBlob,
        };
        Ok(AttachmentHandle {
            handle_id: handle_id.to_owned(),
            modality_slot,
            byte_len: u64::try_from(byte_len).unwrap_or(0),
            expires_at_ms: Time::from_millis(u64::try_from(expires_ms).unwrap_or(0)),
            embed_model_ver: self.default_embed_model_ver.clone(),
            filename,
        })
    }

    /// Returns stored `(filename, mime_type)` for `(scope_id, handle_id)` when present.
    #[must_use]
    pub fn get_scoped_metadata(
        &self,
        scope_id: &str,
        handle_id: &str,
    ) -> Option<(Option<String>, Option<String>)> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT filename, mime_type FROM attachment_blobs WHERE scope_id = ?1 AND handle_id = ?2",
            )
            .ok()?;
        let mut rows = stmt.query(params![scope_id, handle_id]).ok()?;
        let row = rows.next().ok()??;
        let filename: Option<String> = row.get(0).ok().flatten();
        let mime_type: Option<String> = row.get(1).ok().flatten();
        Some((filename, mime_type))
    }

    /// Reads and decrypts a custody file without modifying `decoded_cache`.
    pub fn fetch_scoped_bytes_uncached(
        &self,
        scope_id: &str,
        handle_id: &str,
        now_ms: Time,
    ) -> Result<Vec<u8>, AttachmentCustodyError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT blob_hex, rel_path, expires_at_ms
                 FROM attachment_blobs WHERE scope_id = ?1 AND handle_id = ?2",
            )
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let mut rows = stmt
            .query(params![scope_id, handle_id])
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let Some(row) = rows
            .next()
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?
        else {
            return Err(AttachmentCustodyError::NotFound {
                scope_id: scope_id.to_owned(),
                handle_id: handle_id.to_owned(),
            });
        };
        let blob_hex: String = row
            .get(0)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let rel_path: String = row
            .get(1)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let expires_ms: i64 = row
            .get(2)
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let expires_at = Time::from_millis(expires_ms as u64);
        if now_ms > expires_at {
            return Err(AttachmentCustodyError::Expired {
                handle_id: handle_id.to_owned(),
                expires_at_ms: expires_at,
                now_ms,
            });
        }
        self.decrypt_custody_file(scope_id, &blob_hex, &self.root_dir.join(&rel_path))
    }

    /// Returns the number of currently cached decoded entries.
    #[must_use]
    pub fn decoded_cache_len(&self) -> usize {
        self.decoded_cache.len()
    }

    /// Returns the current `attachment_refs` reference count for `(scope_id, handle_id)`.
    pub fn ref_count(
        &self,
        scope_id: &str,
        handle_id: &str,
    ) -> Result<usize, AttachmentCustodyError> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM attachment_refs WHERE scope_id = ?1 AND handle_id = ?2",
                params![scope_id, handle_id],
                |row| row.get(0),
            )
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        Ok(usize::try_from(count.max(0)).unwrap_or(0))
    }

    /// Returns the relative custody path stored in SQLite for `(scope_id, handle_id)`, if present.
    pub fn rel_path_for(
        &self,
        scope_id: &str,
        handle_id: &str,
    ) -> Result<Option<PathBuf>, AttachmentCustodyError> {
        let mut stmt = self
            .conn
            .prepare("SELECT rel_path FROM attachment_blobs WHERE scope_id = ?1 AND handle_id = ?2")
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        let mut rows = stmt
            .query(params![scope_id, handle_id])
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
        if let Some(row) = rows
            .next()
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?
        {
            let p: String = row
                .get(0)
                .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
            return Ok(Some(PathBuf::from(p)));
        }
        Ok(None)
    }

    /// Synchronously executes `hard_forget` across `attachment_refs`, `attachment_blobs`,
    /// `staged_blobs`, zero-ref files on disk (overwriting with zeros and unlinking),
    /// in-memory `decoded_cache` (zeroizing), and SQLite `VACUUM` + WAL truncate.
    pub fn hard_forget(
        &mut self,
        event_ids: &[EventId],
        actor_ids: &[ActorId],
        scope_ids: &[&str],
    ) -> Result<HardForgetAttachmentReport, AttachmentCustodyError> {
        let mut target_scopes: BTreeSet<String> =
            scope_ids.iter().map(|s| (*s).to_owned()).collect();
        for a in actor_ids {
            target_scopes.insert(a.as_str().to_owned());
        }

        let mut report = HardForgetAttachmentReport::default();

        let (zero_ref_blobs, staged_to_wipe) = {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;

            let mut affected_pairs: BTreeSet<(String, String)> = BTreeSet::new();

            for eid in event_ids {
                let mut stmt = tx
                    .prepare(
                        "SELECT DISTINCT scope_id, blob_hex FROM attachment_refs WHERE event_id = ?1",
                    )
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                let rows = stmt
                    .query_map(params![eid.as_u64() as i64], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                for item in rows {
                    affected_pairs
                        .insert(item.map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?);
                }
                drop(stmt);

                let deleted = tx
                    .execute(
                        "DELETE FROM attachment_refs WHERE event_id = ?1",
                        params![eid.as_u64() as i64],
                    )
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                report.removed_refs += deleted;
            }

            for aid in actor_ids {
                let mut stmt = tx
                    .prepare(
                        "SELECT DISTINCT scope_id, blob_hex FROM attachment_refs WHERE actor_id = ?1",
                    )
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                let rows = stmt
                    .query_map(params![aid.as_str()], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                for item in rows {
                    affected_pairs
                        .insert(item.map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?);
                }
                drop(stmt);

                let deleted = tx
                    .execute(
                        "DELETE FROM attachment_refs WHERE actor_id = ?1",
                        params![aid.as_str()],
                    )
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                report.removed_refs += deleted;
            }

            for sc in scope_ids {
                let mut stmt = tx
                    .prepare(
                        "SELECT DISTINCT scope_id, blob_hex FROM attachment_refs WHERE scope_id = ?1",
                    )
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                let rows = stmt
                    .query_map(params![*sc], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                for item in rows {
                    affected_pairs
                        .insert(item.map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?);
                }
                drop(stmt);

                let deleted = tx
                    .execute(
                        "DELETE FROM attachment_refs WHERE scope_id = ?1",
                        params![*sc],
                    )
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                report.removed_refs += deleted;
            }

            // Collect all zero-ref blobs among affected `(scope_id, blob_hex)` pairs.
            let mut zero_refs: Vec<(String, String, String, String)> = Vec::new();
            for (sc, hex) in &affected_pairs {
                let remaining: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM attachment_refs WHERE scope_id = ?1 AND blob_hex = ?2",
                        params![sc, hex],
                        |r| r.get(0),
                    )
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                if remaining == 0 {
                    let mut stmt = tx
                        .prepare(
                            "SELECT handle_id, rel_path FROM attachment_blobs
                             WHERE scope_id = ?1 AND blob_hex = ?2",
                        )
                        .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                    let rows = stmt
                        .query_map(params![sc, hex], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })
                        .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                    for item in rows {
                        let (hid, rpath) =
                            item.map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                        zero_refs.push((sc.clone(), hex.clone(), hid, rpath));
                    }
                    drop(stmt);

                    tx.execute(
                        "DELETE FROM attachment_blobs WHERE scope_id = ?1 AND blob_hex = ?2",
                        params![sc, hex],
                    )
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                }
            }

            // Also collect any staged blobs bound to erased scopes.
            let mut staged = Vec::new();
            for sc in &target_scopes {
                let mut stmt = tx
                    .prepare("SELECT blob_ref, rel_path FROM staged_blobs WHERE scope_id = ?1")
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                let rows = stmt
                    .query_map(params![sc], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
                for item in rows {
                    staged.push(item.map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?);
                }
                drop(stmt);

                tx.execute("DELETE FROM staged_blobs WHERE scope_id = ?1", params![sc])
                    .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
            }

            tx.commit()
                .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;
            (zero_refs, staged)
        };

        // Zeroize decoded caches and overwrite/unlink zero-ref files synchronously.
        for (sc, _hex, hid, rel_path) in zero_ref_blobs {
            if let Some(mut cached) = self.decoded_cache.remove(&(sc.clone(), hid.clone())) {
                zero_bytes(&mut cached);
                report.wiped_cache_entries += 1;
            }
            let abs = self.root_dir.join(&rel_path);
            report.overwritten_bytes = report
                .overwritten_bytes
                .saturating_add(secure_overwrite_and_unlink(&abs)?);
            prune_empty_parent_dirs(&abs, &self.attachments_dir());
            report.wiped_blobs += 1;
        }

        for (_bref, rel_path) in staged_to_wipe {
            let abs = self.root_dir.join(&rel_path);
            report.overwritten_bytes = report
                .overwritten_bytes
                .saturating_add(secure_overwrite_and_unlink(&abs)?);
            report.wiped_staged_blobs += 1;
        }

        // Scrub SQLite pages, freelist, and WAL completely.
        self.conn
            .execute_batch(
                "PRAGMA secure_delete = ON;
                 VACUUM;
                 PRAGMA secure_delete = ON;
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .map_err(|e| AttachmentCustodyError::Sqlite(e.to_string()))?;

        Ok(report)
    }

    fn decrypt_custody_file(
        &self,
        scope_id: &str,
        expected_blob_hex: &str,
        abs_path: &Path,
    ) -> Result<Vec<u8>, AttachmentCustodyError> {
        let sealed = fs::read(abs_path).map_err(|e| AttachmentCustodyError::Io {
            path: abs_path.display().to_string(),
            detail: e.to_string(),
        })?;
        let aead_key = self.master_key.scope_aead_key(scope_id);
        let aad = build_custody_aad(scope_id, expected_blob_hex);
        let plaintext = decrypt_aead(&aead_key, &aad, &sealed, abs_path)?;

        let salt = self.master_key.scope_salt(scope_id);
        let actual_hex = blake3::keyed_hash(&salt, &plaintext).to_hex().to_string();
        if actual_hex != expected_blob_hex {
            return Err(AttachmentCustodyError::AeadTamper {
                path: abs_path.display().to_string(),
                detail: format!(
                    "keyed BLAKE3 mismatch after decrypt: expected {expected_blob_hex}, got {actual_hex}"
                ),
            });
        }
        Ok(plaintext)
    }
}

/// Scoped read-only adapter implementing [`monoharness_reason::AttachmentBlobStore`]
/// so `crates/reason` resolves authorized [`AttachmentHandle`]s strictly within one tenant scope.
#[derive(Clone, Debug)]
pub struct ScopedAttachmentBlobReader {
    store: Arc<Mutex<AttachmentStore>>,
    scope_id: String,
    now_ms: Time,
}

impl ScopedAttachmentBlobReader {
    /// Creates a scoped reader bound to `scope_id` at `now_ms`.
    #[must_use]
    pub fn new(
        store: Arc<Mutex<AttachmentStore>>,
        scope_id: impl Into<String>,
        now_ms: Time,
    ) -> Self {
        Self {
            store,
            scope_id: scope_id.into(),
            now_ms,
        }
    }
}

impl AttachmentBlobStore for ScopedAttachmentBlobReader {
    fn fetch_bytes(&self, handle: &AttachmentHandle) -> Result<Vec<u8>, AttachmentError> {
        let mut guard = self.store.lock_unpoisoned("attachment store lock");
        guard
            .fetch_scoped_bytes(&self.scope_id, &handle.handle_id, self.now_ms)
            .map_err(|err| match err {
                AttachmentCustodyError::NotFound { handle_id, .. } => {
                    AttachmentError::NotFound { handle_id }
                }
                AttachmentCustodyError::Expired {
                    handle_id,
                    expires_at_ms,
                    now_ms,
                } => AttachmentError::Expired {
                    handle_id,
                    expires_at_ms,
                    now: now_ms,
                },
                other => AttachmentError::StoreBackend {
                    handle_id: handle.handle_id.clone(),
                    detail: other.to_string(),
                },
            })
    }
}

/// Attachment custody bridge connecting [`AttachmentStore`] and [`Clock`]
/// into Waist-2 `percept/emit`, `blob/put`, `blob/get`, and `hard_forget`.
#[derive(Clone)]
pub struct GatewayAttachmentBridge {
    store: Arc<Mutex<AttachmentStore>>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for GatewayAttachmentBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GatewayAttachmentBridge").finish()
    }
}

impl GatewayAttachmentBridge {
    /// Creates a new [`GatewayAttachmentBridge`] wrapping `store` and `clock`.
    #[must_use]
    pub fn new(store: Arc<Mutex<AttachmentStore>>, clock: Arc<dyn Clock>) -> Self {
        Self { store, clock }
    }

    /// Returns the shared [`AttachmentStore`] handle.
    #[must_use]
    pub fn store(&self) -> &Arc<Mutex<AttachmentStore>> {
        &self.store
    }
}

/// Tells a picture or a PDF by its first bytes.
#[must_use]
pub fn sniff_attachment_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.starts_with(b"%PDF-") {
        return Some("application/pdf");
    }
    None
}

/// Modality slot for owner-uploaded chat attachments (up to [`MAX_UPLOAD_ATTACHMENT_BYTES`]).
///
/// Images map to [`ModalitySlot::Image`], audio/video to their native slots, and
/// documents/office/archives/text (PDF, PPTX, DOCX, XLSX, CSV, ZIP, JSON, etc.)
/// map to [`ModalitySlot::SensorBlob`] so that files can be staged into an
/// isolated workspace rather than rejected at upload time.
#[must_use]
pub fn upload_modality_slot_for_mime(mime: &str) -> Option<ModalitySlot> {
    let trimmed = mime.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    if PASSTHROUGH_IMAGE_MIME_TYPES.contains(&trimmed.as_str()) {
        Some(ModalitySlot::Image)
    } else if trimmed.starts_with("audio/") {
        Some(ModalitySlot::AudioVoice)
    } else if trimmed.starts_with("video/") {
        Some(ModalitySlot::Video)
    } else {
        Some(ModalitySlot::SensorBlob)
    }
}

/// Returns the custody store behind the attachment seam in `seams` when it is rooted at
/// `data_dir`; the seam that opened the store is its only owner.
#[must_use]
pub(crate) fn seam_store_for_root(
    seams: &crate::seams::GatewaySeams,
    data_dir: &Path,
) -> Option<Arc<Mutex<AttachmentStore>>> {
    let store = seams
        .attachments
        .as_ref()?
        .lock_unpoisoned("attachment seam lock")
        .store()
        .clone();
    let rooted_here = store.lock_unpoisoned("attachment store lock").root_dir() == data_dir;
    rooted_here.then_some(store)
}

/// Opens a persistent [`AttachmentStore`] under `data_dir` and wraps it in a
/// [`GatewayAttachmentBridge`] ready for [`crate::seams::GatewaySeams::attachments`].
///
/// Key resolution order (never logged):
/// 1. `attachment_master_key` in `secrets_path` or `MONOHARNESS_ATTACHMENT_MASTER_KEY` env var.
/// 2. Existing `<data_dir>/attachments/.master.key` (mode `0600`).
/// 3. Freshly generated OS-CSPRNG 256-bit key persisted atomically to `.master.key` (mode `0600`).
pub fn open_attachment_seam(
    data_dir: &Path,
    secrets_path: Option<&Path>,
    clock: Arc<dyn Clock>,
) -> Result<Arc<Mutex<GatewayAttachmentBridge>>, AttachmentCustodyError> {
    let from_secrets =
        crate::secrets::load_attachment_secrets(secrets_path, |k| std::env::var(k).ok())
            .ok()
            .and_then(|sec| AttachmentMasterKey::from_secrets(&sec).ok());

    let master_key = match from_secrets {
        Some(key) => key,
        None => load_or_create_local_master_key(data_dir)?,
    };

    let store = AttachmentStore::open(data_dir, master_key)?;
    let bridge = GatewayAttachmentBridge::new(Arc::new(Mutex::new(store)), clock);
    Ok(Arc::new(Mutex::new(bridge)))
}

fn load_or_create_local_master_key(
    data_dir: &Path,
) -> Result<AttachmentMasterKey, AttachmentCustodyError> {
    let att_dir = data_dir.join(ATTACHMENTS_DIR_NAME);
    fs::create_dir_all(&att_dir).map_err(|e| AttachmentCustodyError::Io {
        path: att_dir.display().to_string(),
        detail: e.to_string(),
    })?;
    let key_path = att_dir.join(".master.key");
    if key_path.exists() {
        let raw = fs::read_to_string(&key_path).map_err(|e| AttachmentCustodyError::Io {
            path: key_path.display().to_string(),
            detail: e.to_string(),
        })?;
        if !raw.trim().is_empty() {
            return Ok(AttachmentMasterKey::from_secret_str(&raw));
        }
    }
    let mut raw_bytes = [0u8; 32];
    getrandom::fill(&mut raw_bytes)
        .map_err(|e| AttachmentCustodyError::EntropyFailure(e.to_string()))?;
    let hex_key = monoharness_core::blake3::to_hex(&raw_bytes);
    fs::write(&key_path, &hex_key).map_err(|e| AttachmentCustodyError::Io {
        path: key_path.display().to_string(),
        detail: e.to_string(),
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600));
    }
    let key = AttachmentMasterKey::from_secret_str(&hex_key);
    raw_bytes.fill(0);
    Ok(key)
}

/// Waist-2 custody operations (`percept/emit` ingest, `blob/put`, `blob/get`, `hard_forget`).
impl GatewayAttachmentBridge {
    /// Strips/stores inline payloads (`<= 256 KiB`) or validates references before Core queueing.
    pub fn ingest_percept_attachments(
        &mut self,
        _body_id: &BodyId,
        percept: &mut Percept,
    ) -> Result<(), SeamError> {
        let mut guard = self.store.lock_unpoisoned("attachment store lock");
        let now = self.clock.now();
        let _ = guard
            .purge_expired_staging(now)
            .map_err(|e| SeamError::new("attachments", e.to_string()))?;

        let scope_id = percept.actor.as_str().to_owned();
        guard
            .take_media_out(&scope_id, percept, now)
            .map_err(|e| SeamError::new("attachments", e.to_string()))?;

        if percept.payload.len() > MAX_INLINE_ATTACHMENT_BYTES {
            return Err(SeamError::new(
                "attachments",
                format!(
                    "inline payload {} bytes exceeds {} KiB limit",
                    percept.payload.len(),
                    MAX_INLINE_ATTACHMENT_BYTES / 1024
                ),
            ));
        }

        // Web chat references uploaded custody handles only as literal
        // `[attachment:<handle_id>]` markers in the turn text. Resolve markers that
        // name a blob in this custody store into real percept attachments so the
        // model/tool seam can resolve them; unknown ids stay untouched text.
        let mut promoted_pairs: Vec<(String, String)> = Vec::new();
        if let Ok(text) = std::str::from_utf8(percept.payload.as_bytes()) {
            for marker_id in scan_attachment_marker_ids(text) {
                if percept.attachments.iter().any(|h| h.handle_id == marker_id) {
                    continue;
                }
                if marker_id.starts_with("blob://staged/") {
                    match guard.promote_staged_blob(
                        &marker_id,
                        &scope_id,
                        &percept.actor,
                        None,
                        ModalitySlot::SensorBlob,
                        now,
                    ) {
                        Ok(promoted) => {
                            promoted_pairs.push((marker_id.clone(), promoted.handle_id.clone()));
                            percept.attachments.push(promoted);
                        }
                        Err(e) => {
                            eprintln!(
                                "[attachment] unresolved marker {marker_id} in scope {scope_id}: staged promotion failed: {e}"
                            );
                        }
                    }
                    continue;
                }
                // Permanent handles embed their custody scope (`att:<scope>:<hex>`).
                // Only the percept actor's own scope and the web-upload scope are
                // resolvable from chat text; anything else is left as plain text.
                let Some(marker_scope) = marker_id
                    .strip_prefix("att:")
                    .and_then(|rest| rest.split_once(':'))
                    .map(|(scope, _)| scope)
                else {
                    eprintln!(
                        "[attachment] unresolved marker {marker_id} in scope {scope_id}: handle id does not embed a custody scope"
                    );
                    continue;
                };
                if marker_scope != scope_id && marker_scope != "web" {
                    eprintln!(
                        "[attachment] unresolved marker {marker_id} in scope {scope_id}: custody scope mismatch (marker scope {marker_scope})"
                    );
                    continue;
                }
                let handle = match guard.handle_for_scope_id(marker_scope, &marker_id) {
                    Ok(handle) => handle,
                    Err(e) => {
                        eprintln!(
                            "[attachment] unresolved marker {marker_id} in scope {scope_id}: not in custody for marker scope {marker_scope}: {e}"
                        );
                        continue;
                    }
                };
                if now > handle.expires_at_ms {
                    eprintln!(
                        "[attachment] unresolved marker {marker_id} in scope {scope_id}: expired"
                    );
                    continue;
                }
                {
                    if marker_scope == scope_id {
                        percept.attachments.push(handle);
                    } else if let Ok(bytes) =
                        guard.fetch_scoped_bytes(marker_scope, &marker_id, now)
                    {
                        // Tools (e.g. `pdf.index`) resolve blobs in the percept
                        // actor's scope, so re-persist web-uploaded blobs there
                        // (same promotion staged blobs get) and attach the
                        // actor-scoped handle.
                        match guard.persist_scoped_blob(
                            &scope_id,
                            &percept.actor,
                            None,
                            handle.modality_slot,
                            &bytes,
                            now,
                            handle.expires_at_ms,
                            handle.filename.as_deref(),
                            None,
                        ) {
                            Ok(promoted) => {
                                // Rewrite the literal marker in the text to the
                                // promoted id so tools resolve the actor-scoped
                                // handle, not the web-scoped one.
                                promoted_pairs
                                    .push((marker_id.clone(), promoted.handle_id.clone()));
                                percept.attachments.push(promoted);
                            }
                            Err(e) => {
                                eprintln!(
                                    "[attachment] unresolved marker {marker_id} in scope {scope_id}: promotion persist failed: {e}"
                                );
                            }
                        }
                    } else {
                        eprintln!(
                            "[attachment] unresolved marker {marker_id} in scope {scope_id}: fetch failed for marker scope {marker_scope}"
                        );
                    }
                }
            }
        }

        // Promote any staged `blob://staged/...` handles into scope custody, and rewrite any
        // matching staged `blob_ref` occurrences in UTF-8 JSON payloads so downstream tools
        // (e.g. `pdf.index`) see the permanent handle resolvable via `blob/get`.
        for handle in &mut percept.attachments {
            if handle.handle_id.starts_with("blob://staged/") {
                let old_id = handle.handle_id.clone();
                let promoted = guard
                    .promote_staged_blob(
                        &old_id,
                        &scope_id,
                        &percept.actor,
                        None,
                        handle.modality_slot,
                        now,
                    )
                    .map_err(|e| SeamError::new("attachments", e.to_string()))?;
                promoted_pairs.push((old_id, promoted.handle_id.clone()));
                *handle = promoted;
            }
        }
        if !promoted_pairs.is_empty()
            && let Ok(text) = std::str::from_utf8(percept.payload.as_bytes())
        {
            let mut updated = text.to_owned();
            let mut changed = false;
            for (old_id, new_id) in &promoted_pairs {
                if updated.contains(old_id.as_str()) {
                    updated = updated.replace(old_id.as_str(), new_id.as_str());
                    changed = true;
                }
            }
            if changed {
                percept.payload = OpaquePayload::from_bytes(updated.into_bytes());
            }
        }

        // Strip inline media payloads (`f_modal.is_some()` or non-UTF-8 binary) into opaque handles.
        let is_binary =
            !percept.payload.is_empty() && std::str::from_utf8(percept.payload.as_bytes()).is_err();
        if !percept.payload.is_empty() && (percept.f_modal.is_some() || is_binary) {
            let slot = percept
                .f_modal
                .as_ref()
                .map_or(ModalitySlot::SensorBlob, |fm| {
                    infer_modality_from_fmodal(fm.0[0])
                });
            guard
                .strip_inline_media_from_percept(&scope_id, slot, percept)
                .map_err(|e| SeamError::new("attachments", e.to_string()))?;
        }

        Ok(())
    }

    /// Handles Waist-2 `blob/put`.
    pub fn handle_blob_put(&mut self, params: BlobPutParams) -> Result<BlobPutResult, Waist2Error> {
        let mut guard = self.store.lock_unpoisoned("attachment store lock");
        let now = self.clock.now();
        let _ = guard.purge_expired_staging(now);
        guard.put_staged_blob(None, params, now)
    }

    /// Handles Waist-2 `blob/get`.
    pub fn handle_blob_get(&self, params: BlobGetParams) -> Result<BlobGetResult, Waist2Error> {
        let guard = self.store.lock_unpoisoned("attachment store lock");
        guard.get_blob(None, params, self.clock.now())
    }

    /// Executes synchronous blob/cache wipe for `hard_forget`.
    pub fn cascade_hard_forget(
        &mut self,
        event_ids: &[EventId],
        actor_ids: &[ActorId],
    ) -> Result<(), SeamError> {
        let mut guard = self.store.lock_unpoisoned("attachment store lock");
        guard
            .hard_forget(event_ids, actor_ids, &[])
            .map(|_| ())
            .map_err(|e| SeamError::new("attachments", e.to_string()))
    }
}

/// Extracts handle ids from `[attachment:<id>]` markers in chat text (manual scan).
fn scan_attachment_marker_ids(text: &str) -> Vec<String> {
    const MARKER: &str = "[attachment:";
    let mut ids = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(MARKER) {
        let after = &rest[start + MARKER.len()..];
        let Some(end) = after.find(']') else {
            break;
        };
        let id = &after[..end];
        if !id.is_empty()
            && !id
                .bytes()
                .any(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t' | b'['))
        {
            ids.push(id.to_owned());
        }
        rest = &after[end + 1..];
    }
    ids
}

fn infer_modality_from_fmodal(slot_val: f32) -> ModalitySlot {
    let code = slot_val.round() as i32;
    match code {
        1 => ModalitySlot::Image,
        2 => ModalitySlot::AudioVoice,
        3 => ModalitySlot::Video,
        _ => ModalitySlot::SensorBlob,
    }
}

fn modality_to_str(slot: ModalitySlot) -> &'static str {
    match slot {
        ModalitySlot::Image => "image",
        ModalitySlot::AudioVoice => "audio_voice",
        ModalitySlot::Video => "video",
        ModalitySlot::SensorBlob => "sensor_blob",
    }
}

fn meta_text(meta: &BTreeMap<String, MetaValue>, key: &str) -> Option<String> {
    match meta.get(key) {
        Some(MetaValue::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        _ => None,
    }
}

fn extract_scope_from_meta(meta: &BTreeMap<String, MetaValue>) -> Option<&str> {
    meta.get(NAMESPACED_SCOPE_META_KEY)
        .or_else(|| meta.get(SCOPE_META_KEY))
        .and_then(|v| match v {
            MetaValue::String(s) if !s.trim().is_empty() => Some(s.trim()),
            _ => None,
        })
}

fn sanitize_scope_dir(scope_id: &str) -> Result<String, AttachmentCustodyError> {
    if scope_id.trim().is_empty() {
        return Err(AttachmentCustodyError::InvalidScope(
            "scope_id must not be empty".to_owned(),
        ));
    }
    if scope_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Ok(scope_id.to_owned());
    }
    let hash = blake3::hash(scope_id.as_bytes()).to_hex();
    Ok(format!("scope_{}", &hash[..32]))
}

fn derive_scoped_subkey(master: &[u8; 32], domain: &[u8], scope_id: &str) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(master);
    hasher.update(domain);
    let sb = scope_id.as_bytes();
    hasher.update(&u32::try_from(sb.len()).unwrap_or(u32::MAX).to_le_bytes());
    hasher.update(sb);
    *hasher.finalize().as_bytes()
}

fn build_custody_aad(scope_id: &str, blob_hex: &str) -> Vec<u8> {
    let sb = scope_id.as_bytes();
    let hb = blob_hex.as_bytes();
    let mut aad = Vec::with_capacity(32 + sb.len() + hb.len());
    aad.extend_from_slice(b"monoharness.attachment.v1");
    aad.extend_from_slice(&u32::try_from(sb.len()).unwrap_or(u32::MAX).to_le_bytes());
    aad.extend_from_slice(sb);
    aad.extend_from_slice(&u32::try_from(hb.len()).unwrap_or(u32::MAX).to_le_bytes());
    aad.extend_from_slice(hb);
    aad
}

fn build_staging_aad(scope_id: Option<&str>, blob_ref: &str, sha256_hex: &str) -> Vec<u8> {
    let sc = scope_id.unwrap_or("");
    let mut aad = Vec::with_capacity(48 + sc.len() + blob_ref.len() + sha256_hex.len());
    aad.extend_from_slice(b"monoharness.staging.v1");
    aad.extend_from_slice(&(sc.len() as u32).to_le_bytes());
    aad.extend_from_slice(sc.as_bytes());
    aad.extend_from_slice(&(blob_ref.len() as u32).to_le_bytes());
    aad.extend_from_slice(blob_ref.as_bytes());
    aad.extend_from_slice(sha256_hex.as_bytes());
    aad
}

fn encrypt_aead(
    key_bytes: &[u8; 32],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, AttachmentCustodyError> {
    let cipher = XChaCha20Poly1305::new(&Key::<XChaCha20Poly1305>::from(*key_bytes));
    let nonce = XNonce::generate();
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| AttachmentCustodyError::AeadTamper {
            path: "<encrypt>".to_owned(),
            detail: "XChaCha20Poly1305 encryption failed".to_owned(),
        })?;
    let mut out = Vec::with_capacity(AEAD_FILE_MAGIC.len() + AEAD_NONCE_LEN + ciphertext.len());
    out.extend_from_slice(AEAD_FILE_MAGIC);
    out.extend_from_slice(nonce.as_slice());
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

fn decrypt_aead(
    key_bytes: &[u8; 32],
    aad: &[u8],
    sealed: &[u8],
    path: &Path,
) -> Result<Vec<u8>, AttachmentCustodyError> {
    let min_len = AEAD_FILE_MAGIC.len() + AEAD_NONCE_LEN + AEAD_TAG_LEN;
    if sealed.len() < min_len {
        return Err(AttachmentCustodyError::AeadTamper {
            path: path.display().to_string(),
            detail: format!("truncated AEAD blob ({} < {min_len} bytes)", sealed.len()),
        });
    }
    if &sealed[..AEAD_FILE_MAGIC.len()] != AEAD_FILE_MAGIC {
        return Err(AttachmentCustodyError::AeadTamper {
            path: path.display().to_string(),
            detail: "invalid AEAD magic header".to_owned(),
        });
    }
    let nonce_start = AEAD_FILE_MAGIC.len();
    let nonce_end = nonce_start + AEAD_NONCE_LEN;
    let nonce_arr: [u8; AEAD_NONCE_LEN] =
        sealed[nonce_start..nonce_end].try_into().map_err(|_| {
            AttachmentCustodyError::AeadTamper {
                path: path.display().to_string(),
                detail: "invalid nonce length".to_owned(),
            }
        })?;
    let nonce = XNonce::from(nonce_arr);
    let cipher = XChaCha20Poly1305::new(&Key::<XChaCha20Poly1305>::from(*key_bytes));
    cipher
        .decrypt(
            &nonce,
            Payload {
                msg: &sealed[nonce_end..],
                aad,
            },
        )
        .map_err(|_| AttachmentCustodyError::AeadTamper {
            path: path.display().to_string(),
            detail: "AEAD tag verification failed (tampered or wrong scope key)".to_owned(),
        })
}

fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> Result<(), AttachmentCustodyError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| AttachmentCustodyError::Io {
            path: parent.display().to_string(),
            detail: e.to_string(),
        })?;
    }
    let tmp_name = format!(
        ".tmp_{}_{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("blob"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    {
        let mut f = fs::File::create(&tmp_path).map_err(|e| AttachmentCustodyError::Io {
            path: tmp_path.display().to_string(),
            detail: e.to_string(),
        })?;
        f.write_all(bytes).map_err(|e| AttachmentCustodyError::Io {
            path: tmp_path.display().to_string(),
            detail: e.to_string(),
        })?;
        f.sync_all().map_err(|e| AttachmentCustodyError::Io {
            path: tmp_path.display().to_string(),
            detail: e.to_string(),
        })?;
    }
    fs::rename(&tmp_path, path).map_err(|e| AttachmentCustodyError::Io {
        path: path.display().to_string(),
        detail: e.to_string(),
    })?;
    Ok(())
}

fn secure_overwrite_and_unlink(path: &Path) -> Result<u64, AttachmentCustodyError> {
    if !path.exists() {
        return Ok(0);
    }
    let meta = fs::metadata(path).map_err(|e| AttachmentCustodyError::Io {
        path: path.display().to_string(),
        detail: e.to_string(),
    })?;
    let len = meta.len();
    if len > 0 {
        let mut file =
            OpenOptions::new()
                .write(true)
                .open(path)
                .map_err(|e| AttachmentCustodyError::Io {
                    path: path.display().to_string(),
                    detail: e.to_string(),
                })?;
        file.seek(SeekFrom::Start(0))
            .map_err(|e| AttachmentCustodyError::Io {
                path: path.display().to_string(),
                detail: e.to_string(),
            })?;
        let zeros = [0u8; 4096];
        let mut rem = len;
        while rem > 0 {
            let chunk = usize::try_from(rem.min(zeros.len() as u64)).unwrap_or(zeros.len());
            file.write_all(&zeros[..chunk])
                .map_err(|e| AttachmentCustodyError::Io {
                    path: path.display().to_string(),
                    detail: e.to_string(),
                })?;
            rem -= chunk as u64;
        }
        file.sync_all().map_err(|e| AttachmentCustodyError::Io {
            path: path.display().to_string(),
            detail: e.to_string(),
        })?;
    }
    fs::remove_file(path).map_err(|e| AttachmentCustodyError::Io {
        path: path.display().to_string(),
        detail: e.to_string(),
    })?;
    Ok(len)
}

fn prune_empty_parent_dirs(file_path: &Path, stop_at: &Path) {
    let mut cur = file_path.parent();
    while let Some(dir) = cur {
        if dir == stop_at || !dir.starts_with(stop_at) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

fn zero_bytes(buf: &mut [u8]) {
    buf.fill(0);
}

/// Computes lowercase hex SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        let hi = from_hex_nibble(bytes[2 * i])?;
        let lo = from_hex_nibble(bytes[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

const fn from_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_supported_magic_bytes() {
        assert_eq!(
            sniff_attachment_mime(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1]),
            Some("image/png")
        );
        assert_eq!(
            sniff_attachment_mime(&[0xff, 0xd8, 0xff, 0x00]),
            Some("image/jpeg")
        );
        assert_eq!(sniff_attachment_mime(b"GIF89a...."), Some("image/gif"));
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0u8; 4]);
        webp.extend_from_slice(b"WEBP");
        assert_eq!(sniff_attachment_mime(&webp), Some("image/webp"));
        assert_eq!(sniff_attachment_mime(b"%PDF-1.7"), Some("application/pdf"));
        assert_eq!(sniff_attachment_mime(b"plain text"), None);
        assert_eq!(sniff_attachment_mime(&[]), None);
    }

    #[test]
    fn custody_roundtrip_handle_lookup_and_scope_isolation() {
        let dir = std::env::temp_dir().join(format!("att-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = AttachmentStore::open(
            &dir,
            AttachmentMasterKey::from_secret_str("test-master-key-material-0123"),
        )
        .expect("open store");
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 9, 9];
        let handle = store
            .ingest_inline_bytes(
                "soul-a",
                &ActorId::new("per_owner"),
                None,
                ModalitySlot::Image,
                &png,
                Time::from_millis(1000),
            )
            .expect("ingest");
        assert_eq!(
            store
                .handle_for_scope_id("soul-a", &handle.handle_id)
                .expect("lookup"),
            handle
        );
        assert!(
            store
                .handle_for_scope_id("soul-b", &handle.handle_id)
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_blob_committed_resolves_by_possession_without_scope_meta() {
        let dir = std::env::temp_dir().join(format!("att-getblob-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = Time::from_millis(1_700_000_000_000);
        let store = AttachmentStore::open(
            &dir,
            AttachmentMasterKey::from_secret_str("test-master-key-material-0123"),
        )
        .expect("open store");
        let store = Arc::new(Mutex::new(store));
        let handle = {
            let mut guard = store.lock_unpoisoned("attachment store lock");
            guard
                .ingest_inline_bytes(
                    "per_owner",
                    &ActorId::new("per_owner"),
                    None,
                    ModalitySlot::SensorBlob,
                    b"%PDF-1.7 fake bytes",
                    now,
                )
                .expect("ingest blob")
        };
        let get = |meta_scope: Option<&str>| {
            let mut headers = monoharness_protocol::Waist2Headers::new("test-blob-get");
            if let Some(scope) = meta_scope {
                headers
                    .meta
                    .insert("scope_id".to_owned(), MetaValue::String(scope.to_owned()));
            }
            BlobGetParams {
                headers,
                blob_ref: handle.handle_id.clone(),
                expected_sha256: None,
            }
        };
        let guard = store.lock_unpoisoned("attachment store lock");
        // Body-side bridges (pdf.index) send no scope meta: possession of the
        // full handle id resolves the blob in its owning scope.
        let res = guard
            .get_blob(None, get(None), now)
            .expect("possession get without scope meta");
        assert_eq!(
            res.bytes.map(|p| p.0),
            Some(b"%PDF-1.7 fake bytes".to_vec())
        );
        // An asserted scope must match the owning scope exactly.
        guard
            .get_blob(None, get(Some("per_owner")), now)
            .expect("get with owning scope meta");
        assert!(
            guard.get_blob(None, get(Some("other_scope")), now).is_err(),
            "asserted foreign scope must not resolve"
        );
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_photo_of_a_connected_app_becomes_an_attachment() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().expect("folder");
        let now = Time::from_millis(1_000);
        let key = AttachmentMasterKey::from_secret_str("test-master-key-material-0123");
        let store = AttachmentStore::open(dir.path(), key).expect("store");
        let store = Arc::new(Mutex::new(store));
        let clock = Arc::new(crate::clock::VirtualClock::new(now));
        let mut bridge = GatewayAttachmentBridge::new(Arc::clone(&store), clock);
        // Larger as text than what a message may have.
        let photo = vec![9u8; 220 * 1024];
        let encoded = base64::engine::general_purpose::STANDARD.encode(&photo);
        let message = serde_json::json!({ "type": "media", "kind": "image", "mime_type": "image/jpeg", "caption": "ini", "media": { "bytes_base64": encoded } });
        let mut percept = Percept::minimal(
            ActorId::new("guest_1"),
            monoharness_protocol::PlaceId::new("wa:dm:628"),
            monoharness_protocol::Audience::new([ActorId::new("guest_1")]),
            now,
            OpaquePayload::from_bytes(message.to_string().into_bytes()),
        );
        bridge
            .ingest_percept_attachments(&BodyId::new("whatsapp"), &mut percept)
            .expect("taken in");
        assert_eq!(percept.attachments[0].modality_slot, ModalitySlot::Image);
        assert_eq!(percept.attachments[0].byte_len, photo.len() as u64);
        let left = String::from_utf8_lossy(percept.payload.as_bytes()).into_owned();
        assert!(left.contains("ini") && !left.contains("bytes_base64"));
    }

    #[test]
    fn marker_for_custody_blob_becomes_percept_attachment_unknown_marker_untouched() {
        let dir = std::env::temp_dir().join(format!("att-marker-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = Time::from_millis(1_700_000_000_000);
        let store = AttachmentStore::open(
            &dir,
            AttachmentMasterKey::from_secret_str("test-master-key-material-0123"),
        )
        .expect("open store");
        let store = Arc::new(Mutex::new(store));
        let handle = {
            let mut guard = store.lock_unpoisoned("attachment store lock");
            guard
                .ingest_inline_bytes(
                    "web",
                    &ActorId::new("per_owner"),
                    None,
                    ModalitySlot::SensorBlob,
                    b"%PDF-1.7 fake bytes",
                    now,
                )
                .expect("ingest web blob")
        };
        let mut bridge = GatewayAttachmentBridge::new(
            Arc::clone(&store),
            Arc::new(crate::clock::VirtualClock::new(now)),
        );
        let unknown = "att:web:00000000000000000000000000000000";
        let text = format!(
            "please read this\n[attachment:{}]\n[attachment:{}]",
            handle.handle_id, unknown
        );
        let mut percept = Percept::minimal(
            ActorId::new("per_owner"),
            monoharness_protocol::PlaceId::new("web:chat"),
            monoharness_protocol::Audience::new([ActorId::new("per_owner"), ActorId::new("soul")]),
            now,
            OpaquePayload::from_bytes(text.as_bytes().to_vec()),
        );
        bridge
            .ingest_percept_attachments(&BodyId::new("mod-test"), &mut percept)
            .expect("seam ingest");
        assert_eq!(percept.attachments.len(), 1);
        // Web-scope blob is promoted into the percept actor's scope so tools
        // resolving by actor scope (e.g. `pdf.index`) can fetch it.
        let promoted = &percept.attachments[0];
        assert_ne!(promoted.handle_id, handle.handle_id);
        assert!(
            promoted.handle_id.starts_with("att:per_owner:"),
            "promoted handle: {}",
            promoted.handle_id
        );
        {
            let mut guard = store.lock_unpoisoned("attachment store lock");
            let bytes = guard
                .fetch_scoped_bytes("per_owner", &promoted.handle_id, now)
                .expect("promoted blob fetchable in actor scope");
            assert_eq!(bytes, b"%PDF-1.7 fake bytes");
        }
        let payload = String::from_utf8(percept.payload.as_bytes().to_vec()).expect("utf8");
        assert!(
            payload.contains(unknown),
            "unknown marker stays as text: {payload}"
        );
        assert!(
            !payload.contains(&handle.handle_id),
            "web marker rewritten to promoted id: {payload}"
        );
        assert!(
            payload.contains(&promoted.handle_id),
            "promoted id present in text: {payload}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
