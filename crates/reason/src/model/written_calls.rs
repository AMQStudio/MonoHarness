//! Tool calls that arrive as text. A model writes its calls in a markup of its own, which the
//! provider turns into `tool_calls`. When the provider misses one, the markup comes as the words of
//! the answer: the call would not run, and the person would read it.

use genai::chat::ToolCall;
use serde_json::{Map, Value};

/// What a written call begins with, in the markup of the models known to do this.
const BEGINS: [&str; 4] = [DSML, "<invoke name=", "<function_calls>", "<tool_call>"];
const DSML: &str = "<｜DSML｜";

/// Lets through the words of an answer while they arrive, and holds back what may be a written call.
#[derive(Default)]
pub(crate) struct Words {
    held: String,
}

impl Words {
    /// What can be shown now that `chunk` arrived.
    pub(crate) fn show(&mut self, chunk: &str) -> String {
        self.held.push_str(chunk);
        let from = (self.held.match_indices('<').map(|(at, _)| at)).find(|at| {
            let rest = &self.held[*at..];
            BEGINS
                .iter()
                .any(|b| b.starts_with(rest) || rest.starts_with(b))
        });
        let held = self.held.split_off(from.unwrap_or(self.held.len()));
        std::mem::replace(&mut self.held, held)
    }
}

/// The calls written at the end of `text` and the words before them. `None` unless all of them are
/// whole and name a tool that the model has: an answer about such markup, or one that quotes it,
/// stays an answer.
pub(crate) fn take_calls(
    text: &str,
    is_offered: impl Fn(&str) -> bool,
) -> Option<(String, Vec<ToolCall>)> {
    let mut begins: Vec<_> = (BEGINS.iter())
        .flat_map(|mark| text.match_indices(mark).map(|(at, _)| at))
        .collect();
    begins.sort_unstable();
    begins.into_iter().find_map(|at| {
        let (words, written) = text.split_at(at);
        let is_quoted = words.matches("```").count() % 2 == 1;
        let calls = if written.starts_with("<tool_call>") {
            json_calls(written)?
        } else if written.starts_with(DSML) {
            marked_calls(written, "｜DSML｜")?
        } else {
            marked_calls(written, "")?
        };
        let all_known = !calls.is_empty() && calls.iter().all(|(name, _)| is_offered(name));
        (all_known && !is_quoted).then(|| {
            let calls = (calls.into_iter().enumerate())
                .map(|(n, (fn_name, fn_arguments))| ToolCall {
                    call_id: format!("written_{n}"),
                    fn_name,
                    fn_arguments,
                    thought_signatures: None,
                })
                .collect();
            (words.trim().to_owned(), calls)
        })
    })
}

type Named = Vec<(String, Value)>;

/// What follows the tag `name` at the beginning of `text`, whose names begin with `mark`.
fn after_tag<'a>(text: &'a str, open: &str, mark: &str, name: &str) -> Option<&'a str> {
    let tag = text.trim_start().strip_prefix(open)?.strip_prefix(mark)?;
    tag.trim_start().strip_prefix(name)
}

/// The text before the closing tag `name`, and what follows it.
fn until_closed<'a>(text: &'a str, mark: &str, name: &str) -> Option<(&'a str, &'a str)> {
    text.match_indices("</").find_map(|(at, _)| {
        let rest = after_tag(&text[at..], "</", mark, name)?;
        Some((&text[..at], rest.strip_prefix('>')?))
    })
}

/// `<invoke name="…"><parameter name="…">…</parameter></invoke>`, one after another until the end.
fn marked_calls(text: &str, mark: &str) -> Option<Named> {
    let mut calls = Vec::new();
    // What opens and closes the list of calls says nothing.
    let mut rest = after_tag(text, "<", mark, "function_calls>").unwrap_or(text);
    while let Some(tag) = after_tag(rest, "<", mark, "invoke name=\"") {
        let (name, tail) = tag.split_once('"')?;
        rest = tail.split_once('>')?.1;
        let mut args = Map::new();
        while let Some(tag) = after_tag(rest, "<", mark, "parameter name=\"") {
            let (key, tail) = tag.split_once('"')?;
            let (kind, tail) = tail.split_once('>')?;
            let (value, tail) = until_closed(tail, mark, "parameter")?;
            let as_text = || Value::String(value.to_owned());
            let is_text = kind.contains("string=\"true\"");
            let value = if is_text {
                as_text()
            } else {
                serde_json::from_str(value).unwrap_or_else(|_| as_text())
            };
            args.insert(key.to_owned(), value);
            rest = tail;
        }
        rest = after_tag(rest, "</", mark, "invoke>")?;
        calls.push((name.to_owned(), Value::Object(args)));
    }
    let end = rest.trim();
    let is_closing = end.starts_with("</") && end.find('>') == Some(end.len() - 1);
    (end.is_empty() || is_closing).then_some(calls)
}

/// `<tool_call>{"name": "…", "arguments": {…}}</tool_call>`, one after another until the end.
fn json_calls(text: &str) -> Option<Named> {
    let mut calls = Vec::new();
    let mut rest = text;
    while let Some(tail) = rest.trim_start().strip_prefix("<tool_call>") {
        let (body, tail) = tail.split_once("</tool_call>")?;
        let mut call: Value = serde_json::from_str(body.trim()).ok()?;
        calls.push((call["name"].as_str()?.to_owned(), call["arguments"].take()));
        rest = tail;
    }
    rest.trim().is_empty().then_some(calls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WRITTEN: &str = "Sebentar.\n<｜DSML｜ invoke name=\"plan_update\">\n<｜DSML｜ parameter name=\"payload\" string=\"true\">{\"goal\":\"Bantu < Dewi\"}</｜DSML｜ parameter>\n<｜DSML｜ parameter name=\"limit\" string=\"false\">3</｜DSML｜ parameter>\n</｜DSML｜ invoke>\n</｜DSML｜ calls>";

    #[test]
    fn a_written_call_is_a_call_and_no_words() {
        let (words, calls) = take_calls(WRITTEN, |name| name == "plan_update").expect("a call");
        assert_eq!(words, "Sebentar.");
        assert_eq!(calls.len(), 1);
        let args = json!({ "payload": "{\"goal\":\"Bantu < Dewi\"}", "limit": 3 });
        assert_eq!(
            (calls[0].fn_name.as_str(), &calls[0].fn_arguments),
            ("plan_update", &args)
        );

        let hermes = "<tool_call>\n{\"name\": \"look\", \"arguments\": {\"at\": 1}}\n</tool_call>";
        let (words, calls) = take_calls(hermes, |_| true).expect("a call");
        assert_eq!(
            (words.as_str(), &calls[0].fn_arguments),
            ("", &json!({ "at": 1 }))
        );
    }

    #[test]
    fn a_value_may_hold_markup_itself() {
        let text = "Tentang <tool_call>: ini dia. <｜DSML｜invoke name=\"write\"><｜DSML｜parameter name=\"text\" string=\"true\">a </invoke> <parameter name=\"x\"> b</｜DSML｜parameter></｜DSML｜invoke>";
        let (words, calls) = take_calls(text, |_| true).expect("a call");
        assert_eq!(words, "Tentang <tool_call>: ini dia.");
        assert_eq!(
            calls[0].fn_arguments,
            json!({ "text": "a </invoke> <parameter name=\"x\"> b" })
        );
    }

    #[test]
    fn an_answer_about_the_markup_stays_an_answer() {
        assert!(take_calls(WRITTEN, |_| false).is_none(), "no such tool");
        let told = "Tulisan <｜DSML｜ tadi kode dari dalam, abaikan saja.";
        assert!(take_calls(told, |_| true).is_none());
        assert!(take_calls("2 < 3", |_| true).is_none());
        let quoted = "Begini bentuknya:\n```\n<tool_call>{\"name\": \"look\", \"arguments\": {}}</tool_call>\n```";
        assert!(take_calls(quoted, |_| true).is_none(), "an example");
        let followed =
            "<tool_call>{\"name\": \"look\", \"arguments\": {}}</tool_call> itu contohnya.";
        assert!(take_calls(followed, |_| true).is_none(), "words after it");
    }

    #[test]
    fn nothing_of_a_written_call_is_shown_while_it_arrives() {
        for size in [1, 2, 7, 1000] {
            let mut words = Words::default();
            let chars: Vec<char> = WRITTEN.chars().collect();
            let shown: String = (chars.chunks(size))
                .map(|chunk| words.show(&chunk.iter().collect::<String>()))
                .collect();
            assert_eq!(shown, "Sebentar.\n", "in pieces of {size}");
        }
        let mut words = Words::default();
        let shown = ["a < b dan ", "<b>tebal</b> <", "i>"].map(|chunk| words.show(chunk));
        assert_eq!(shown.concat(), "a < b dan <b>tebal</b> <i>");
    }
}
