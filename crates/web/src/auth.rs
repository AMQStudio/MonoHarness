//! Localhost security model: one-time boot token exchange, local owner
//! credentials (register/login/logout), session cookies, loopback `Host`
//! enforcement, CSRF + `Origin` checks on mutations.
//!
//! Owner credentials live in `<data_dir>/web_auth.json` (mode `0600`,
//! atomic temp+rename) as a salted PBKDF2-HMAC-SHA256 hash — plaintext
//! passwords are never stored or logged. Failed logins are rate limited
//! in memory (10 per minute per process).
//!
//! Authenticated web sessions persist in `<data_dir>/web_auth_sessions.json`
//! (mode `0600`, atomic temp+rename) storing SHA-256 hashes of session
//! tokens, their bound CSRF tokens, and creation/expiration timestamps.

use std::collections::{BTreeMap, VecDeque};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, HeaderValue, header};
use sha2::Digest as _;
use sha2::Sha256;

/// Cookie carrying the session id; see [`AuthState::cookie_name`].
const SESSION_COOKIE: &str = "mono_session";
/// Cookie the boot link sets before the owner exists; it proves the register request comes
/// from the browser the boot link opened.
const SETUP_COOKIE: &str = "mono_setup";
/// Header mutating `/api/*` requests must present with the CSRF token.
pub const CSRF_HEADER: &str = "x-mono-csrf";
/// Default lifetime for persisted owner web sessions (30 days in seconds).
pub const SESSION_TTL_SECS: u64 = 30 * 24 * 60 * 60;
/// Default lifetime for persisted owner web sessions in milliseconds.
pub const SESSION_TTL_MS: u64 = SESSION_TTL_SECS * 1000;
/// Maximum number of persisted sessions retained on disk.
pub const MAX_PERSISTED_SESSIONS: usize = 32;
const SESSIONS_FILE_VERSION: u32 = 1;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PersistedSession {
    token_hash_hex: String,
    csrf_token: String,
    created_at_ms: u64,
    expires_at_ms: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PersistedSessionStore {
    version: u32,
    sessions: Vec<PersistedSession>,
}

#[derive(Debug, Clone)]
struct SessionEntry {
    csrf_token: String,
    created_at_ms: u64,
    expires_at_ms: u64,
    persisted: bool,
}

#[derive(Debug)]
struct SessionStore {
    path: Option<PathBuf>,
    entries: BTreeMap<String, SessionEntry>,
}

/// Auth secrets + live sessions (`sha256(session_id) -> SessionEntry`):
/// the per-boot session (CLI-opened browser) plus any session issued by
/// register/login (persisted to `<data_dir>/web_auth_sessions.json` when bound).
#[derive(Debug)]
pub struct AuthState {
    boot_token: String,
    /// Set once the boot token has signed a browser in; the token is single-use.
    boot_token_spent: AtomicBool,
    session_id: String,
    csrf_token: String,
    sessions: Mutex<SessionStore>,
    port: Arc<AtomicU16>,
}

impl AuthState {
    /// `<data_dir>/web_auth_sessions.json`.
    #[must_use]
    pub fn sessions_path(data_dir: &Path) -> PathBuf {
        data_dir.join("web_auth_sessions.json")
    }

    /// Generates fresh 256-bit boot token, session id, and CSRF token (in-memory
    /// until bound to a data directory via [`AuthState::bind_data_dir`]).
    pub fn generate(port: u16) -> Self {
        let session_id = random_hex_32();
        let csrf_token = random_hex_32();
        let now = now_epoch_ms_u64();
        let mut entries = BTreeMap::new();
        entries.insert(
            hash_session_token(&session_id),
            SessionEntry {
                csrf_token: csrf_token.clone(),
                created_at_ms: now,
                expires_at_ms: now.saturating_add(SESSION_TTL_MS),
                persisted: false,
            },
        );
        Self {
            boot_token: random_hex_32(),
            boot_token_spent: AtomicBool::new(false),
            session_id,
            csrf_token,
            sessions: Mutex::new(SessionStore {
                path: None,
                entries,
            }),
            port: Arc::new(AtomicU16::new(port)),
        }
    }

    /// Creates auth state bound to `<data_dir>/web_auth_sessions.json` and
    /// loads any unexpired persisted sessions from disk.
    pub fn load_or_init(data_dir: &Path) -> Self {
        let state = Self::generate(0);
        if let Err(e) = state.bind_data_dir(data_dir) {
            eprintln!("web auth: failed to load persisted sessions: {e}");
        }
        state
    }

    /// Binds this `AuthState` to `<data_dir>/web_auth_sessions.json` and loads
    /// any unexpired persisted sessions. Idempotent once bound to the same dir.
    pub fn bind_data_dir(&self, data_dir: &Path) -> Result<(), AuthError> {
        let path = Self::sessions_path(data_dir);
        let mut store = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if store.path.as_ref() == Some(&path) {
            return Ok(());
        }
        store.path = Some(path.clone());
        let (loaded, mut dirty) = load_persisted_sessions(&path, now_epoch_ms_u64());
        if store.entries.values().any(|entry| entry.persisted) {
            dirty = true;
        }
        for session in loaded {
            store
                .entries
                .entry(session.token_hash_hex)
                .or_insert(SessionEntry {
                    csrf_token: session.csrf_token,
                    created_at_ms: session.created_at_ms,
                    expires_at_ms: session.expires_at_ms,
                    persisted: true,
                });
        }
        if Self::trim_persisted_locked(&mut store.entries) {
            dirty = true;
        }
        if dirty {
            Self::write_persisted_locked(&path, &store.entries)?;
        }
        Ok(())
    }

    fn trim_persisted_locked(entries: &mut BTreeMap<String, SessionEntry>) -> bool {
        let mut persisted: Vec<(u64, String)> = entries
            .iter()
            .filter(|(_, v)| v.persisted)
            .map(|(k, v)| (v.created_at_ms, k.clone()))
            .collect();
        if persisted.len() <= MAX_PERSISTED_SESSIONS {
            return false;
        }
        persisted.sort();
        let excess = persisted.len() - MAX_PERSISTED_SESSIONS;
        for (_, key) in persisted.into_iter().take(excess) {
            entries.remove(&key);
        }
        true
    }

    fn write_persisted_locked(
        path: &Path,
        entries: &BTreeMap<String, SessionEntry>,
    ) -> Result<(), AuthError> {
        let mut sessions: Vec<PersistedSession> = entries
            .iter()
            .filter(|(_, v)| v.persisted)
            .map(|(token_hash_hex, v)| PersistedSession {
                token_hash_hex: token_hash_hex.clone(),
                csrf_token: v.csrf_token.clone(),
                created_at_ms: v.created_at_ms,
                expires_at_ms: v.expires_at_ms,
            })
            .collect();
        sessions.sort_by_key(|s| (s.created_at_ms, s.token_hash_hex.clone()));
        let payload = PersistedSessionStore {
            version: SESSIONS_FILE_VERSION,
            sessions,
        };
        save_json_atomic(path, "web_auth_sessions", &payload)
    }

    fn persist_locked(store: &mut SessionStore) -> Result<(), AuthError> {
        let now = now_epoch_ms_u64();
        store.entries.retain(|_, v| v.expires_at_ms > now);
        Self::trim_persisted_locked(&mut store.entries);
        let Some(path) = store.path.as_ref() else {
            return Ok(());
        };
        Self::write_persisted_locked(path, &store.entries)
    }

    fn try_issue_session_with_ttl(&self, ttl_ms: u64) -> Result<(String, String), AuthError> {
        let session_id = random_hex_32();
        let csrf_token = random_hex_32();
        let now = now_epoch_ms_u64();
        let expires_at_ms = now.saturating_add(ttl_ms);
        let hash = hash_session_token(&session_id);
        let mut store = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        store.entries.insert(
            hash.clone(),
            SessionEntry {
                csrf_token: csrf_token.clone(),
                created_at_ms: now,
                expires_at_ms,
                persisted: true,
            },
        );
        if let Err(e) = Self::persist_locked(&mut store) {
            store.entries.remove(&hash);
            return Err(e);
        }
        Ok((session_id, csrf_token))
    }

    /// Issues and persists a fresh authenticated session, returning `(session_id, csrf_token)`.
    pub fn try_issue_session(&self) -> Result<(String, String), AuthError> {
        self.try_issue_session_with_ttl(SESSION_TTL_MS)
    }

    /// Persists the boot session when still active (e.g. on `/auth/boot`), or
    /// issues and persists a fresh session if the boot session was revoked/expired.
    pub fn persist_boot_session(&self) -> Result<String, AuthError> {
        let boot_hash = hash_session_token(&self.session_id);
        let now = now_epoch_ms_u64();
        {
            let mut store = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let found_key = store
                .entries
                .iter()
                .find(|(k, v)| ct_eq(k, &boot_hash) && v.expires_at_ms > now)
                .map(|(k, _)| k.clone());
            if let Some(key) = found_key {
                let was_persisted = store.entries.get(&key).is_some_and(|v| v.persisted);
                if !was_persisted {
                    if let Some(entry) = store.entries.get_mut(&key) {
                        entry.persisted = true;
                    }
                    if let Err(e) = Self::persist_locked(&mut store) {
                        if let Some(entry) = store.entries.get_mut(&key) {
                            entry.persisted = false;
                        }
                        return Err(e);
                    }
                }
                return Ok(self.session_id.clone());
            }
        }
        let (sid, _) = self.try_issue_session()?;
        Ok(sid)
    }

    /// Revokes one session (logout) and removes it from persisted storage;
    /// unknown ids are a no-op.
    pub fn try_revoke_session(&self, session_id: &str) -> Result<(), AuthError> {
        if session_id.is_empty() {
            return Ok(());
        }
        let target_hash = hash_session_token(session_id);
        let mut store = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let before = store.entries.len();
        store.entries.retain(|k, _| !ct_eq(k, &target_hash));
        if store.entries.len() != before {
            Self::persist_locked(&mut store)?;
        }
        Ok(())
    }

    /// The CSRF token bound to `session_id`, when that session is live and unexpired.
    #[must_use]
    pub fn csrf_for_session(&self, session_id: &str) -> Option<String> {
        if session_id.is_empty() {
            return None;
        }
        let target_hash = hash_session_token(session_id);
        let now = now_epoch_ms_u64();
        let mut store = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        store.entries.retain(|_, v| v.expires_at_ms > now);
        let mut matched = None;
        for (k, v) in &store.entries {
            if ct_eq(k, &target_hash) {
                matched = Some(v.csrf_token.clone());
            }
        }
        matched
    }

    /// True when `session_id` names a live session.
    #[must_use]
    pub fn has_session(&self, session_id: &str) -> bool {
        self.csrf_for_session(session_id).is_some()
    }

    /// Cookies do not tell ports apart, so the name does: two of these apps on one computer would
    /// sign each other out.
    fn cookie_name(&self, name: &str) -> String {
        match self.port() {
            0 => name.to_owned(),
            port => format!("{name}_{port}"),
        }
    }

    /// The session id that a request carries, if any.
    #[must_use]
    pub fn session_in<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        let cookies = headers.get(header::COOKIE)?.to_str().ok();
        cookie_value(cookies, &self.cookie_name(SESSION_COOKIE))
    }

    /// `Set-Cookie` value issuing `session_id`.
    #[must_use]
    pub fn cookie_value_for(&self, session_id: &str) -> String {
        format!(
            "{}={session_id}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_TTL_SECS}",
            self.cookie_name(SESSION_COOKIE)
        )
    }

    /// `Set-Cookie` value the boot link sets before registration (see [`SETUP_COOKIE`]).
    #[must_use]
    pub fn setup_cookie_value(&self) -> String {
        format!(
            "{}={}; HttpOnly; SameSite=Strict; Path=/api/auth; Max-Age=3600",
            self.cookie_name(SETUP_COOKIE),
            self.boot_token
        )
    }

    /// `true` when a register request proves it came through the boot link: the setup cookie
    /// the link set, or the boot token itself (for scripts that read the printed boot URL).
    #[must_use]
    pub fn proves_boot_link(&self, cookie_header: Option<&str>, body_token: Option<&str>) -> bool {
        cookie_value(cookie_header, &self.cookie_name(SETUP_COOKIE))
            .or(body_token)
            .is_some_and(|t| ct_eq(t, &self.boot_token))
    }

    /// `Set-Cookie` value clearing the session cookie (logout).
    #[must_use]
    pub fn clear_cookie_value(&self) -> String {
        format!(
            "{}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0",
            self.cookie_name(SESSION_COOKIE)
        )
    }

    /// Records the actually-bound port (0 = ephemeral still binding).
    pub fn set_port(&self, port: u16) {
        self.port.store(port, Ordering::SeqCst);
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port.load(Ordering::SeqCst)
    }

    #[must_use]
    pub fn boot_token(&self) -> &str {
        &self.boot_token
    }

    /// Claims the boot token's single sign-in. Returns `false` once a browser has already
    /// been signed in with it, so a leaked boot URL cannot open another owner session.
    pub fn claim_boot_sign_in(&self) -> bool {
        !self.boot_token_spent.swap(true, Ordering::SeqCst)
    }

    /// Gives the boot sign-in back when issuing its session failed.
    pub fn release_boot_sign_in(&self) {
        self.boot_token_spent.store(false, Ordering::SeqCst);
    }

    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    #[must_use]
    pub fn csrf_token(&self) -> &str {
        &self.csrf_token
    }

    /// `Set-Cookie` value issued by the boot exchange.
    #[must_use]
    pub fn session_cookie_value(&self) -> String {
        self.cookie_value_for(&self.session_id)
    }
}

fn hash_session_token(session_id: &str) -> String {
    let digest = Sha256::digest(session_id.as_bytes());
    hex_encode(&digest)
}

fn is_valid_token_hash_hex(s: &str) -> bool {
    s.len() == 64 && hex_decode(s).is_some()
}

fn load_persisted_sessions(path: &Path, now_ms: u64) -> (Vec<PersistedSession>, bool) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (Vec::new(), false);
    };
    let Ok(parsed) = serde_json::from_str::<PersistedSessionStore>(&text) else {
        return (Vec::new(), false);
    };
    if parsed.version != SESSIONS_FILE_VERSION {
        return (Vec::new(), false);
    }
    let mut valid = Vec::new();
    let mut dirty = false;
    for session in parsed.sessions {
        if session.expires_at_ms > now_ms
            && is_valid_token_hash_hex(&session.token_hash_hex)
            && !session.csrf_token.is_empty()
        {
            valid.push(session);
        } else {
            dirty = true;
        }
    }
    (valid, dirty)
}

/// 32 random bytes as lowercase hex (64 chars).
#[must_use]
pub fn random_hex_32() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS RNG must be available for boot tokens");
    hex_encode(&bytes)
}

#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Constant-time-ish equality for token comparison.
#[must_use]
pub fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// True when `host` (optionally `host:port`) names loopback.
#[must_use]
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    let (name, port) = match host.strip_prefix('[') {
        Some(rest) => rest.split_once(']').unwrap_or_default(),
        None => host.split_at(host.find(':').unwrap_or(host.len())),
    };
    let has_port =
        port.is_empty() || (port.strip_prefix(':')).is_some_and(|port| port.parse::<u16>().is_ok());
    has_port && matches!(name, "127.0.0.1" | "localhost" | "::1")
}

/// Extracts the value of cookie `name`, if present.
fn cookie_value<'a>(cookie_header: Option<&'a str>, name: &str) -> Option<&'a str> {
    let header = cookie_header?;
    for part in header.split(';') {
        let part = part.trim();
        if let Some(v) = part
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='))
        {
            return Some(v.trim());
        }
    }
    None
}

/// Whether a request that changes something comes from this server's own page. The browser sets
/// both headers: `Origin` names the page, `Host` the address it asked. They agree also when the
/// port is forwarded (SSH, an editor), and differ for any other page, also one on this computer.
#[must_use]
pub fn is_own_origin(headers: &HeaderMap, bound_port: u16) -> bool {
    let text = |name| {
        headers
            .get(name)
            .and_then(|v: &HeaderValue| v.to_str().ok())
    };
    let Some(origin) = text(header::ORIGIN) else {
        return true;
    };
    let Some(page) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .filter(|page| is_loopback_host(page))
    else {
        return false;
    };
    let port = page
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse().ok());
    text(header::HOST) == Some(page) || port == Some(bound_port)
}

// ------------------------------------------------------- owner credentials

/// PBKDF2-HMAC-SHA256 work factor for stored owner password hashes.
pub const PBKDF2_ITERATIONS: u32 = 100_000;
/// Random salt length (bytes) for new password hashes.
pub const PASSWORD_SALT_BYTES: usize = 16;
/// Failed-login budget per rolling minute (in-memory, per process).
pub const MAX_FAILED_LOGINS_PER_MINUTE: usize = 10;

/// Persisted owner credentials (`<data_dir>/web_auth.json`). Never holds
/// the plaintext password.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OwnerCredentials {
    pub username: String,
    pub salt_hex: String,
    pub hash_hex: String,
    pub iterations: u32,
    /// ISO-8601 UTC registration timestamp.
    pub created_at: String,
}

/// Why a register/login attempt was refused (HTTP mapping in `routes.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    AlreadyRegistered,
    InvalidUsername,
    InvalidPassword,
    BadCredentials,
    RateLimited,
    Io(String),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRegistered => write!(f, "owner already registered"),
            Self::InvalidUsername => write!(f, "invalid username"),
            Self::InvalidPassword => write!(f, "invalid password"),
            Self::BadCredentials => write!(f, "invalid credentials"),
            Self::RateLimited => write!(f, "too many failed login attempts"),
            Self::Io(e) => write!(f, "credential store error: {e}"),
        }
    }
}

impl std::error::Error for AuthError {}

fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        block[..32].copy_from_slice(&hashed);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0u8; 64];
    let mut opad = [0u8; 64];
    for i in 0..64 {
        ipad[i] = block[i] ^ 0x36;
        opad[i] = block[i] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    for part in parts {
        inner.update(part);
    }
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let out = outer.finalize();
    let mut key32 = [0u8; 32];
    key32.copy_from_slice(&out);
    key32
}

/// PBKDF2-HMAC-SHA256 with a 32-byte derived key (single block).
#[must_use]
pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let block_index = 1u32.to_be_bytes();
    let mut u = hmac_sha256(password, &[salt, &block_index]);
    let mut t = u;
    for _ in 1..iterations.max(1) {
        u = hmac_sha256(password, &[&u]);
        for i in 0..32 {
            t[i] ^= u[i];
        }
    }
    t
}

#[must_use]
pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let bytes = s.as_bytes();
    let val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(s.len() / 2);
    for pair in bytes.chunks(2) {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Some(out)
}

fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`) from unix epoch millis.
fn iso8601_utc(epoch_ms: u128) -> String {
    let secs = (epoch_ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm), proleptic Gregorian.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

fn now_epoch_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

fn now_epoch_ms_u64() -> u64 {
    u64::try_from(now_epoch_ms()).unwrap_or(u64::MAX)
}

/// Local owner credential store + in-memory login rate limiter.
#[derive(Debug)]
pub struct OwnerAuth {
    path: PathBuf,
    credentials: Mutex<Option<OwnerCredentials>>,
    failures: Mutex<VecDeque<Instant>>,
}

impl OwnerAuth {
    /// Loads credentials from `<data_dir>/web_auth.json` when present and
    /// parseable; a missing/corrupt file reads as "not registered".
    pub fn load(data_dir: &Path) -> Self {
        let path = Self::credentials_path(data_dir);
        let credentials = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<OwnerCredentials>(&text).ok());
        Self {
            path,
            credentials: Mutex::new(credentials),
            failures: Mutex::new(VecDeque::new()),
        }
    }

    /// `<data_dir>/web_auth.json`.
    #[must_use]
    pub fn credentials_path(data_dir: &Path) -> PathBuf {
        data_dir.join("web_auth.json")
    }

    #[must_use]
    pub fn is_registered(&self) -> bool {
        self.credentials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    #[must_use]
    pub fn username(&self) -> Option<String> {
        self.credentials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|c| c.username.clone())
    }

    fn prune_failures(&self, failures: &mut VecDeque<Instant>) {
        let cutoff = Instant::now() - std::time::Duration::from_secs(60);
        while failures.front().is_some_and(|t| *t < cutoff) {
            failures.pop_front();
        }
    }

    /// True when the failed-login budget for the last minute is exhausted.
    #[must_use]
    pub fn rate_limited(&self) -> bool {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        self.prune_failures(&mut failures);
        failures.len() >= MAX_FAILED_LOGINS_PER_MINUTE
    }

    /// Registers the single local owner. Succeeds only when no credentials
    /// are stored yet; passwords are hashed with PBKDF2-HMAC-SHA256.
    pub fn register(&self, username: &str, password: &str) -> Result<OwnerCredentials, AuthError> {
        let username = username.trim();
        if username.is_empty()
            || username.chars().count() > 64
            || username.chars().any(char::is_control)
        {
            return Err(AuthError::InvalidUsername);
        }
        if password.chars().count() < 8 || password.chars().count() > 512 {
            return Err(AuthError::InvalidPassword);
        }
        let mut slot = self.credentials.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err(AuthError::AlreadyRegistered);
        }
        let mut salt = [0u8; PASSWORD_SALT_BYTES];
        getrandom::fill(&mut salt).map_err(|e| AuthError::Io(e.to_string()))?;
        let hash = pbkdf2_hmac_sha256(password.as_bytes(), &salt, PBKDF2_ITERATIONS);
        let creds = OwnerCredentials {
            username: username.to_owned(),
            salt_hex: hex_encode(&salt),
            hash_hex: hex_encode(&hash),
            iterations: PBKDF2_ITERATIONS,
            created_at: iso8601_utc(now_epoch_ms()),
        };
        save_credentials_atomic(&self.path, &creds)?;
        *slot = Some(creds.clone());
        Ok(creds)
    }

    /// Takes one slot of the per-minute login budget before the password is
    /// checked, so attempts running in parallel cannot all pass the limit check
    /// before any of them is counted. The slot stays as a failure unless the
    /// attempt succeeds.
    fn reserve_attempt(&self) -> bool {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        self.prune_failures(&mut failures);
        if failures.len() >= MAX_FAILED_LOGINS_PER_MINUTE {
            return false;
        }
        failures.push_back(Instant::now());
        true
    }

    /// Verifies a login attempt in constant time (including for unknown
    /// usernames, which still pay a PBKDF2 round). Counts every attempt
    /// against the rate limit before checking it, and clears the count on success.
    pub fn verify(&self, username: &str, password: &str) -> Result<(), AuthError> {
        if !self.reserve_attempt() {
            return Err(AuthError::RateLimited);
        }
        let creds = self
            .credentials
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(creds) = creds else {
            let _ = pbkdf2_hmac_sha256(
                password.as_bytes(),
                &[0u8; PASSWORD_SALT_BYTES],
                PBKDF2_ITERATIONS,
            );
            return Err(AuthError::BadCredentials);
        };
        let salt = hex_decode(&creds.salt_hex).unwrap_or_default();
        let expected = hex_decode(&creds.hash_hex).unwrap_or_default();
        let candidate = pbkdf2_hmac_sha256(password.as_bytes(), &salt, creds.iterations.max(1));
        let ok = ct_eq_bytes(&candidate, &expected) && ct_eq(username.trim(), &creds.username);
        if ok {
            self.failures
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            Ok(())
        } else {
            Err(AuthError::BadCredentials)
        }
    }
}

/// Atomic JSON write: temp file in the same directory (mode `0600` on
/// Unix), fsync, then rename over `path`.
fn save_json_atomic<T: serde::Serialize>(
    path: &Path,
    tmp_prefix: &str,
    value: &T,
) -> Result<(), AuthError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| AuthError::Io(e.to_string()))?;
    let tmp = parent.join(format!(
        ".{tmp_prefix}.tmp-{}-{}",
        std::process::id(),
        &random_hex_32()[..8]
    ));
    let text = serde_json::to_string_pretty(value).map_err(|e| AuthError::Io(e.to_string()))?;
    let write_outcome = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()
    })();
    if let Err(e) = write_outcome {
        let _ = std::fs::remove_file(&tmp);
        return Err(AuthError::Io(e.to_string()));
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        AuthError::Io(e.to_string())
    })
}

/// Atomic credential write over `web_auth.json`.
fn save_credentials_atomic(path: &Path, creds: &OwnerCredentials) -> Result<(), AuthError> {
    save_json_atomic(path, "web_auth", creds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_host_accepts_local_names_with_ports() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("127.0.0.1:3847"));
        assert!(is_loopback_host("localhost:5173"));
        assert!(!is_loopback_host("example.com"));
        assert!(!is_loopback_host("192.168.1.5:3847"));
        assert!(!is_loopback_host("evil-localhost845:80"));
    }

    #[test]
    fn only_this_servers_own_page_may_change_something() {
        let from = |origin: Option<&str>, host: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, host.parse().expect("host"));
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, origin.parse().expect("origin"));
            }
            is_own_origin(&headers, 3847)
        };
        assert!(from(Some("http://127.0.0.1:3847"), "127.0.0.1:3847"));
        assert!(from(Some("http://localhost:3847"), "127.0.0.1:3847"));
        assert!(from(None, "127.0.0.1:3847"));
        // A forwarded port: the page and the address agree.
        assert!(from(Some("http://127.0.0.1:52011"), "127.0.0.1:52011"));
        // Another page on this computer, another site, and a site that asks under its own name.
        assert!(!from(Some("http://127.0.0.1:9999"), "127.0.0.1:3847"));
        assert!(!from(Some("http://evil.example:3847"), "127.0.0.1:3847"));
        assert!(!from(Some("http://evil.example"), "evil.example"));
        assert!(!from(Some("null"), "127.0.0.1:3847"));
    }

    #[test]
    fn tokens_are_64_hex_chars_and_each_port_has_its_own_cookie() {
        let a = AuthState::generate(0);
        assert_eq!(a.boot_token().len(), 64);
        assert_ne!(a.boot_token(), a.session_id());
        assert_ne!(a.csrf_token(), a.boot_token());
        let mut headers = HeaderMap::new();
        assert_eq!(a.session_in(&headers), None);
        let both = "mono_session=abc; mono_session_4431=def; x=y";
        headers.insert(header::COOKIE, HeaderValue::from_static(both));
        assert_eq!(a.session_in(&headers), Some("abc"));
        a.set_port(4431);
        assert_eq!(a.session_in(&headers), Some("def"));
        assert!(a.cookie_value_for("s").starts_with("mono_session_4431=s;"));
        a.set_port(4432);
        assert_eq!(a.session_in(&headers), None);
        assert!(ct_eq("abc", "abc"));
        assert!(!ct_eq("abc", "abd"));
    }

    #[test]
    fn pbkdf2_matches_rfc7914_vector() {
        // PBKDF2-HMAC-SHA256("password", "salt", 1) first 32 bytes.
        let dk = pbkdf2_hmac_sha256(b"password", b"salt", 1);
        assert_eq!(
            hex_encode(&dk),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        let dk2 = pbkdf2_hmac_sha256(b"password", b"salt", 2);
        assert_eq!(
            hex_encode(&dk2),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );
    }

    #[test]
    fn register_verify_and_rate_limit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let auth = OwnerAuth::load(dir.path());
        assert!(!auth.is_registered());
        assert!(matches!(
            auth.register("", "password123"),
            Err(AuthError::InvalidUsername)
        ));
        assert!(matches!(
            auth.register("owner", "short"),
            Err(AuthError::InvalidPassword)
        ));
        let creds = auth
            .register("owner", "correct horse battery")
            .expect("register");
        assert_eq!(creds.iterations, PBKDF2_ITERATIONS);
        assert_eq!(creds.salt_hex.len(), 32);
        assert!(auth.is_registered());
        assert!(matches!(
            auth.register("other", "password123"),
            Err(AuthError::AlreadyRegistered)
        ));
        // Persisted file holds no plaintext and reloads.
        let text = std::fs::read_to_string(dir.path().join("web_auth.json")).expect("read");
        assert!(
            !text.contains("correct horse"),
            "plaintext must not persist"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.path().join("web_auth.json"))
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let reloaded = OwnerAuth::load(dir.path());
        assert_eq!(reloaded.username().as_deref(), Some("owner"));
        assert!(reloaded.verify("owner", "correct horse battery").is_ok());
        assert!(matches!(
            reloaded.verify("owner", "wrong password"),
            Err(AuthError::BadCredentials)
        ));
        assert!(matches!(
            reloaded.verify("nobody", "correct horse battery"),
            Err(AuthError::BadCredentials)
        ));
        // Exhaust the per-minute budget (1 failure recorded above + 9 more).
        for _ in 0..9 {
            let _ = reloaded.verify("owner", "wrong password");
        }
        assert!(reloaded.rate_limited());
        assert!(matches!(
            reloaded.verify("owner", "correct horse battery"),
            Err(AuthError::RateLimited)
        ));
    }

    /// Parallel wrong-password attempts cannot outrun the limiter: at most the
    /// per-minute budget of them reaches the password check.
    #[test]
    fn parallel_login_burst_is_capped_by_the_rate_limit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let auth = std::sync::Arc::new(OwnerAuth::load(dir.path()));
        auth.register("owner", "correct horse battery")
            .expect("register");
        let attempts = MAX_FAILED_LOGINS_PER_MINUTE * 3;
        let start = std::sync::Arc::new(std::sync::Barrier::new(attempts));
        let handles: Vec<_> = (0..attempts)
            .map(|_| {
                let auth = std::sync::Arc::clone(&auth);
                let start = std::sync::Arc::clone(&start);
                std::thread::spawn(move || {
                    start.wait();
                    auth.verify("owner", "wrong password")
                })
            })
            .collect();
        let checked = handles
            .into_iter()
            .map(|h| h.join().expect("join"))
            .filter(|r| matches!(r, Err(AuthError::BadCredentials)))
            .count();
        assert!(
            checked <= MAX_FAILED_LOGINS_PER_MINUTE,
            "{checked} parallel attempts reached the password check, budget is {MAX_FAILED_LOGINS_PER_MINUTE}"
        );
        assert!(auth.rate_limited());
    }

    #[test]
    fn sessions_issue_lookup_and_revoke() {
        let state = AuthState::generate(0);
        assert!(state.has_session(state.session_id()));
        assert_eq!(
            state.csrf_for_session(state.session_id()).as_deref(),
            Some(state.csrf_token())
        );
        let (sid, csrf) = state.try_issue_session().expect("issue session");
        assert_ne!(sid, state.session_id());
        assert_eq!(state.csrf_for_session(&sid).as_deref(), Some(csrf.as_str()));
        assert!(!state.has_session("nope"));
        state.try_revoke_session(&sid).expect("revoke session");
        assert!(!state.has_session(&sid));
        assert!(state.clear_cookie_value().contains("Max-Age=0"));
    }

    #[test]
    fn persisted_sessions_survive_restart_and_clear_on_logout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = AuthState::load_or_init(dir.path());
        let (sid, csrf) = first.try_issue_session().expect("issue");

        let sessions_path = AuthState::sessions_path(dir.path());
        let raw = std::fs::read_to_string(&sessions_path).expect("read sessions file");
        assert!(
            !raw.contains(&sid),
            "plaintext session token must not be written to disk"
        );
        assert!(raw.contains(&hash_session_token(&sid)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&sessions_path)
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Simulate restart with fresh AuthState::load_or_init on same data_dir.
        let restarted = AuthState::load_or_init(dir.path());
        assert!(restarted.has_session(&sid));
        assert_eq!(
            restarted.csrf_for_session(&sid).as_deref(),
            Some(csrf.as_str())
        );

        // Simulate restart via generate + bind_data_dir (used by server::start/build_app).
        let rebound = AuthState::generate(4173);
        rebound.bind_data_dir(dir.path()).expect("bind");
        assert!(rebound.has_session(&sid));
        assert_eq!(
            rebound.csrf_for_session(&sid).as_deref(),
            Some(csrf.as_str())
        );

        // Logout revokes from memory and persisted storage across future restarts.
        rebound.try_revoke_session(&sid).expect("revoke");
        assert!(!rebound.has_session(&sid));

        let after_logout = AuthState::load_or_init(dir.path());
        assert!(!after_logout.has_session(&sid));
        assert_eq!(after_logout.csrf_for_session(&sid), None);
    }

    #[test]
    fn expired_and_corrupt_persisted_sessions_are_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = AuthState::load_or_init(dir.path());
        let (expired_sid, _) = first.try_issue_session_with_ttl(0).expect("issue expired");
        assert!(!first.has_session(&expired_sid));

        let restarted = AuthState::load_or_init(dir.path());
        assert!(!restarted.has_session(&expired_sid));

        // Corrupt JSON does not crash load_or_init.
        std::fs::write(AuthState::sessions_path(dir.path()), "{not-json").expect("write corrupt");
        let recovered = AuthState::load_or_init(dir.path());
        assert!(recovered.has_session(recovered.session_id()));
    }
}
