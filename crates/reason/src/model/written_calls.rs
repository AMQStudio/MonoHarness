//! Tool calls that arrive as text. A model writes its calls in a markup of its own, which the
//! provider turns into `tool_calls`. When the provider misses one, the markup comes as the words of
//! the answer: the call would not run, and the person would read it.

use genai::chat::ToolCall;
use serde_json::{Map, Value};

/// What a written call begins with, in the markup of the models known to do this.
const BEGINS: [&str; 4] = [DSML, "<invoke name=", "<function_calls>", "<tool_call>"];
const DSML: &str = "<｜DSML｜";
const DSML_END: &str = "</｜DSML｜";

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

/// The calls written in `text` and the words around them. `None` unless all of them are whole and
/// name a tool that the model has, so that an answer about such markup stays an answer.
pub(crate) fn take_calls(
    text: &str,
    is_offered: impl Fn(&str) -> bool,
) -> Option<(String, Vec<ToolCall>)> {
    let begin = BEGINS.iter().filter_map(|b| text.find(b)).min()?;
    let (before, written) = text.split_at(begin);
    // With and without the space after the mark, and nothing else: values stay as they are.
    let plain = [(DSML_END, "</"), (DSML, "<")]
        .iter()
        .fold(written.to_owned(), |text, (mark, tag)| {
            text.replace(&format!("{mark} "), tag).replace(mark, tag)
        });
    let (calls, after) = if plain.starts_with("<tool_call>") {
        json_calls(&plain)?
    } else {
        marked_calls(&plain)?
    };
    let all_known = !calls.is_empty() && calls.iter().all(|(name, _)| is_offered(name));
    all_known.then(|| {
        let calls = (calls.into_iter().enumerate())
            .map(|(n, (fn_name, fn_arguments))| ToolCall {
                call_id: format!("written_{n}"),
                fn_name,
                fn_arguments,
                thought_signatures: None,
            })
            .collect();
        let words = [before.trim(), after.trim()].join("\n\n");
        (words.trim().to_owned(), calls)
    })
}

type Named = Vec<(String, Value)>;

/// `<invoke name="…"><parameter name="…">…</parameter></invoke>`, one after another.
fn marked_calls(text: &str) -> Option<(Named, &str)> {
    let mut calls = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("<invoke name=\"") {
        let (name, tail) = rest[at + "<invoke name=\"".len()..].split_once('"')?;
        let (body, tail) = tail.split_once('>')?.1.split_once("</invoke>")?;
        let mut args = Map::new();
        for part in body.split("<parameter name=\"").skip(1) {
            let (key, part) = part.split_once('"')?;
            let (kind, value) = part.split_once('>')?;
            let value = value.rsplit_once("</parameter>")?.0;
            let as_text = || Value::String(value.to_owned());
            let is_text = kind.contains("string=\"true\"");
            let value = if is_text {
                as_text()
            } else {
                serde_json::from_str(value).unwrap_or_else(|_| as_text())
            };
            args.insert(key.to_owned(), value);
        }
        calls.push((name.to_owned(), Value::Object(args)));
        rest = tail;
    }
    // What closes the list of calls is no word of the answer.
    let after = rest.trim_start();
    let after = match after.strip_prefix("</").and_then(|tag| tag.split_once('>')) {
        Some((_, after)) => after,
        None => after,
    };
    Some((calls, after))
}

/// `<tool_call>{"name": "…", "arguments": {…}}</tool_call>`, one after another.
fn json_calls(text: &str) -> Option<(Named, &str)> {
    let mut calls = Vec::new();
    let mut rest = text;
    while let Some(tail) = rest.trim_start().strip_prefix("<tool_call>") {
        let (body, tail) = tail.split_once("</tool_call>")?;
        let mut call: Value = serde_json::from_str(body.trim()).ok()?;
        calls.push((call["name"].as_str()?.to_owned(), call["arguments"].take()));
        rest = tail;
    }
    Some((calls, rest))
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
    fn an_answer_about_the_markup_stays_an_answer() {
        assert!(take_calls(WRITTEN, |_| false).is_none(), "no such tool");
        let told = "Tulisan <｜DSML｜ tadi kode dari dalam, abaikan saja.";
        assert!(take_calls(told, |_| true).is_none());
        assert!(take_calls("2 < 3", |_| true).is_none());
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
