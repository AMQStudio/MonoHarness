//! Per-place session metadata (`<data_dir>/web_sessions.json`): titles,
//! hidden places, extra sessions, and activity timestamps.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn read_json(path: &std::path::Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_else(|| json!({}))
}

fn write_atomic_json(path: &std::path::Path, value: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec_pretty(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

#[derive(Debug, Default)]
pub struct SessionsMeta {
    path: Option<PathBuf>,
    pub titles: BTreeMap<String, String>,
    pub hidden: Vec<String>,
    /// place -> {soul_id, title, created_at_ms}
    pub extra: BTreeMap<String, Value>,
    /// place -> last activity epoch ms
    pub activity: BTreeMap<String, u64>,
    /// place -> highest read Core event_id (`u64`) for unread / schedule alert detection
    pub last_read_event_id: BTreeMap<String, u64>,
    /// place -> true once the owner manually renamed the chat title
    pub manual_titles: BTreeMap<String, bool>,
    /// place -> true when pinned by the owner
    pub pinned: BTreeMap<String, bool>,
}

impl SessionsMeta {
    #[must_use]
    pub fn open(data_dir: &std::path::Path) -> Self {
        let path = data_dir.join("web_sessions.json");
        let v = read_json(&path);
        let titles = v
            .get("titles")
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, val)| val.as_str().map(|s| (k.clone(), s.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        let hidden = v
            .get("hidden")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let extra = v
            .get("extra")
            .and_then(Value::as_object)
            .map(|o| o.iter().map(|(k, val)| (k.clone(), val.clone())).collect())
            .unwrap_or_default();
        let activity = v
            .get("activity")
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, val)| val.as_u64().map(|ts| (k.clone(), ts)))
                    .collect()
            })
            .unwrap_or_default();
        let last_read_event_id = v
            .get("last_read_event_id")
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, val)| val.as_u64().map(|eid| (k.clone(), eid)))
                    .collect()
            })
            .unwrap_or_default();
        let manual_titles = v
            .get("manual_titles")
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, val)| val.as_bool().map(|b| (k.clone(), b)))
                    .collect()
            })
            .unwrap_or_default();
        let pinned = v
            .get("pinned")
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, val)| val.as_bool().map(|b| (k.clone(), b)))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            path: Some(path),
            titles,
            hidden,
            extra,
            activity,
            last_read_event_id,
            manual_titles,
            pinned,
        }
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let _ = write_atomic_json(
            path,
            &json!({
                "titles": self.titles,
                "hidden": self.hidden,
                "extra": self.extra,
                "activity": self.activity,
                "last_read_event_id": self.last_read_event_id,
                "manual_titles": self.manual_titles,
                "pinned": self.pinned,
            }),
        );
    }

    pub fn rename(&mut self, place: &str, title: &str) {
        self.titles.insert(place.to_owned(), title.to_owned());
        self.manual_titles.insert(place.to_owned(), true);
        if let Some(e) = self.extra.get_mut(place) {
            e["title"] = json!(title);
            e["manual_title"] = json!(true);
        }
        self.save();
    }

    /// Updates a session title generated automatically (never overrides `manual_title`).
    pub fn set_auto_title(&mut self, place: &str, title: &str) -> bool {
        if self.is_manual_title(place) {
            return false;
        }
        let clean = title.trim();
        if clean.is_empty() {
            return false;
        }
        self.titles.insert(place.to_owned(), clean.to_owned());
        if let Some(e) = self.extra.get_mut(place) {
            e["title"] = json!(clean);
        }
        self.save();
        true
    }

    #[must_use]
    pub fn is_manual_title(&self, place: &str) -> bool {
        self.manual_titles.get(place).copied().unwrap_or(false)
            || self
                .extra
                .get(place)
                .and_then(|e| e.get("manual_title"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
    }

    pub fn mark_untrusted(&mut self, place: &str, source: Option<&str>) {
        let entry = self
            .extra
            .entry(place.to_owned())
            .or_insert_with(|| json!({ "place": place }));
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("untrusted".to_owned(), json!(true));
            if let Some(src) = source.map(str::trim).filter(|s| !s.is_empty()) {
                obj.insert("source".to_owned(), json!(src));
            }
        }
        self.save();
    }

    #[must_use]
    pub fn is_untrusted(&self, place: &str) -> bool {
        self.extra
            .get(place)
            .and_then(|e| e.get("untrusted"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    #[must_use]
    pub fn source_for(&self, place: &str) -> Option<&str> {
        self.extra
            .get(place)
            .and_then(|e| e.get("source"))
            .and_then(Value::as_str)
    }

    pub fn mark_forked(&mut self, place: &str, parent: &str) {
        let entry = self
            .extra
            .entry(place.to_owned())
            .or_insert_with(|| json!({ "place": place }));
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("forked_from".to_owned(), json!(parent));
        }
        self.save();
    }

    pub fn touch(&mut self, place: &str, ts_ms: u64) {
        let prev = self.activity.get(place).copied().unwrap_or(0);
        if ts_ms >= prev {
            self.activity.insert(place.to_owned(), ts_ms);
            self.save();
        }
    }

    pub fn mark_read_event(&mut self, place: &str, event_id: u64) {
        let prev = self.last_read_event_id.get(place).copied().unwrap_or(0);
        if event_id > prev {
            self.last_read_event_id.insert(place.to_owned(), event_id);
            self.save();
        }
    }

    #[must_use]
    pub fn read_event_id(&self, place: &str) -> u64 {
        self.last_read_event_id.get(place).copied().unwrap_or(0)
    }

    #[must_use]
    pub fn activity_for(&self, place: &str) -> u64 {
        self.activity
            .get(place)
            .copied()
            .or_else(|| {
                self.extra
                    .get(place)
                    .and_then(|e| e.get("created_at_ms"))
                    .and_then(Value::as_u64)
            })
            .unwrap_or(0)
    }

    pub fn hide(&mut self, place: &str) {
        if !self.hidden.iter().any(|h| h == place) {
            self.hidden.push(place.to_owned());
        }
        self.save();
    }

    pub fn add_session(&mut self, soul_id: &str, place: &str, title: Option<&str>) -> Value {
        self.hidden.retain(|h| h != place);
        let ts = now_ms();
        let clean_title = title
            .map(str::trim)
            .filter(|t| !t.is_empty() && *t != place);
        let manual = clean_title.is_some();
        if let Some(t) = clean_title {
            self.titles.insert(place.to_owned(), t.to_owned());
            self.manual_titles.insert(place.to_owned(), true);
        }
        let entry = json!({
            "place": place, "soul_id": soul_id,
            "title": clean_title.unwrap_or(place), "created_at_ms": ts,
            "manual_title": manual,
        });
        self.extra.insert(place.to_owned(), entry.clone());
        self.activity.insert(place.to_owned(), ts);
        self.save();
        entry
    }

    pub fn set_pinned(&mut self, place: &str, pinned: bool) {
        if pinned {
            self.pinned.insert(place.to_owned(), true);
        } else {
            self.pinned.remove(place);
        }
        self.save();
    }

    #[must_use]
    pub fn is_pinned(&self, place: &str) -> bool {
        self.pinned.get(place).copied().unwrap_or(false)
    }

    #[must_use]
    pub fn is_hidden(&self, place: &str) -> bool {
        self.hidden.iter().any(|h| h == place)
    }

    #[must_use]
    pub fn title_for(&self, place: &str) -> Option<&str> {
        self.titles.get(place).map(String::as_str)
    }
}

/// Derive a concise topic title from the user's first prompt, ignoring
/// `[attachment:...]` and `[staged_workspace_file:...]` metadata lines, bracketed
/// test/priority tags (e.g. `[NORMAL]`), and boilerplate imperative lead-ins.
#[must_use]
pub fn derive_session_title(raw_text: &str) -> Option<String> {
    let cleaned_lines: Vec<String> = raw_text
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("[attachment:")
                && !line.starts_with("[staged_workspace_file:")
        })
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect();
    let first_raw = cleaned_lines.first()?.trim();
    let topic = strip_title_noise(first_raw);
    let first = if topic.is_empty() {
        first_raw
    } else {
        topic.as_str()
    };
    if first.is_empty() {
        return None;
    }
    const MAX_CHARS: usize = 56;
    if first.chars().count() <= MAX_CHARS {
        return Some(first.to_owned());
    }
    let prefix: String = first.chars().take(MAX_CHARS).collect();
    let trimmed = prefix
        .rsplit_once(' ')
        .map(|(head, _)| head)
        .filter(|head| head.chars().count() >= 18)
        .unwrap_or(prefix.as_str())
        .trim_end();
    Some(format!("{trimmed}…"))
}

fn strip_title_noise(input: &str) -> String {
    let mut s = input.trim();
    // Strip leading bracketed tags such as `[NORMAL]`, `[HIGH]`, `[TEST]`.
    while let Some(after_open) = s.strip_prefix('[')
        && let Some((tag, rest)) = after_open.split_once(']')
    {
        let tag_t = tag.trim();
        let is_short_marker = !tag_t.is_empty()
            && tag_t.len() <= 24
            && tag_t
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' '));
        let rest_t = rest.trim_start_matches([':', '-', ' ']).trim();
        if !is_short_marker || rest_t.is_empty() {
            break;
        }
        s = rest_t;
    }

    const LEAD_INS: &[&str] = &[
        "tolong jelaskan secara singkat ",
        "tolong jelaskan singkat cara ",
        "tolong jelaskan singkat tentang ",
        "tolong jelaskan singkat ",
        "jelaskan secara singkat ",
        "jelaskan singkat cara ",
        "jelaskan singkat tentang ",
        "jelaskan singkat ",
        "tolong buatkan ",
        "please explain briefly ",
        "can you please explain ",
        "could you please explain ",
        "please help me ",
        "can you help me ",
    ];
    let lower = s.to_ascii_lowercase();
    for prefix in LEAD_INS {
        if lower.starts_with(prefix) && s.len() > prefix.len() {
            let candidate = s[prefix.len()..].trim();
            if candidate.split_whitespace().count() >= 2 {
                s = candidate;
                break;
            }
        }
    }

    let mut chars = s.chars();
    match chars.next() {
        Some(ch) if ch.is_ascii_lowercase() => {
            format!("{}{}", ch.to_ascii_uppercase(), chars.as_str())
        }
        Some(_) => s.to_owned(),
        None => String::new(),
    }
}
