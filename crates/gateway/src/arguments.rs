//! Reads the arguments of a tool call the way the tool declares them, before anybody is asked about
//! the call. Models write a number as text or a list as text with one bracket too many: what is
//! meant is put right here, and what cannot be meant goes back with the place of the fault.
use serde_json::{Map, Value, json};

/// The JSON Schema for the short form in which this crate writes arguments down:
/// `{"action": "list|create", "limit?": "integer: how many", "members?": ["string"]}`. A name with
/// `?` may be left out; words after `:` or in brackets explain.
#[must_use]
pub(crate) fn schema_of(short: &Value) -> Value {
    match short {
        Value::String(text) => schema_of_text(text),
        Value::Array(items) => match items.first() {
            Some(item) => json!({ "type": "array", "items": schema_of(item) }),
            None => json!({ "type": "array" }),
        },
        // Its fields are written down nowhere.
        Value::Object(fields) if fields.is_empty() => json!({ "type": "object" }),
        Value::Object(fields) => {
            let mut properties = Map::new();
            let mut required = Vec::new();
            for (name, field) in fields {
                let known = name.strip_suffix('?');
                if known.is_none() && !field.as_str().is_some_and(|text| text.ends_with('?')) {
                    required.push(name.clone());
                }
                properties.insert(known.unwrap_or(name).to_owned(), schema_of(field));
            }
            json!({ "type": "object", "properties": properties, "required": required })
        }
        _ => json!({}),
    }
}

fn schema_of_text(text: &str) -> Value {
    let (what, explained) = (text.split_once(':'))
        .or_else(|| text.split_once(" ("))
        .map_or((text, None), |(what, why)| {
            (what, Some(why.trim().trim_end_matches(')')))
        });
    let words: Vec<&str> = what.trim().trim_end_matches('?').split('|').collect();
    let type_of = |word: &&str| match *word {
        "string" | "number" | "integer" | "boolean" | "null" => Some((*word).to_owned()),
        "bool" => Some("boolean".to_owned()),
        _ => None,
    };
    let types: Vec<String> = words.iter().filter_map(type_of).collect();
    let mut schema = if let ([one], [_]) = (&types[..], &words[..]) {
        json!({ "type": one })
    } else if types.len() == words.len() {
        json!({ "type": types })
    } else if words.len() == 1 || words.iter().any(|word| word.contains('<')) {
        json!({ "type": ["string", "null"] })
    } else {
        let or_null = words.contains(&"null");
        let mut choices: Vec<Value> = words.iter().map(|word| json!(word)).collect();
        choices.retain(|choice| choice != "null");
        choices.extend(or_null.then_some(Value::Null));
        let kind = if or_null {
            json!(["string", "null"])
        } else {
            json!("string")
        };
        json!({ "type": kind, "enum": choices })
    };
    if let Some(why) = explained.filter(|why| !why.is_empty()) {
        schema["description"] = json!(why);
    }
    schema
}

/// `schema` with what else must be there for each group of values of the field `of`.
#[must_use]
pub(crate) fn with_needs(mut schema: Value, of: &str, needs: &[(&[&str], &[&str])]) -> Value {
    let rule = |(values, fields): &(&[&str], &[&str])| {
        json!({
            "if": { "properties": { of: { "enum": values } } },
            "then": { "required": fields },
        })
    };
    if !needs.is_empty() {
        schema["allOf"] = needs.iter().map(rule).collect();
    }
    schema
}

/// The arguments in `payload` as `schema` declares them; `None` when they are so already. The error
/// tells the model what to put right.
pub(crate) fn fit(schema: &Value, payload: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let text = String::from_utf8_lossy(payload);
    let mut args = match text.trim() {
        "" => json!({}),
        // Some tools also take a bare word.
        word if !word.starts_with(['{', '[']) => return Ok(None),
        json => serde_json::from_str(json).map_err(|err| broken("the arguments", json, &err))?,
    };
    let before = args.clone();
    fit_value(schema, &mut args, "")?;
    Ok((args != before).then(|| args.to_string().into_bytes()))
}

/// Like [`fit`] for one value at `path`.
pub(crate) fn fit_value(schema: &Value, value: &mut Value, path: &str) -> Result<(), String> {
    if let Some(choices) = schema["enum"].as_array() {
        return fit_choice(choices, value, path);
    }
    let types: Vec<&str> = match &schema["type"] {
        Value::String(one) => vec![one],
        Value::Array(some) => some.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !types.is_empty() && !types.iter().any(|kind| is_a(kind, value)) {
        put_right(&types, value, path)?;
    }
    match value {
        Value::Object(fields) => {
            let named = |name: &str| match path {
                "" => name.to_owned(),
                _ => format!("{path}.{name}"),
            };
            // An optional field that is left empty is left out.
            fields.retain(|name, field| {
                let declared = &schema["properties"][name.as_str()];
                !(field.is_null() || field == "") || allows(declared, field)
            });
            for name in required(schema, fields) {
                let declared = &schema["properties"][name];
                if fields.get(name).is_none()
                    && let Some(field) = under_another_name(schema, fields, name)
                {
                    fields.insert(name.to_owned(), field);
                }
                if fields.get(name).is_none() {
                    let about = declared["description"].as_str();
                    let about = about.map_or_else(String::new, |about| format!(" ({about})"));
                    return Err(format!("'{}' is missing{about}", named(name)));
                }
            }
            for (name, field) in fields.iter_mut() {
                if let Some(schema) = schema["properties"].get(name.as_str()) {
                    fit_value(schema, field, &named(name))?;
                }
            }
        }
        Value::Array(items) if schema["items"].is_object() => {
            for (at, item) in items.iter_mut().enumerate() {
                fit_value(&schema["items"], item, &format!("{path}[{at}]"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The fields that `schema` wants beside `fields`: always, or for the value that one of them has
/// (`if` and `then` in `allOf`).
fn required<'a>(schema: &'a Value, fields: &Map<String, Value>) -> Vec<&'a str> {
    let holds = |rule: &&Value| {
        let mut asked = rule["if"]["properties"].as_object().into_iter().flatten();
        asked.all(|(name, one_of)| {
            let one_of = one_of["enum"].as_array();
            let written = fields.get(name).and_then(Value::as_str);
            let written = written.map(|text| json!(text.trim().to_lowercase()));
            written.is_some_and(|written| one_of.is_some_and(|all| all.contains(&written)))
        })
    };
    let rules = schema["allOf"].as_array().into_iter().flatten();
    let then = rules.filter(holds).map(|rule| &rule["then"]["required"]);
    let all = std::iter::once(&schema["required"]).chain(then);
    all.filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// What stands under a name that `schema` does not know and that says the same in more or fewer
/// words, such as `file_path` for `path` or `id` for `plugin_id`; only when there is one.
fn under_another_name(
    schema: &Value,
    fields: &mut Map<String, Value>,
    name: &str,
) -> Option<Value> {
    let ends = |long: &str, short: &str| long.strip_suffix(short).is_some_and(|l| l.ends_with('_'));
    let is_it = |other: &&String| {
        (ends(other, name) || ends(name, other))
            && schema["properties"].get(other.as_str()).is_none()
    };
    let mut others = fields.keys().filter(is_it);
    let other = others.next().filter(|_| others.next().is_none())?.clone();
    fields.remove(&other)
}

fn allows(schema: &Value, value: &Value) -> bool {
    match (&schema["enum"], &schema["type"]) {
        (Value::Array(choices), _) => choices.contains(value),
        (_, Value::String(kind)) => is_a(kind, value),
        (_, Value::Array(kinds)) => kinds
            .iter()
            .filter_map(Value::as_str)
            .any(|k| is_a(k, value)),
        _ => true,
    }
}

fn fit_choice(choices: &[Value], value: &mut Value, path: &str) -> Result<(), String> {
    if choices.contains(value) {
        return Ok(());
    }
    let written = value.as_str().map(|text| text.trim().to_lowercase());
    let meant = choices.iter().find(|choice| match choice {
        Value::String(choice) => written.as_deref() == Some(choice.to_lowercase().as_str()),
        other => written.as_deref() == Some(other.to_string().as_str()),
    });
    match meant {
        Some(meant) => {
            *value = meant.clone();
            Ok(())
        }
        None => {
            let choices: Vec<String> = choices.iter().map(Value::to_string).collect();
            Err(format!(
                "'{path}' is {value}, but it is one of {}",
                choices.join(", ")
            ))
        }
    }
}

fn is_a(kind: &str, value: &Value) -> bool {
    match kind {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.is_i64() || value.is_u64(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => true,
    }
}

/// Makes `value` what one of `types` means by it. A value of another type that is not text stays:
/// the tool may know what to do with it.
fn put_right(types: &[&str], value: &mut Value, path: &str) -> Result<(), String> {
    let is_wanted = |meant: &Value| types.iter().any(|kind| is_a(kind, meant));
    let whole = |number: &Value| {
        let whole = number
            .as_f64()
            .filter(|n| n.fract() == 0.0 && n.abs() < 9e15);
        whole.map(|n| json!(n as i64)).filter(&is_wanted)
    };
    let Some(text) = value.as_str().map(|text| text.trim().to_owned()) else {
        if let Some(whole) = whole(value) {
            *value = whole;
        } else if types.contains(&"string") && (value.is_number() || value.is_boolean()) {
            *value = json!(value.to_string());
        }
        return Ok(());
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(meant) if is_wanted(&meant) => *value = meant,
        Ok(meant) if whole(&meant).is_some() => *value = whole(&meant).unwrap_or_default(),
        Err(err) if text.starts_with(['[', '{']) => return Err(broken(path, &text, &err)),
        _ if types.contains(&"array") => *value = json!([text]),
        _ => {
            return Err(format!(
                "'{path}' is the text \"{}\", but it is of the type {}",
                text.chars().take(60).collect::<String>(),
                types.join(" or ")
            ));
        }
    }
    Ok(())
}

/// Where the JSON `text` breaks off or closes too early. A model that only hears that something is
/// wrong writes the same again.
fn broken(name: &str, text: &str, err: &serde_json::Error) -> String {
    let line = (text.lines().nth(err.line().saturating_sub(1))).unwrap_or_default();
    let before = String::from_utf8_lossy(&line.as_bytes()[..err.column().min(line.len())]);
    let skipped = before.chars().count().saturating_sub(40);
    let near: String = before.chars().skip(skipped).collect();
    format!(
        "{name} is no valid JSON: {err}, right after `{near}`; close each bracket and brace once"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fitted(short: &Value, args: &Value) -> Result<Value, String> {
        let written = args.to_string().into_bytes();
        let fitted = fit(&schema_of(short), &written)?;
        Ok(serde_json::from_slice(&fitted.unwrap_or(written)).expect("json"))
    }

    #[test]
    fn what_is_meant_is_put_right() {
        let tool = json!({
            "action": "list|create", "limit?": "integer: how many", "share?": "number",
            "on?": "bool", "note?": "string", "members?": ["string"],
            "changes?": [{ "id": "string", "input?": {} }],
        });
        let written = json!({
            "action": "Create", "limit": "20.0", "share": "0.5", "on": "true", "note": 5,
            "members": "mia", "changes": r#"[{"id":"a","input":"{\"n\":1}"}]"#, "extra": "7",
        });
        let meant = json!({
            "action": "create", "limit": 20, "share": 0.5, "on": true, "note": "5",
            "members": ["mia"], "changes": [{ "id": "a", "input": { "n": 1 } }], "extra": "7",
        });
        assert_eq!(fitted(&tool, &written), Ok(meant.clone()));
        assert_eq!(
            fit(&schema_of(&tool), meant.to_string().as_bytes()),
            Ok(None)
        );
        let left_empty = json!({ "action": "list", "limit": null, "share": "", "note": "" });
        assert_eq!(
            fitted(&tool, &left_empty),
            Ok(json!({ "action": "list", "note": "" }))
        );
    }

    #[test]
    fn what_cannot_be_meant_is_named_with_its_place() {
        let tool =
            json!({ "changes": [{ "id": "string", "level?": "low|high", "n?": "integer" }] });
        let said =
            |changes: Value| fitted(&tool, &json!({ "changes": changes })).expect_err("wrong");
        assert_eq!(
            said(json!([{ "id": "a" }, {}])),
            "'changes[1].id' is missing"
        );
        let level = said(json!([{ "id": "a", "level": "top" }]));
        assert_eq!(
            level,
            r#"'changes[0].level' is "top", but it is one of "low", "high""#
        );
        assert!(said(json!([{ "id": "a", "n": "soon" }])).contains("type integer"));
        // Written by a small model five times in a row: it only heard that the list was empty.
        let broken = said(json!(
            r#"[{"id":"a","text":"closed on Sunday"}}, {"id":"b"}]"#
        ));
        assert!(broken.contains(r#"closed on Sunday"}}`"#), "{broken}");
    }

    #[test]
    fn what_an_action_needs_is_asked_for() {
        let short = json!({ "action": "list|move", "path?": "string", "to?": "string: a folder" });
        let tool = with_needs(schema_of(&short), "action", &[(&["move"], &["path", "to"])]);
        let said = |args: Value| fit(&tool, args.to_string().as_bytes());
        assert_eq!(said(json!({ "action": "list" })), Ok(None));
        let moved = said(json!({ "action": "move", "path": "a" }));
        assert_eq!(moved, Err("'to' is missing (a folder)".to_owned()));
        let moved = said(json!({ "action": "move", "file_path": "a", "to": "b" }));
        let moved: Value = serde_json::from_slice(&moved.unwrap().unwrap()).expect("json");
        assert_eq!(moved, json!({ "action": "move", "path": "a", "to": "b" }));
    }

    #[test]
    fn the_schema_of_another_program_is_read_too() {
        let theirs = json!({
            "type": "object", "required": ["path"], "additionalProperties": false,
            "properties": {
                "path": { "type": "string" }, "offset": { "type": "integer", "minimum": 0 },
                "either": { "anyOf": [{ "type": "string" }, { "type": "object" }] },
            },
        });
        let read = json!({ "path": "a.txt", "offset": "400", "either": "{", "why": "to look" });
        let fitted = fit(&theirs, read.to_string().as_bytes())
            .expect("fits")
            .expect("changed");
        let fitted: Value = serde_json::from_slice(&fitted).expect("json");
        assert_eq!(fitted["offset"], 400);
        assert_eq!(fitted["either"], "{");
        assert!(fit(&theirs, b"{}").is_err());
    }
}
