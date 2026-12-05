//! Localized gateway-generated user-visible notices (`[soul] language = "en" | "id"`).

/// Supported soul notice languages.
pub const SUPPORTED_SOUL_LANGUAGES: &[&str] = &["en", "id"];

/// Default soul notice language.
pub const DEFAULT_SOUL_LANGUAGE: &str = "en";

/// Categories of user-visible notices synthesized by the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayNoticeKind {
    GuestDisabled,
    GuestNotPermitted,
    ModelFailure,
    DeliveryFailure,
    BudgetExhausted,
}

/// Normalizes a configured language tag (`"en"` or `"id"`), returning `None` if unsupported.
#[must_use]
pub fn normalize_soul_language(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "en" => Some("en"),
        "id" => Some("id"),
        _ => None,
    }
}

/// Renders a concise user-visible gateway notice in the configured language (`"id"` or `"en"`,
/// falling back cleanly to `"en"` for any unknown value).
#[must_use]
pub fn render_notice(language: &str, kind: GatewayNoticeKind) -> &'static str {
    let lang = normalize_soul_language(language).unwrap_or(DEFAULT_SOUL_LANGUAGE);
    match (lang, kind) {
        ("id", GatewayNoticeKind::GuestDisabled) => {
            "Akses tamu sedang dinonaktifkan. Kirim /whoami atau /link untuk meminta akses ke pemilik."
        }
        ("id", GatewayNoticeKind::GuestNotPermitted) => {
            "Akun ini belum diizinkan mengobrol dengan agen. Kirim /whoami atau /link untuk meminta akses ke pemilik."
        }
        ("id", GatewayNoticeKind::ModelFailure) => {
            "Maaf, terjadi gangguan sementara sehingga saya belum bisa membalas sekarang. Silakan coba lagi sebentar lagi."
        }
        ("id", GatewayNoticeKind::DeliveryFailure) => {
            "Maaf, balasan saya gagal terkirim saat ini. Silakan coba lagi."
        }
        ("id", GatewayNoticeKind::BudgetExhausted) => {
            "Batas anggaran token harian sudah tercapai untuk hari ini. Silakan coba lagi besok atau minta pemilik menyesuaikan batasnya."
        }
        (_, GatewayNoticeKind::GuestDisabled) => {
            "Guest access is currently disabled. Send /whoami or /link to request access from the owner."
        }
        (_, GatewayNoticeKind::GuestNotPermitted) => {
            "This account is not permitted to chat with the agent yet. Send /whoami or /link to request access from the owner."
        }
        (_, GatewayNoticeKind::ModelFailure) => {
            "Sorry, I ran into a temporary error and couldn't reply right now. Please try again shortly."
        }
        (_, GatewayNoticeKind::DeliveryFailure) => {
            "Sorry, I wasn't able to deliver my reply right now. Please try again."
        }
        (_, GatewayNoticeKind::BudgetExhausted) => {
            "Daily token budget has been reached for today. Please try again tomorrow or ask the owner to adjust the limit."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_english_indonesian_and_falls_back_to_english() {
        assert!(render_notice("en", GatewayNoticeKind::ModelFailure).contains("temporary error"));
        assert!(render_notice("id", GatewayNoticeKind::ModelFailure).contains("gangguan sementara"));
        assert!(render_notice("ID", GatewayNoticeKind::GuestNotPermitted).contains("belum diizinkan"));
        assert!(render_notice("id", GatewayNoticeKind::BudgetExhausted).contains("anggaran token"));
        assert_eq!(
            render_notice("fr", GatewayNoticeKind::DeliveryFailure),
            render_notice("en", GatewayNoticeKind::DeliveryFailure)
        );
    }
}
