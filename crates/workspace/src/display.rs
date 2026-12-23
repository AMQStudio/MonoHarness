//! What a person sees of a result: changed files and command output.

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use similar::TextDiff;

/// Longest time spent on finding the smallest difference.
const DIFF_TIME: Duration = Duration::from_millis(500);

/// What a file held before a change.
pub(crate) enum Before {
    Missing,
    Text(String),
    /// Not text, or too large to compare.
    Other,
}

impl Before {
    pub(crate) fn read(path: &Path, max_bytes: u64) -> Self {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Self::Missing;
        };
        if !meta.is_file() || meta.len() > max_bytes {
            return Self::Other;
        }
        fs::read(path)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map_or(Self::Other, Self::Text)
    }
}

fn file_change(path: &str, change: &str, before: &str, after: &str) -> Value {
    let patch = TextDiff::configure()
        .timeout(DIFF_TIME)
        .diff_lines(before, after)
        .unified_diff()
        .context_radius(3)
        .to_string();
    json!({ "type": "diff", "path": path, "change": change, "patch": patch })
}

/// A file that now holds `after`; `None` for content that is not text.
pub(crate) fn written(path: &str, before: &Before, after: Option<&str>) -> Vec<Value> {
    let change = if matches!(before, Before::Missing) {
        "created"
    } else {
        "modified"
    };
    match (before, after) {
        (Before::Text(old), Some(new)) if old == new => Vec::new(),
        (Before::Text(old), Some(new)) => vec![file_change(path, change, old, new)],
        (Before::Missing, Some(new)) => vec![file_change(path, change, "", new)],
        _ => vec![file_change(path, change, "", "")],
    }
}

/// A file that is gone.
pub(crate) fn deleted(path: &str, before: &Before) -> Vec<Value> {
    let old = match before {
        Before::Text(old) => old.as_str(),
        _ => "",
    };
    vec![file_change(path, "deleted", old, "")]
}

/// A finished command. Errors follow the normal output, as separate streams have no common order.
pub(crate) fn terminal(command: &str, exit_code: &Value, stdout: &str, stderr: &str) -> Vec<Value> {
    let gap = if stdout.is_empty() || stderr.is_empty() || stdout.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    vec![json!({
        "type": "terminal",
        "command": command,
        "exit_code": exit_code,
        "output": format!("{stdout}{gap}{stderr}"),
    })]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_a_unified_diff_and_no_change_is_nothing() {
        let before = Before::Text("one\ntwo\nthree\n".to_owned());
        let items = written("a.txt", &before, Some("one\n2\nthree\n"));
        assert_eq!(
            items,
            [
                json!({ "type": "diff", "path": "a.txt", "change": "modified",
                "patch": "@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n" })
            ]
        );
        assert!(written("a.txt", &before, Some("one\ntwo\nthree\n")).is_empty());
        let created = written("b.txt", &Before::Missing, Some("new\n"));
        assert_eq!(created[0]["change"], "created");
        assert_eq!(created[0]["patch"], "@@ -0,0 +1 @@\n+new\n");
        assert_eq!(deleted("b.txt", &Before::Other)[0]["patch"], "");
    }
}
