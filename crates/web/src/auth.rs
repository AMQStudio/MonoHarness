//! Localhost security model: one-time boot token exchange, session cookie,
//! loopback `Host` enforcement, CSRF + `Origin` checks on mutations.

use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

/// Cookie carrying the per-boot session id.
pub const SESSION_COOKIE: &str = "mono_session";
/// Header mutating `/api/*` requests must present with the CSRF token.
pub const CSRF_HEADER: &str = "x-mono-csrf";

/// Per-boot secrets generated at server startup (never persisted).
#[derive(Debug)]
pub struct AuthState {
    boot_token: String,
    session_id: String,
    csrf_token: String,
    port: Arc<AtomicU16>,
}

impl AuthState {
    /// Generates fresh 256-bit boot token, session id, and CSRF token.
    pub fn generate(port: u16) -> Self {
        Self {
            boot_token: random_hex_32(),
            session_id: random_hex_32(),
            csrf_token: random_hex_32(),
            port: Arc::new(AtomicU16::new(port)),
        }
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
}
