//! Localized gateway-generated user-visible notices (`[soul] language = "en" | "id"`).

/// Supported soul notice languages.
pub const SUPPORTED_SOUL_LANGUAGES: &[&str] = &["en", "id"];

/// Default soul notice language.
pub const DEFAULT_SOUL_LANGUAGE: &str = "en";

/// Categories of user-visible notices synthesized by the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayNoticeKind {
    ModelFailure,
    /// The AI provider is away; the assistant asks it again by itself.
    AnswersLater,
    DeliveryFailure,
    BudgetExhausted,
    /// The turn ended because nothing it tried worked.
    GaveUp,
}

/// Renders the [`GatewayNoticeKind::GaveUp`] notice with the last error, when there is one.
#[must_use]
pub fn render_gave_up(language: &str, last_error: Option<&str>) -> String {
    let notice = render_notice(language, GatewayNoticeKind::GaveUp);
    let label = match normalize_soul_language(language) {
        Some("id") => "Kesalahan terakhir",
        _ => "Last error",
    };
    match last_error {
        Some(error) => format!("{notice}\n{label}: {error}"),
        None => notice.to_owned(),
    }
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

/// The first words of the main assistant to somebody who just arrived.
#[must_use]
pub fn render_welcome(language: &str, soul_name: &str) -> String {
    match normalize_soul_language(language) {
        Some("id") => format!(
            "Halo, aku {soul_name} 👋 Aku yang bantu kamu di sini. Cerita saja seperti ke teman, nanti aku yang catat, hitung, ingatkan, dan siapkan.\n\nKenalan dulu, ya: sehari-hari kamu sibuk apa?"
        ),
        _ => format!(
            "Hi, I’m {soul_name} 👋 I’m the one who helps you here. Just talk to me like to a friend, and I’ll do the writing down, the sums, the reminders and the setting up.\n\nFirst, a little about you: what keeps you busy these days?"
        ),
    }
}

/// What the owner reads when a connected app stopped working by itself.
#[must_use]
pub fn render_lost_app(language: &str, app: &str, must_be_set_up: bool) -> String {
    match (normalize_soul_language(language), must_be_set_up) {
        (Some("id"), true) => format!(
            "**{app} terputus.** Pesan baru di sana belum masuk ke sini, jadi belum ada yang aku balas.\n\nBilang saja “sambungkan lagi”, nanti aku bukakan kartunya."
        ),
        (Some("id"), false) => format!(
            "**{app} berhenti bekerja** dan tidak mau menyala lagi. Pesan baru di sana belum masuk ke sini, jadi belum ada yang aku balas.\n\nBilang saja “nyalakan lagi”, nanti aku coba dan aku kabari hasilnya."
        ),
        (_, true) => format!(
            "**{app} got disconnected.** New messages there do not reach me, so nobody is answered.\n\nJust say “connect it again” and I’ll open the card for it."
        ),
        (_, false) => format!(
            "**{app} stopped working** and does not start again. New messages there do not reach me, so nobody is answered.\n\nJust say “start it again”; I’ll try and tell you how it went."
        ),
    }
}

/// What the owner reads when the model stayed silent while answering someone else's chat.
/// `chat_name` is the human name from the chat list, or `None` to leave the chat out.
#[must_use]
pub fn render_provider_silent(language: &str, chat_name: Option<&str>) -> String {
    let chat_name = chat_name.map(str::trim).filter(|name| !name.is_empty());
    match (normalize_soul_language(language), chat_name) {
        (Some("id"), Some(name)) => format!(
            "**Penyedia AI tidak menjawab** saat memproses obrolan dengan “{name}”, jadi permintaan itu dihentikan setelah batas diam agar pesan berikutnya tidak ikut tertahan. Pesan tersebut akan dicoba lagi otomatis bila masih menunggu."
        ),
        (Some("id"), None) => "**Penyedia AI tidak menjawab**, jadi permintaan yang menunggu dihentikan setelah batas diam agar pesan berikutnya tidak ikut tertahan. Pesan tersebut akan dicoba lagi otomatis bila masih menunggu.".to_owned(),
        (_, Some(name)) => format!(
            "**The AI provider stayed silent** while answering “{name}”, so that wait was stopped after the idle limit to keep later messages moving. If it still needs a reply, it will be retried automatically."
        ),
        (_, None) => "**The AI provider stayed silent**, so a waiting request was stopped after the idle limit to keep later messages moving. If it still needs a reply, it will be retried automatically.".to_owned(),
    }
}

/// What the owner reads when the model has not said for ten minutes what is meant for the assistant
/// in groups, such as `group`.
#[must_use]
pub fn render_unread_groups(language: &str, group: &str) -> String {
    match normalize_soul_language(language) {
        Some("id") => format!(
            "**Aku sedang tidak bisa mengikuti obrolan grup**, misalnya di “{group}”, karena model AI-nya tidak menjawab. Pertanyaan di sana yang tidak memanggilku bisa terlewat. Yang memanggilku tetap sampai ke aku."
        ),
        _ => format!(
            "**I can’t follow group chats right now**, for example “{group}”, because the AI model does not answer. Questions there that don’t call me may be missed. What calls me still reaches me."
        ),
    }
}

/// What the owner reads when waiting group messages became older than the freshness window
/// while Mono was turned off.
#[must_use]
pub fn render_offline_missed_groups(language: &str, group: &str) -> String {
    match normalize_soul_language(language) {
        Some("id") => format!(
            "**Mono berhenti sebelum sempat membaca pesan ini** di “{group}”. Karena sudah lebih dari 10 menit, pesan itu tidak dibalas lagi."
        ),
        _ => format!(
            "**Mono stopped before it could read this message** in “{group}”. Because it is now over 10 minutes old, it was not answered."
        ),
    }
}

/// Next UTC midnight strictly after `now_ms`, in epoch milliseconds.
#[must_use]
pub const fn next_utc_midnight_ms(now_ms: u64) -> u64 {
    const DAY_MS: u64 = 86_400_000;
    (now_ms / DAY_MS + 1).saturating_mul(DAY_MS)
}

/// Returns `(iso_utc, local_display)` for the next daily budget reset (next UTC midnight).
#[must_use]
pub fn format_budget_reset(now_ms: u64, timezone: &str) -> (String, String) {
    let reset_ms = next_utc_midnight_ms(now_ms);
    let ts = jiff::Timestamp::from_millisecond(i64::try_from(reset_ms).unwrap_or(i64::MAX))
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let iso_utc = ts.to_string();
    let tz_name = timezone.trim();
    let local = if !tz_name.is_empty()
        && let Ok(zone) = jiff::tz::TimeZone::get(tz_name)
    {
        let zoned = ts.to_zoned(zone);
        format!("{} {tz_name}", zoned.strftime("%Y-%m-%d %H:%M"))
    } else {
        format!("{} UTC", ts.strftime("%Y-%m-%d %H:%M"))
    };
    (iso_utc, local)
}

/// Owner-only warning emitted once when daily token usage crosses 80% of the configured limit.
#[must_use]
pub fn render_budget_warning(language: &str, used: u64, limit: u64, reset_local: &str) -> String {
    match normalize_soul_language(language) {
        Some("id") => format!(
            "**Pemakaian token harian sudah {used}/{limit} (≥80%).** Batas akan dimulai lagi pukul {reset_local}. Kamu bisa menaikkannya kapan saja lewat chat atau di Pengaturan → Lanjutan → Batas Token Harian."
        ),
        _ => format!(
            "**Daily token usage is at {used}/{limit} (≥80%).** It resets at {reset_local}. You can raise it anytime in chat or in Settings → Advanced → Daily Token Budget."
        ),
    }
}

/// Owner-only notice emitted once when daily token usage reaches the configured limit.
#[must_use]
pub fn render_budget_exhausted_owner(
    language: &str,
    used: u64,
    limit: u64,
    reset_local: &str,
) -> String {
    match normalize_soul_language(language) {
        Some("id") => format!(
            "**Batas token harian sudah tercapai ({used}/{limit}).** Pesan dari orang lain ditahan dulu dan akan dijawab otomatis setelah batas dimulai lagi pukul {reset_local}, atau segera setelah kamu menaikkannya lewat chat atau di Pengaturan → Lanjutan → Batas Token Harian."
        ),
        _ => format!(
            "**Daily token limit reached ({used}/{limit}).** Guest messages are queued and will be answered automatically when the limit resets at {reset_local}, or as soon as you raise it in chat or in Settings → Advanced → Daily Token Budget."
        ),
    }
}

/// Owner-only warning emitted once when one assistant reaches 80% of its own daily token limit.
#[must_use]
pub fn render_assistant_budget_warning(
    language: &str,
    assistant: &str,
    used: u64,
    limit: u64,
    reset_local: &str,
) -> String {
    match normalize_soul_language(language) {
        Some("id") => format!(
            "**Pemakaian token harian {assistant} sudah {used}/{limit} (≥80%).** Batas akan dimulai lagi pukul {reset_local}."
        ),
        _ => format!(
            "**Daily token usage for {assistant} is at {used}/{limit} (≥80%).** It resets at {reset_local}."
        ),
    }
}

/// Owner-only notice emitted once when one assistant reaches its own daily token limit.
#[must_use]
pub fn render_assistant_budget_exhausted_owner(
    language: &str,
    assistant: &str,
    used: u64,
    limit: u64,
    reset_local: &str,
) -> String {
    match normalize_soul_language(language) {
        Some("id") => format!(
            "**Batas token harian {assistant} sudah tercapai ({used}/{limit}).** Pesan untuk asisten ini ditahan dulu sampai pukul {reset_local}, atau segera setelah kamu menaikkannya dengan tombol Naikkan batas di chat ini."
        ),
        _ => format!(
            "**Daily token limit reached for {assistant} ({used}/{limit}).** Messages for this assistant are queued until {reset_local}, or until you raise it with the Raise limit button in this chat."
        ),
    }
}

/// Renders a concise user-visible gateway notice in the configured language (`"id"` or `"en"`,
/// falling back cleanly to `"en"` for any unknown value).
#[must_use]
pub fn render_notice(language: &str, kind: GatewayNoticeKind) -> &'static str {
    let lang = normalize_soul_language(language).unwrap_or(DEFAULT_SOUL_LANGUAGE);
    match (lang, kind) {
        ("id", GatewayNoticeKind::ModelFailure) => {
            "Maaf, terjadi gangguan sementara sehingga saya belum bisa membalas sekarang. Silakan coba lagi sebentar lagi."
        }
        ("id", GatewayNoticeKind::AnswersLater) => {
            "Maaf, sedang ada gangguan sementara. Pesan ini saya coba jawab lagi sebentar lagi."
        }
        ("id", GatewayNoticeKind::DeliveryFailure) => {
            "Maaf, balasan saya gagal terkirim saat ini. Silakan coba lagi."
        }
        ("id", GatewayNoticeKind::BudgetExhausted) => {
            "Batas anggaran token harian sudah tercapai untuk hari ini. Silakan coba lagi besok atau minta pemilik menyesuaikan batasnya."
        }
        ("id", GatewayNoticeKind::GaveUp) => {
            "Maaf, saya berhenti karena cara yang saya coba terus gagal."
        }
        (_, GatewayNoticeKind::ModelFailure) => {
            "Sorry, I ran into a temporary error and couldn't reply right now. Please try again shortly."
        }
        (_, GatewayNoticeKind::AnswersLater) => {
            "Sorry, I ran into a temporary error. I'll try to answer this again in a moment."
        }
        (_, GatewayNoticeKind::DeliveryFailure) => {
            "Sorry, I wasn't able to deliver my reply right now. Please try again."
        }
        (_, GatewayNoticeKind::BudgetExhausted) => {
            "Daily token budget has been reached for today. Please try again tomorrow or ask the owner to adjust the limit."
        }
        (_, GatewayNoticeKind::GaveUp) => "Sorry, I stopped because what I tried kept failing.",
    }
}

/// Renders the zero-LLM `/status` reply for an owner in `en` or `id`.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn render_owner_status(
    language: &str,
    soul_name: &str,
    provider_id: &str,
    model_id: &str,
    model_context_window: Option<u64>,
    daily_tokens_used: u64,
    daily_token_limit: Option<u64>,
    timezone: &str,
    connected_bodies: &[String],
) -> String {
    let lang = normalize_soul_language(language).unwrap_or(DEFAULT_SOUL_LANGUAGE);
    let model_line = if provider_id.is_empty() && model_id.is_empty() {
        "n/a".to_owned()
    } else if provider_id.is_empty() {
        model_id.to_owned()
    } else {
        format!("{provider_id}/{model_id}")
    };
    let ctx_suffix = match (lang, model_context_window) {
        ("id", Some(w)) => format!(" (konteks: {w} token)"),
        (_, Some(w)) => format!(" (ctx: {w} tokens)"),
        (_, None) => String::new(),
    };
    let tz = if timezone.trim().is_empty() {
        "UTC"
    } else {
        timezone.trim()
    };
    let budget_limit = daily_token_limit.map_or_else(
        || match lang {
            "id" => "tanpa batas".to_owned(),
            _ => "no limit".to_owned(),
        },
        |l| format!("{l} token{}", if lang == "id" { "" } else { "s" }),
    );
    match lang {
        "id" => {
            let bodies = if connected_bodies.is_empty() {
                "tidak ada".to_owned()
            } else {
                connected_bodies.join(", ")
            };
            format!(
                "Status: {soul_name}\n\
                 Model: {model_line}{ctx_suffix}\n\
                 Anggaran harian: {daily_tokens_used}/{budget_limit}\n\
                 Zona waktu: {tz}\n\
                 Plugin/adapter aktif: {bodies}"
            )
        }
        _ => {
            let bodies = if connected_bodies.is_empty() {
                "none".to_owned()
            } else {
                connected_bodies.join(", ")
            };
            format!(
                "Status: {soul_name}\n\
                 Model: {model_line}{ctx_suffix}\n\
                 Daily budget: {daily_tokens_used}/{budget_limit}\n\
                 Timezone: {tz}\n\
                 Connected bodies: {bodies}"
            )
        }
    }
}

/// Renders the zero-LLM `/status` reply for a non-owner (`guest`/`member`) in `en` or `id`,
/// strictly omitting owner-only topology, model, and budget details.
#[must_use]
pub fn render_non_owner_status(language: &str, soul_name: &str, role: &str) -> String {
    let lang = normalize_soul_language(language).unwrap_or(DEFAULT_SOUL_LANGUAGE);
    match lang {
        "id" => format!("Status: {soul_name} (aktif)\nPeran: {role}\nBahasa: {lang}"),
        _ => format!("Status: {soul_name} (online)\nRole: {role}\nLanguage: {lang}"),
    }
}

/// Renders the zero-LLM owner-only `/context` reply in `en` or `id`.
#[must_use]
pub fn render_owner_context(
    language: &str,
    stats: Option<&crate::provider::LastWakeContextStats>,
) -> String {
    let lang = normalize_soul_language(language).unwrap_or(DEFAULT_SOUL_LANGUAGE);
    let Some(s) = stats else {
        return match lang {
            "id" => "Belum ada wake penalaran yang berjalan pada sesi ini.".to_owned(),
            _ => "No reasoning wake has run yet in this session.".to_owned(),
        };
    };
    let place = s
        .place
        .as_ref()
        .map_or("none", monoharness_protocol::PlaceId::as_str);
    let digest_short = &s.static_prefix_digest_hex[..s.static_prefix_digest_hex.len().min(16)];
    let budget_id = if s.bytes_budget == usize::MAX {
        "tanpa batas".to_owned()
    } else {
        s.bytes_budget.to_string()
    };
    let budget_en = if s.bytes_budget == usize::MAX {
        "unlimited".to_owned()
    } else {
        s.bytes_budget.to_string()
    };
    match lang {
        "id" => format!(
            "Konteks wake terakhir ({}/{}):\n\
             Tempat: {place}\n\
             Anggaran konteks: {}/{} byte\n\
             Memori dipanggil: {} | Dibuang: {}\n\
             Digest prefix statis: {digest_short}",
            s.provider_id, s.model_id, s.bytes_used, budget_id, s.recalled_count, s.dropped_count,
        ),
        _ => format!(
            "Last wake context ({}/{}):\n\
             Place: {place}\n\
             Context budget: {}/{} bytes\n\
             Recalled: {} | Dropped: {}\n\
             Static prefix digest: {digest_short}",
            s.provider_id, s.model_id, s.bytes_used, budget_en, s.recalled_count, s.dropped_count,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_english_indonesian_and_falls_back_to_english() {
        assert!(render_notice("en", GatewayNoticeKind::ModelFailure).contains("temporary error"));
        assert!(
            render_notice("id", GatewayNoticeKind::ModelFailure).contains("gangguan sementara")
        );
        assert!(render_notice("id", GatewayNoticeKind::BudgetExhausted).contains("anggaran token"));
        assert_eq!(
            render_notice("fr", GatewayNoticeKind::DeliveryFailure),
            render_notice("en", GatewayNoticeKind::DeliveryFailure)
        );
        let (iso, local) = format_budget_reset(1_000, "Asia/Jakarta");
        assert!(iso.contains("T00:00:00Z"), "{iso}");
        assert!(local.contains("Asia/Jakarta"), "{local}");
        assert!(render_budget_warning("id", 800, 1_000, &local).contains("800/1000"));
        assert!(render_budget_warning("id", 800, 1_000, &local).contains("Batas Token Harian"));
        assert!(!render_budget_warning("id", 800, 1_000, &local).contains("Daily Token Budget"));
        assert!(
            render_budget_exhausted_owner("id", 1_000, 1_000, &local)
                .contains("Batas Token Harian")
        );
        assert!(
            !render_budget_exhausted_owner("id", 1_000, 1_000, &local)
                .contains("Daily Token Budget")
        );
        assert!(render_budget_exhausted_owner("en", 1_000, 1_000, &local).contains(&local));
        for text in [
            render_budget_warning("en", 800, 1_000, &local),
            render_budget_warning("id", 800, 1_000, &local),
            render_budget_exhausted_owner("en", 1_000, 1_000, &local),
            render_budget_exhausted_owner("id", 1_000, 1_000, &local),
            render_assistant_budget_warning("en", "Asisten Klinik", 800, 1_000, &local),
            render_assistant_budget_warning("id", "Asisten Klinik", 800, 1_000, &local),
            render_assistant_budget_exhausted_owner("en", "Asisten Klinik", 1_000, 1_000, &local),
            render_assistant_budget_exhausted_owner("id", "Asisten Klinik", 1_000, 1_000, &local),
        ] {
            assert!(
                !text.contains("daily_token_budget"),
                "owner notice leaked raw key: {text}"
            );
        }
        assert!(
            render_assistant_budget_warning("id", "Asisten Klinik", 800, 1_000, &local)
                .contains("Asisten Klinik")
        );
        // Guest fallback notice used during budget exhaustion must never leak token/budget/owner.
        for lang in ["en", "id"] {
            let guest = render_notice(lang, GatewayNoticeKind::AnswersLater).to_ascii_lowercase();
            for leak in ["token", "budget", "anggaran", "owner", "pemilik", "limit"] {
                assert!(
                    !guest.contains(leak),
                    "guest notice leaked '{leak}': {guest}"
                );
            }
        }
        let en_named = render_provider_silent("en", Some("Budi"));
        assert!(en_named.contains("stayed silent") && en_named.contains("Budi"));
        let id_named = render_provider_silent("id", Some("Budi"));
        assert!(id_named.contains("tidak menjawab") && id_named.contains("Budi"));
        let en_plain = render_provider_silent("en", None);
        assert!(en_plain.contains("stayed silent") && !en_plain.contains('“'));
        let id_plain = render_provider_silent("id", None);
        assert!(id_plain.contains("tidak menjawab") && !id_plain.contains('“'));
    }
}
