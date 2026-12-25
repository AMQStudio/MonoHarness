//! Folders a conversation can work in: which ones may be chosen, browsing, and the recent ones.
//!
//! The host keeps the choice of a conversation and returns it with each call. It is honoured only
//! for the person who made it; everyone else stays in their own sandbox.

use std::fs;
use std::path::{Path, PathBuf};

use crate::waist2_io::{Audience, MetaValue, Waist2Headers, sha256_hex};
use serde_json::{Value, json};

use crate::OpError;
use crate::sandbox::SandboxError;

const RECENT_FILE: &str = "recent_folders.json";
/// Kept so that files of a folder used before can still be opened from an old conversation.
const MAX_REMEMBERED: usize = 100;
const MAX_SHOWN_RECENT: usize = 5;
const MAX_LISTED: usize = 500;

/// A folder that passed all checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Folder {
    /// Real path, without symbolic links.
    pub(crate) path: PathBuf,
    pub(crate) label: String,
}

impl Folder {
    /// Names the folder in blob handles without showing its path.
    pub(crate) fn token(&self) -> String {
        token(&self.path)
    }
}

pub(crate) fn token(path: &Path) -> String {
    sha256_hex(path.to_string_lossy().as_bytes())[..16].to_owned()
}

fn refused(detail: impl Into<String>) -> OpError {
    OpError::refused("ERR_FOLDER_NOT_ALLOWED", detail)
}

/// Rules for the folders of one person.
#[derive(Debug, Clone)]
pub(crate) struct Folders {
    /// Folders inside it are always allowed, and are named relative to it.
    own: PathBuf,
    /// Where browsing starts when folders outside `own` are allowed too.
    home: Option<PathBuf>,
    /// The assistant's own files, which no folder may contain or lie in.
    private: Vec<PathBuf>,
    recent: PathBuf,
}

impl Folders {
    /// `own` is the real path of the person's sandbox. `outside` allows other folders as well.
    pub(crate) fn new(own: PathBuf, state_dir: &Path, outside: bool) -> Self {
        let state = fs::canonicalize(state_dir).unwrap_or_else(|_| state_dir.to_path_buf());
        // `<data>/plugins/<id>`: the data folder also holds keys and conversations.
        let data = state
            .parent()
            .filter(|p| p.file_name().is_some_and(|n| n == "plugins"))
            .and_then(Path::parent);
        let home = outside.then(|| {
            std::env::home_dir()
                .and_then(|h| fs::canonicalize(h).ok())
                .unwrap_or_else(|| PathBuf::from("/"))
        });
        Self {
            own,
            home,
            private: data
                .into_iter()
                .map(Path::to_path_buf)
                .chain([state.clone()])
                .collect(),
            recent: state.join(RECENT_FILE),
        }
    }

    fn label(&self, path: &Path) -> String {
        if let Ok(inside) = path.strip_prefix(&self.own) {
            return inside.to_string_lossy().into_owned();
        }
        match self.home.as_ref().and_then(|h| path.strip_prefix(h).ok()) {
            Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
            Some(rest) => format!("~/{}", rest.display()),
            None => path.display().to_string(),
        }
    }

    /// Whether a conversation may work in `path`, which is a real path.
    fn allowed(&self, path: &Path) -> bool {
        if path.starts_with(&self.own) {
            return path != self.own;
        }
        self.home.is_some()
            && path.parent().is_some()
            && !self
                .private
                .iter()
                .any(|p| p.starts_with(path) || path.starts_with(p))
    }

    fn real(&self, raw: &str) -> Result<PathBuf, OpError> {
        let raw = raw.trim();
        let asked = match (raw.strip_prefix('~'), &self.home) {
            (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
            _ => self.own.join(raw),
        };
        let real = fs::canonicalize(&asked).map_err(|_| {
            OpError::failed("ERR_FOLDER_NOT_FOUND", format!("no such folder: {raw}"))
        })?;
        if !real.is_dir() {
            return Err(OpError::failed(
                "ERR_FOLDER_NOT_FOUND",
                format!("'{raw}' is not a folder"),
            ));
        }
        if self.home.is_none() && !real.starts_with(&self.own) {
            return Err(refused(format!("'{raw}' is outside your folders")));
        }
        Ok(real)
    }

    /// Checks a folder at the moment it is used, so a link that changed meanwhile has no effect.
    pub(crate) fn open(&self, raw: &str) -> Result<Folder, OpError> {
        let path = self.real(raw)?;
        if !self.allowed(&path) {
            return Err(refused(format!(
                "Mono may not work in '{}'",
                self.label(&path)
            )));
        }
        Ok(Folder {
            label: self.label(&path),
            path,
        })
    }

    fn shown(&self, path: &Path) -> Value {
        json!({ "path": path.display().to_string(), "label": self.label(path) })
    }

    /// One folder with the folders in it, and the recent ones.
    pub(crate) fn browse(&self, raw: &str) -> Result<Value, OpError> {
        let start = self.home.as_ref().unwrap_or(&self.own);
        let here = if raw.trim().is_empty() {
            start.clone()
        } else {
            self.real(raw)?
        };
        let entries = fs::read_dir(&here)
            .map_err(|e| SandboxError::Io(format!("failed to open the folder: {e}")))?;
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.'))
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        let more = names.len() > MAX_LISTED;
        names.truncate(MAX_LISTED);
        let folders: Vec<Value> = names
            .iter()
            .map(|name| json!({ "name": name, "path": here.join(name).display().to_string() }))
            .collect();
        let top = if self.home.is_some() {
            Path::new("/")
        } else {
            &self.own
        };
        let parent = here.parent().filter(|_| here != top).map(|p| self.shown(p));
        let recent: Vec<Value> = self
            .remembered()
            .iter()
            .filter_map(|path| self.open(path).ok())
            .take(MAX_SHOWN_RECENT)
            .map(|folder| self.shown(&folder.path))
            .collect();
        Ok(json!({
            "here": self.shown(&here),
            "can_choose": self.allowed(&here),
            "parent": parent,
            "folders": folders,
            "more": more,
            "recent": recent,
        }))
    }

    fn remembered(&self) -> Vec<String> {
        fs::read_to_string(&self.recent)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Checks a chosen folder, puts it first in the recent ones, and returns the context to attach.
    pub(crate) fn choose(&self, raw: &str) -> Result<Value, OpError> {
        let folder = self.open(raw)?;
        let path = folder.path.display().to_string();
        let mut all = self.remembered();
        all.retain(|p| *p != path);
        all.insert(0, path.clone());
        all.truncate(MAX_REMEMBERED);
        let text =
            serde_json::to_string(&all).map_err(|e| OpError::failed("ERR_IO", e.to_string()))?;
        crate::sandbox::write_atomic(&self.recent, text.as_bytes())?;
        Ok(
            json!({ "context": { "id": "folder", "label": folder.label, "value": { "path": path } } }),
        )
    }

    /// The folder a blob handle names, if it was chosen before.
    pub(crate) fn by_token(&self, wanted: &str) -> Option<Folder> {
        self.remembered()
            .iter()
            .find(|path| token(Path::new(path)) == wanted)
            .and_then(|path| self.open(path).ok())
    }
}

fn text<'a>(map: &'a MetaValue, key: &str) -> Option<&'a str> {
    match map {
        MetaValue::Object(fields) => match fields.get(key)? {
            MetaValue::String(s) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

/// Whether a person asked for this in the plugin's own view, not the model.
pub(crate) fn from_view(headers: &Waist2Headers) -> bool {
    matches!(headers.meta.get("from"), Some(MetaValue::String(from)) if from == "view")
}

/// The chosen folder's path, when the one who chose it is the only person this call is for.
pub(crate) fn chosen_path(
    headers: &Waist2Headers,
    audience: &Audience,
    assistant: &[&str],
) -> Option<String> {
    let context = headers.meta.get("context")?;
    let chooser = text(context, "set_by")?;
    let mut people = audience
        .members
        .iter()
        .map(|a| a.as_str())
        .filter(|a| !assistant.contains(a))
        .peekable();
    people.peek()?;
    if text(context, "id") != Some("folder") || !people.all(|person| person == chooser) {
        return None;
    }
    let MetaValue::Object(fields) = context else {
        return None;
    };
    text(fields.get("value")?, "path").map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place {
        _dir: tempfile::TempDir,
        root: PathBuf,
        folders: Folders,
    }

    fn place(outside: bool) -> Place {
        let dir = tempfile::tempdir().expect("dir");
        let root = fs::canonicalize(dir.path()).expect("real");
        let state = root.join("data/plugins/files");
        let own = state.join("workspaces/owner");
        fs::create_dir_all(own.join("shop")).expect("own");
        fs::create_dir_all(root.join("projects/blog/src")).expect("projects");
        let mut folders = Folders::new(own, &state, outside);
        folders.home = outside.then(|| root.clone());
        Place {
            _dir: dir,
            root,
            folders,
        }
    }

    #[test]
    fn under_a_fixed_root_no_other_folder_opens_and_no_server_path_shows() {
        let Place {
            _dir,
            root,
            folders,
        } = place(false);
        assert_eq!(folders.open("shop").expect("inside").label, "shop");
        let outside = root.join("projects/blog").display().to_string();
        for bad in ["..", "/", "~", "", "../../../..", outside.as_str()] {
            assert!(folders.open(bad).is_err(), "{bad}");
        }
        assert!(folders.browse(&outside).is_err());
        std::os::unix::fs::symlink(&outside, folders.own.join("link")).expect("link");
        assert!(folders.open("link").is_err(), "a link leads out");
        let listed = folders.browse("").expect("browse");
        assert_eq!(listed["here"]["label"], "");
        assert_eq!(listed["parent"], Value::Null);
        assert_eq!(listed["can_choose"], false);
    }

    #[test]
    fn the_assistants_own_files_stay_closed() {
        let Place {
            _dir,
            root,
            folders,
        } = place(true);
        let blog = folders.open("~/projects/blog").expect("a project");
        assert_eq!(
            (blog.label.as_str(), &blog.path),
            ("~/projects/blog", &root.join("projects/blog"))
        );
        for bad in ["/", "~", "~/data", "~/data/plugins", "~/missing"] {
            assert!(folders.open(bad).is_err(), "{bad}");
        }
        std::os::unix::fs::symlink(root.join("data"), root.join("projects/keys")).expect("link");
        assert!(folders.open("~/projects/keys").is_err());
        assert!(folders.open("shop").is_ok(), "the own sandbox lies in it");
    }

    #[test]
    fn a_chosen_folder_is_recent_and_can_be_found_again() {
        let Place {
            _dir,
            root,
            folders,
        } = place(true);
        let chosen = folders.choose("~/projects/blog").expect("choose");
        assert_eq!(chosen["context"]["label"], "~/projects/blog");
        assert_eq!(
            folders.browse("").expect("browse")["recent"][0]["label"],
            "~/projects/blog"
        );
        let blog = folders.open("~/projects/blog").expect("open");
        assert_eq!(folders.by_token(&blog.token()), Some(blog));
        assert_eq!(folders.by_token("0000000000000000"), None);
        fs::remove_dir_all(root.join("projects/blog")).expect("remove");
        assert_eq!(folders.browse("").expect("browse")["recent"], json!([]));
    }

    #[test]
    fn a_folder_counts_only_for_the_person_who_chose_it() {
        use crate::waist2_io::ActorId;
        let mut headers = Waist2Headers::new("k");
        let context = json!({ "id": "folder", "value": { "path": "/p" }, "set_by": "owner" });
        headers.meta.insert(
            "context".to_owned(),
            serde_json::from_value(context).expect("meta"),
        );
        let path = |people: &[&str]| {
            let audience = Audience::new(people.iter().map(|p| ActorId::new(*p)));
            chosen_path(&headers, &audience, &["soul"])
        };
        assert_eq!(path(&["owner"]).as_deref(), Some("/p"));
        assert_eq!(path(&["owner", "soul"]).as_deref(), Some("/p"));
        assert_eq!(path(&["guest"]), None);
        assert_eq!(path(&["guest", "owner"]), None);
        assert_eq!(path(&["soul"]), None);
        assert!(!from_view(&headers));
    }
}
