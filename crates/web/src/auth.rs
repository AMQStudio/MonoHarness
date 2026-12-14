//! Localhost security model: one-time boot token exchange, local owner
//! credentials (register/login/logout), session cookies, loopback `Host`
//! enforcement, CSRF + `Origin` checks on mutations.
//!
//! Owner credentials live in `<data_dir>/web_auth.json` (mode `0600`,
//! atomic temp+rename) as a salted PBKDF2-HMAC-SHA256 hash — plaintext
//! passwords are never stored or logged. Failed logins are rate limited
//! in memory (10 per minute per process).

use std::collections::{BTreeMap, VecDeque};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use sha2::Digest as _;
use sha2::Sha256;

/// Cookie carrying the per-boot session id.
pub const SESSION_COOKIE: &str = "mono_session";
/// Header mutating `/api/*` requests must present with the CSRF token.
pub const CSRF_HEADER: &str = "x-mono-csrf";

/// Per-boot secrets generated at server startup (never persisted).
/// Holds every live session (`session_id -> csrf_token`): the boot session
/// (CLI-opened browser) plus any session issued by register/login.
#[derive(Debug)]
pub struct AuthState {
    boot_token: String,
    session_id: String,
    csrf_token: String,
    sessions: Mutex<BTreeMap<String, String>>,
    port: Arc<AtomicU16>,
}

impl AuthState {
    /// Generates fresh 256-bit boot token, session id, and CSRF token.
    pub fn generate(port: u16) -> Self {
        let session_id = random_hex_32();
        let csrf_token = random_hex_32();
        let mut sessions = BTreeMap::new();
        sessions.insert(session_id.clone(), csrf_token.clone());
        Self {
            boot_token: random_hex_32(),
            session_id,
            csrf_token,
            sessions: Mutex::new(sessions),
            port: Arc::new(AtomicU16::new(port)),
        }
    }

    /// Issues a fresh authenticated session and returns `(session_id, csrf_token)`.
    pub fn issue_session(&self) -> (String, String) {
        let session_id = random_hex_32();
        let csrf_token = random_hex_32();
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id.clone(), csrf_token.clone());
        (session_id, csrf_token)
    }

    /// Revokes one session (logout); unknown ids are a no-op.
    pub fn revoke_session(&self, session_id: &str) {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|k, _| !ct_eq(k, session_id));
    }

    /// The CSRF token bound to `session_id`, when that session is live.
    #[must_use]
    pub fn csrf_for_session(&self, session_id: &str) -> Option<String> {
        let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions
            .iter()
            .find(|(k, _)| ct_eq(k, session_id))
            .map(|(_, v)| v.clone())
    }

    /// True when `session_id` names a live session.
    #[must_use]
    pub fn has_session(&self, session_id: &str) -> bool {
        self.csrf_for_session(session_id).is_some()
    }

    /// `Set-Cookie` value issuing `session_id`.
    #[must_use]
    pub fn cookie_value_for(session_id: &str) -> String {
        format!("{SESSION_COOKIE}={session_id}; HttpOnly; SameSite=Strict; Path=/")
    }

    /// `Set-Cookie` value clearing the session cookie (logout).
    #[must_use]
    pub fn clear_cookie_value() -> String {
        format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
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
        format!(
            "{SESSION_COOKIE}={}; HttpOnly; SameSite=Strict; Path=/",
            self.session_id
        )
    }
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
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(h, _)| h),
    };
    matches!(name, "127.0.0.1" | "localhost" | "::1")
}

/// Extracts the `mono_session` cookie value, if present.
#[must_use]
pub fn session_cookie(cookie_header: Option<&str>) -> Option<&str> {
    let header = cookie_header?;
    for part in header.split(';') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("mono_session=") {
            return Some(v.trim());
        }
    }
    None
}

/// Origin check: loopback scheme+host, and (once bound) our exact port.
#[must_use]
pub fn is_allowed_origin(origin: &str, bound_port: u16) -> bool {
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if !is_loopback_host(authority) {
        return false;
    }
    if bound_port == 0 {
        return true;
    }
    let Some((_, port)) = authority.rsplit_once(':') else {
        return false;
    };
    port.parse::<u16>().ok() == Some(bound_port)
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

    /// Verifies a login attempt in constant time (including for unknown
    /// usernames, which still pay a PBKDF2 round). Records failures for
    /// rate limiting and clears them on success.
    pub fn verify(&self, username: &str, password: &str) -> Result<(), AuthError> {
        if self.rate_limited() {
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
            self.record_failure();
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
            self.record_failure();
            Err(AuthError::BadCredentials)
        }
    }

    fn record_failure(&self) {
        self.failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(Instant::now());
    }
}

/// Atomic credential write: temp file in the same directory (mode `0600`
/// on Unix), fsync, then rename over `web_auth.json`.
fn save_credentials_atomic(path: &Path, creds: &OwnerCredentials) -> Result<(), AuthError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| AuthError::Io(e.to_string()))?;
    let tmp = parent.join(format!(
        ".web_auth.tmp-{}-{}",
        std::process::id(),
        &random_hex_32()[..8]
    ));
    let text = serde_json::to_string_pretty(creds).map_err(|e| AuthError::Io(e.to_string()))?;
    let write_outcome = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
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
    fn origin_check_pins_bound_port() {
        assert!(is_allowed_origin("http://127.0.0.1:3847", 3847));
        assert!(is_allowed_origin("http://localhost:3847/app", 3847));
        assert!(!is_allowed_origin("http://127.0.0.1:9999", 3847));
        assert!(!is_allowed_origin("http://evil.example:3847", 3847));
        assert!(is_allowed_origin("http://127.0.0.1:3847", 0));
    }

    #[test]
    fn tokens_are_64_hex_chars_and_session_cookie_parses() {
        let a = AuthState::generate(0);
        assert_eq!(a.boot_token().len(), 64);
        assert_ne!(a.boot_token(), a.session_id());
        assert_ne!(a.csrf_token(), a.boot_token());
        assert_eq!(
            session_cookie(Some("other=1; mono_session=abc; x=y")),
            Some("abc")
        );
        assert_eq!(session_cookie(None), None);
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

    #[test]
    fn sessions_issue_lookup_and_revoke() {
        let state = AuthState::generate(0);
        assert!(state.has_session(state.session_id()));
        assert_eq!(
            state.csrf_for_session(state.session_id()).as_deref(),
            Some(state.csrf_token())
        );
        let (sid, csrf) = state.issue_session();
        assert_ne!(sid, state.session_id());
        assert_eq!(state.csrf_for_session(&sid).as_deref(), Some(csrf.as_str()));
        assert!(!state.has_session("nope"));
        state.revoke_session(&sid);
        assert!(!state.has_session(&sid));
        assert!(AuthState::clear_cookie_value().contains("Max-Age=0"));
    }
}
