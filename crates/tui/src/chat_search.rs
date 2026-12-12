//! Chat search, pin ordering and Markdown export.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::config::{LocalChatEntry, LocalChatStore};
use crate::message_actions::message_text;
use crate::state::ChatTimelineItem;

/// Whether `needle` (case-insensitive) occurs in the chat's title or in any message text.
#[must_use]
pub fn chat_matches(
    chat: &LocalChatEntry,
    timeline: Option<&[ChatTimelineItem]>,
    needle: &str,
) -> bool {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() || chat.title.to_lowercase().contains(&needle) {
        return true;
    }
    match timeline {
        Some(items) if !items.is_empty() => items
            .iter()
            .filter_map(message_text)
            .any(|t| t.to_lowercase().contains(&needle)),
        _ => chat
            .messages
            .iter()
            .any(|m| m.text_preview.to_lowercase().contains(&needle)),
    }
}

/// The chats of the sidebar in display order: filtered by `filter` (title and message text),
/// pinned chats first, otherwise in their stored order.
#[must_use]
pub fn visible_chats<'a>(
    chats: &'a LocalChatStore,
    timelines: &HashMap<String, Vec<ChatTimelineItem>>,
    filter: Option<&str>,
) -> Vec<&'a LocalChatEntry> {
    visible_chats_ordered(chats, timelines, filter, &BTreeMap::new())
}

/// Sidebar order with fired-promise chats first (`fired_latest_due` maps
/// chat id -> latest fired due ms; most recent first), then the usual
/// pinned-first stable order for the rest.
#[must_use]
pub fn visible_chats_ordered<'a>(
    chats: &'a LocalChatStore,
    timelines: &HashMap<String, Vec<ChatTimelineItem>>,
    filter: Option<&str>,
    fired_latest_due: &BTreeMap<String, u64>,
) -> Vec<&'a LocalChatEntry> {
    let mut out: Vec<&LocalChatEntry> = chats
        .chats
        .iter()
        .filter(|c| {
            filter.is_none_or(|f| chat_matches(c, timelines.get(&c.id).map(Vec::as_slice), f))
        })
        .collect();
    if !fired_latest_due.is_empty() {
        let (fired, rest): (Vec<&LocalChatEntry>, Vec<&LocalChatEntry>) = out
            .into_iter()
            .partition(|c| fired_latest_due.contains_key(&c.id));
        let mut fired = fired;
        fired.sort_by(|a, b| {
            let da = fired_latest_due.get(&a.id).copied().unwrap_or(0);
            let db = fired_latest_due.get(&b.id).copied().unwrap_or(0);
            db.cmp(&da)
        });
        let mut rest = rest;
        rest.sort_by_key(|c| !c.pinned);
        fired.extend(rest);
        return fired;
    }
    out.sort_by_key(|c| !c.pinned); // stable: pinned first, order kept inside each group
    out
}

/// Relative due label for a future promise: `terlambat` when past,
/// `HH:MM` today, `besok` tomorrow, else `N hari lagi`. `offset_minutes`
/// is the local UTC offset (render edge), keeping this pure/testable.
#[must_use]
pub fn due_label(due_ms: u64, now_ms: u64, offset_minutes: i32) -> String {
    if due_ms < now_ms {
        return "terlambat".to_owned();
    }
    const DAY_MS: i64 = 86_400_000;
    let off = i64::from(offset_minutes) * 60_000;
    let local_due = due_ms as i64 + off;
    let local_now = now_ms as i64 + off;
    let day_due = local_due.div_euclid(DAY_MS);
    let day_now = local_now.div_euclid(DAY_MS);
    match day_due - day_now {
        0 => {
            let tod = local_due.rem_euclid(DAY_MS);
            format!("{:02}:{:02}", tod / 3_600_000, tod / 60_000 % 60)
        }
        1 => "besok".to_owned(),
        n => format!("{n} hari lagi"),
    }
}

/// Masks things that look like credentials before text leaves the TUI in an export.
#[must_use]
pub fn mask_secrets(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .map(|tok| {
            let word = tok.trim_end();
            let tail = &tok[word.len()..];
            let looks_secret = (word.starts_with("sk-") && word.len() >= 12)
                || (word.len() >= 32
                    && word
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                    && word.chars().any(|c| c.is_ascii_digit())
                    && word.chars().any(|c| c.is_ascii_alphabetic()));
            if looks_secret {
                format!("[redacted]{tail}")
            } else {
                tok.to_owned()
            }
        })
        .collect()
}

/// The chat as Markdown: a heading, then each message in order (text only; attachments appear
/// as the filenames already in the message text).
#[must_use]
pub fn export_markdown(title: &str, soul_name: &str, items: &[ChatTimelineItem]) -> String {
    let mut out = format!("# {}\n", title.trim());
    for item in items {
        match item {
            ChatTimelineItem::UserMessage { text, .. } => {
                out.push_str("\n**You**\n\n");
                out.push_str(&mask_secrets(text));
                out.push('\n');
            }
            ChatTimelineItem::AssistantMessage { text, .. } => {
                out.push_str(&format!("\n**{soul_name}**\n\n"));
                out.push_str(&mask_secrets(text));
                out.push('\n');
            }
            _ => {}
        }
    }
    out
}

/// Civil date (UTC) of a unix timestamp.
#[must_use]
pub fn ymd_of(unix_secs: u64) -> (u64, u64, u64) {
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as u64, m as u64, d as u64)
}

/// `<title-slug>-<YYYYMMDD>.md`.
#[must_use]
pub fn default_export_name(title: &str, unix_secs: u64) -> String {
    let slug: String = title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = if slug.is_empty() {
        "chat".to_owned()
    } else {
        slug
    };
    let (y, m, d) = ymd_of(unix_secs);
    format!(
        "{}-{y:04}{m:02}{d:02}.md",
        slug.chars().take(48).collect::<String>()
    )
}

/// Resolves the export target: the given path (a directory gets the default file name) or
/// `<data_dir>/exports/<default name>`.
#[must_use]
pub fn export_target(data_dir: &Path, arg: Option<&str>, title: &str, unix_secs: u64) -> PathBuf {
    let name = default_export_name(title, unix_secs);
    match arg.map(str::trim).filter(|a| !a.is_empty()) {
        Some(a) => {
            let p = PathBuf::from(a);
            if p.is_dir() || a.ends_with('/') {
                p.join(name)
            } else {
                p
            }
        }
        None => data_dir.join("exports").join(name),
    }
}

/// Writes `markdown` to `path` (creating parents), mode 0600.
///
/// # Errors
/// I/O failures as text.
pub fn write_export(path: &Path, markdown: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create '{}': {e}", dir.display()))?;
    }
    std::fs::write(path, markdown)
        .map_err(|e| format!("cannot write '{}': {e}", path.display()))?;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StoredChatMessagePreview;

    fn msg(text: &str) -> StoredChatMessagePreview {
        StoredChatMessagePreview {
            role: "user".into(),
            sender: "me".into(),
            text_preview: text.into(),
            timestamp_ms: 0,
            duration_ms: None,
        }
    }

    #[test]
    fn search_finds_title_and_message_text_and_pin_sorts_first() {
        let mut store = LocalChatStore::default();
        store.chats[0].title = "Greetings".into();
        store.chats[0].messages.push(msg("nothing special"));
        store.create_chat(Some("Recipes"));
        store.chats[1]
            .messages
            .push(msg("how to bake a zanzibarcake"));
        store.create_chat(Some("Newest"));
        let tl = HashMap::new();

        let hits = visible_chats(&store, &tl, Some("zanzibar"));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Recipes");
        assert_eq!(
            visible_chats(&store, &tl, Some("greet")).len(),
            1,
            "title match"
        );
        assert_eq!(visible_chats(&store, &tl, None).len(), 3);

        store.chats[0].pinned = true; // the oldest chat
        let order: Vec<_> = visible_chats(&store, &tl, None)
            .iter()
            .map(|c| c.title.clone())
            .collect();
        assert_eq!(order, ["Greetings", "Recipes", "Newest"]);
        store.chats[2].pinned = true;
        let order: Vec<_> = visible_chats(&store, &tl, None)
            .iter()
            .map(|c| c.title.clone())
            .collect();
        assert_eq!(
            order,
            ["Greetings", "Newest", "Recipes"],
            "pinned keep their relative order"
        );
    }

    #[test]
    fn pinned_flag_persists_and_old_files_load() {
        let dir = {
            let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/tui-unit-tests");
            std::fs::create_dir_all(&base).unwrap();
            base.join(format!("pin-{}", std::process::id()))
        };
        let path = dir.join("tui_chats.json");
        let mut store = LocalChatStore::default();
        store.chats[0].pinned = true;
        store.save_to_path(&path).unwrap();
        assert!(LocalChatStore::load_from_path(&path).unwrap().chats[0].pinned);
        let old = r#"{"chats":[{"id":"direct","place_id":"cli:terminal","title":"New Chat","title_locked":false,"turns_since_retitle":0}],"active_chat_id":"direct"}"#;
        std::fs::write(&path, old).unwrap();
        assert!(!LocalChatStore::load_from_path(&path).unwrap().chats[0].pinned);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_markdown_keeps_order_and_masks_keys() {
        let items = vec![
            ChatTimelineItem::UserMessage {
                sender: "me".into(),
                text: "my key is sk-abcdefghijklmnop ok [file] a.png".into(),
                timestamp_ms: 0,
                is_group: false,
            },
            ChatTimelineItem::SystemNotice {
                text: "ignore me".into(),
                is_error: false,
            },
            ChatTimelineItem::AssistantMessage {
                text: "hello there".into(),
                duration_ms: None,
                timestamp_ms: 0,
            },
        ];
        let md = export_markdown("My Chat", "Mono", &items);
        let user = md.find("**You**").unwrap();
        let bot = md.find("**Mono**").unwrap();
        assert!(user < bot && md.starts_with("# My Chat"));
        assert!(
            !md.contains("sk-abcdefghijklmnop")
                && md.contains("[redacted]")
                && md.contains("a.png")
        );
        assert!(!md.contains("ignore me"));
    }

    #[test]
    fn export_names_and_dates() {
        assert_eq!(ymd_of(0), (1970, 1, 1));
        assert_eq!(ymd_of(1_700_000_000), (2023, 11, 14));
        assert_eq!(
            default_export_name("Tolong Jelaskan Valve!", 1_700_000_000),
            "tolong-jelaskan-valve-20231114.md"
        );
        assert_eq!(default_export_name("???", 0), "chat-19700101.md");
        let t = export_target(Path::new("/d"), None, "A b", 0);
        assert_eq!(t, Path::new("/d/exports/a-b-19700101.md"));
        assert_eq!(
            export_target(Path::new("/d"), Some("/x/out.md"), "A", 0),
            Path::new("/x/out.md")
        );
    }
    #[test]
    fn due_label_boundaries() {
        const DAY_START: u64 = 1_728_000_000_000; // day-aligned epoch ms
        let now = DAY_START + 10 * 3_600_000;
        assert_eq!(due_label(now - 1, now, 0), "terlambat");
        assert_eq!(due_label(DAY_START + 15 * 3_600_000, now, 0), "15:00");
        assert_eq!(
            due_label(DAY_START + 86_400_000 + 3_600_000, now, 0),
            "besok"
        );
        assert_eq!(
            due_label(DAY_START + 3 * 86_400_000 + 3_600_000, now, 0),
            "3 hari lagi"
        );
        // UTC+1 shifts the same instant to 16:00 local, still today.
        assert_eq!(due_label(DAY_START + 15 * 3_600_000, now, 60), "16:00");
    }

    #[test]
    fn fired_group_sorts_first_most_recent_due_first() {
        let mut store = LocalChatStore::default();
        store.chats[0].title = "Alpha".into();
        store.create_chat(Some("Beta"));
        store.create_chat(Some("Gamma"));
        let tl = HashMap::new();
        let mut fired: BTreeMap<String, u64> = BTreeMap::new();
        fired.insert(store.chats[2].id.clone(), 5_000);
        fired.insert(store.chats[0].id.clone(), 9_000);
        let order: Vec<_> = visible_chats_ordered(&store, &tl, None, &fired)
            .iter()
            .map(|c| c.title.clone())
            .collect();
        assert_eq!(
            order,
            ["Alpha", "Gamma", "Beta"],
            "fired first (latest due first), rest in stored order"
        );
    }
}
