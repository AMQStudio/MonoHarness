//! Typed results: how a tool result is shown to a person.
//!
//! A receipt's `detail` object may carry `display`, a list of [`DisplayItem`]s. Clients show an
//! item by its type alone, whatever plugin sent it. The content is untrusted text. The model never
//! reads `display`; it reads the rest of `detail`.

use serde::{Deserialize, Serialize};

/// Most text all items of one result may hold together.
pub const MAX_DISPLAY_TEXT_BYTES: usize = 2 * 1024 * 1024;

/// Most items one result may carry.
pub const MAX_DISPLAY_ITEMS: usize = 64;

/// What happened to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FileChange {
    Created,
    Modified,
    Deleted,
}

/// One part of a tool result, shown by its type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DisplayItem {
    /// A changed file. `patch` holds the hunks of a unified diff; it is empty for a file that is
    /// not text.
    Diff {
        path: String,
        change: FileChange,
        #[serde(default)]
        patch: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
    /// A command and what it printed.
    Terminal {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default)]
        output: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
    /// A file the plugin holds. `handle` names it in the plugin's own blob store.
    File {
        name: String,
        mime: String,
        handle: String,
    },
}

impl DisplayItem {
    /// Whether the fields say enough to show the item.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let named = |s: &str| !s.trim().is_empty() && s.len() <= 4096;
        match self {
            Self::Diff { path, .. } => named(path),
            Self::Terminal { command, .. } => !command.trim().is_empty(),
            Self::File { name, handle, .. } => named(name) && named(handle),
        }
    }

    /// Bytes of text the item holds.
    #[must_use]
    pub fn text_len(&self) -> usize {
        match self {
            Self::Diff { patch, .. } => patch.len(),
            Self::Terminal { output, .. } => output.len(),
            Self::File { .. } => 0,
        }
    }

    /// Cuts the text to `max` bytes at a line and marks the item as cut. A patch keeps its start,
    /// an output its end.
    pub fn cut(&mut self, max: usize) {
        if self.text_len() <= max {
            return;
        }
        match self {
            Self::Diff {
                patch, truncated, ..
            } => {
                let end = patch.floor_char_boundary(max);
                patch.truncate(patch[..end].rfind('\n').map_or(0, |i| i + 1));
                *truncated = true;
            }
            Self::Terminal {
                output, truncated, ..
            } => {
                let start = output.ceil_char_boundary(output.len() - max);
                let line = output[start..].find('\n').map_or(start, |i| start + i + 1);
                output.drain(..line);
                *truncated = true;
            }
            Self::File { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_at_a_line_and_says_so() {
        let mut diff = DisplayItem::Diff {
            path: "a.txt".to_owned(),
            change: FileChange::Created,
            patch: "+é one\n+é two\n+é three\n".to_owned(),
            truncated: false,
        };
        diff.cut(18);
        assert!(
            matches!(&diff, DisplayItem::Diff { patch, truncated: true, .. } if patch == "+é one\n+é two\n")
        );
        let mut terminal = DisplayItem::Terminal {
            command: "ls".to_owned(),
            exit_code: Some(0),
            output: "é one\né two\nthe end".to_owned(),
            truncated: false,
        };
        terminal.cut(17);
        assert!(
            matches!(&terminal, DisplayItem::Terminal { output, truncated: true, .. } if output == "é two\nthe end")
        );
    }
}
