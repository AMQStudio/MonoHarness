//! Web artifacts persisted as JSON under `<data_dir>/web_artifacts.json`
//! (atomic tmp+rename writes), plus per-place session metadata
//! (`<data_dir>/web_sessions.json`): titles, hidden places, extra sessions.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::hex_encode;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn write_atomic_json(path: &PathBuf, value: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value).unwrap_or_default())?;
    std::fs::rename(tmp, path)
}

fn read_json(path: &PathBuf) -> Value {
    std::fs::read(path).map_or(Value::Null, |b| {
        serde_json::from_slice(&b).unwrap_or(Value::Null)
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactVersion {
    /// 1-based revision number (`1`, `2`, …); `0` only in legacy files
    /// written before versioning, normalized on load.
    #[serde(default)]
    pub version: u64,
    pub content: String,
    #[serde(default)]
    pub mime_type: Option<String>,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    pub id: String,
    pub title: String,
    pub content: String,
    #[serde(default = "default_mime")]
    pub mime_type: String,
    /// UI-facing artifact kind (`markdown`, `code`, …); defaults for
    /// legacy files without one.
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub soul_id: Option<String>,
    #[serde(default)]
    pub place: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub versions: Vec<ArtifactVersion>,
}

fn default_mime() -> String {
    "text/plain".to_owned()
}

fn default_kind() -> String {
    "markdown".to_owned()
}

impl Artifact {
    /// Highest revision number present (0 for a versionless legacy record).
    fn current_version(&self) -> u64 {
        self.versions.iter().map(|v| v.version).max().unwrap_or(0)
    }

    /// Next revision number: strictly `max + 1`, never a duplicate.
    fn next_version(&self) -> u64 {
        self.current_version() + 1
    }

    /// Assigns sequential 1-based numbers to legacy entries missing them.
    fn normalize_versions(&mut self) {
        for (i, v) in self.versions.iter_mut().enumerate() {
            if v.version == 0 {
                v.version = u64::try_from(i + 1).unwrap_or(1);
            }
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id, "title": self.title, "kind": self.kind,
            "content": self.content,
            "mime_type": self.mime_type, "soul_id": self.soul_id, "place": self.place,
            "created_at_ms": self.created_at_ms, "updated_at_ms": self.updated_at_ms,
            "current_version": self.current_version(),
            "versions": self.versions,
        })
    }
}

/// JSON-file artifact store scoped to the gateway data dir.
#[derive(Debug)]
pub struct ArtifactStore {
    path: PathBuf,
    artifacts: Vec<Artifact>,
}

impl ArtifactStore {
    #[must_use]
    pub fn open(data_dir: &std::path::Path) -> Self {
        let path = data_dir.join("web_artifacts.json");
        let mut artifacts: Vec<Artifact> = read_json(&path)
            .get("artifacts")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        for art in &mut artifacts {
            art.normalize_versions();
        }
        Self { path, artifacts }
    }

    fn save(&self) -> std::io::Result<()> {
        let list: Vec<Value> = self.artifacts.iter().map(Artifact::to_json).collect();
        write_atomic_json(&self.path, &json!({ "artifacts": list }))
    }

    pub fn list(&self, soul_id: Option<&str>) -> Vec<Value> {
        self.artifacts
            .iter()
            .filter(|a| soul_id.is_none_or(|s| a.soul_id.as_deref() == Some(s)))
            .map(Artifact::to_json)
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<Value> {
        self.artifacts
            .iter()
            .find(|a| a.id == id)
            .map(Artifact::to_json)
    }

    pub fn create(&mut self, params: &Value) -> Value {
        let mut raw = [0u8; 8];
        getrandom::fill(&mut raw).expect("OS RNG");
        let ts = now_ms();
        let art = Artifact {
            id: format!("art_{}", hex_encode(&raw)),
            title: params
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Untitled")
                .to_owned(),
            content: params
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            mime_type: params
                .get("mime_type")
                .and_then(Value::as_str)
                .unwrap_or("text/plain")
                .to_owned(),
            kind: params
                .get("kind")
                .or_else(|| params.get("type"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map_or_else(default_kind, ToOwned::to_owned),
            soul_id: params
                .get("soul_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            place: params
                .get("place")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            created_at_ms: ts,
            updated_at_ms: ts,
            versions: vec![ArtifactVersion {
                version: 1,
                content: params
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                mime_type: params
                    .get("mime_type")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                created_at_ms: ts,
            }],
        };
        self.artifacts.push(art.clone());
        let _ = self.save();
        art.to_json()
    }

    pub fn add_version(&mut self, id: &str, params: &Value) -> Option<Value> {
        let ts = now_ms();
        let art = self.artifacts.iter_mut().find(|a| a.id == id)?;
        let content = params
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        art.content = content.clone();
        if let Some(m) = params.get("mime_type").and_then(Value::as_str) {
            art.mime_type = m.to_owned();
        }
        if let Some(k) = params
            .get("kind")
            .or_else(|| params.get("type"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            art.kind = k.to_owned();
        }
        art.normalize_versions();
        let version = art.next_version();
        art.updated_at_ms = ts;
        art.versions.push(ArtifactVersion {
            version,
            content,
            mime_type: params
                .get("mime_type")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            created_at_ms: ts,
        });
        let out = art.to_json();
        let _ = self.save();
        Some(out)
    }
}

/// Per-place session metadata: web-created sessions, titles, hidden places, activity timestamps.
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
        Self {
            path: Some(path),
            titles,
            hidden,
            extra,
            activity,
            last_read_event_id,
            manual_titles,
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
        let entry = json!({
            "place": place, "soul_id": soul_id,
            "title": title.unwrap_or(place), "created_at_ms": ts,
        });
        self.extra.insert(place.to_owned(), entry.clone());
        self.activity.insert(place.to_owned(), ts);
        self.save();
        entry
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
