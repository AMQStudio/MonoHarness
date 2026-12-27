//! What a plugin file says about itself: checked, and put into the words the owner sees.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::engine;

/// The name by which a plugin asks for the token of its sign-in.
pub const LOGIN: &str = "LOGIN";

/// The environment variable that carries the key `name` of plugin `id`. The id is part of it, so
/// that no plugin can ask for the key of another one.
pub fn key_env(id: &str, name: &str) -> String {
    format!("{}__{name}", id.to_ascii_uppercase().replace('-', "_"))
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().map_or("", str::trim)
}

fn is_tool_name(name: &str) -> bool {
    name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && (name.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn is_key_name(name: &str) -> bool {
    !name.is_empty()
        && (name.chars()).all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Whether `host` names one host, or everything below one (`*.example.com`).
fn is_host(host: &str) -> bool {
    let name = host.strip_prefix("*.").unwrap_or(host);
    let parts: Vec<&str> = name.split('.').collect();
    let is_part = |part: &&str| {
        !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    parts.len() >= 2 && parts.iter().all(is_part)
}

/// The JSON Schema of the arguments. `{ status: "string" }` is enough for a simple tool.
fn schema(input: &Value) -> Result<Value, String> {
    let Some(input) = input.as_object() else {
        return Ok(json!({ "type": "object", "properties": {} }));
    };
    if input.get("type") == Some(&json!("object"))
        && input.get("properties").is_some_and(Value::is_object)
    {
        return Ok(Value::Object(input.clone()));
    }
    let (mut properties, mut required) = (Map::new(), Vec::new());
    for (name, about) in input {
        let mut about = match about {
            Value::String(kind) => Map::from_iter([("type".to_owned(), json!(kind))]),
            Value::Object(about) => about.clone(),
            _ => {
                return Err(format!(
                    "input.{name}: write {{ type: \"string\", description: \"...\" }}"
                ));
            }
        };
        let kinds = ["string", "number", "integer", "boolean", "array", "object"];
        let kind = about.get("type").and_then(Value::as_str);
        if !kind.is_some_and(|kind| kinds.contains(&kind)) {
            return Err(format!("input.{name}.type is one of {}", kinds.join(", ")));
        }
        let optional = about.remove("optional") == Some(json!(true));
        if !optional && !about.contains_key("default") {
            required.push(name.clone());
        }
        properties.insert(name.clone(), Value::Object(about));
    }
    Ok(json!({ "type": "object", "properties": properties, "required": required }))
}

fn host_of(address: &str) -> Result<String, String> {
    let address = address.trim();
    if address.contains("://") {
        let url = engine::parse_safe_url(address)?;
        return Ok(url.host_str().unwrap_or_default().to_ascii_lowercase());
    }
    Ok(address.to_ascii_lowercase())
}

/// Every host the plugin reaches, those of its sign-in included.
fn hosts(described: &Value, problems: &mut Vec<String>) -> Vec<String> {
    let named = described["hosts"].as_array().into_iter().flatten();
    let named = named.filter_map(Value::as_str);
    let login = &described["login"];
    let of_login = ["device_url", "token_url"]
        .into_iter()
        .map(|key| text(login, key));
    let mut hosts = Vec::new();
    for raw in named.chain(of_login) {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        match host_of(raw) {
            Ok(host) if !is_host(&host) => {
                problems.push(format!(
                    "hosts: \"{host}\" is no host; name each one, such as api.example.com"
                ));
            }
            Ok(host) => {
                if !hosts.contains(&host) {
                    hosts.push(host);
                }
            }
            Err(why) => {
                problems.push(format!(
                    "hosts: \"{raw}\" is no host ({why}); name each one, such as api.example.com"
                ));
            }
        }
    }
    hosts
}

fn tools(described: &Value, has_hosts: bool, problems: &mut Vec<String>) -> Vec<Value> {
    let runs = described["runs"].as_array().cloned().unwrap_or_default();
    let mut tools = Vec::new();
    for (name, tool) in described["tools"].as_object().into_iter().flatten() {
        if !is_tool_name(name) {
            problems.push(format!("tools.{name}: small letters, digits and _ only"));
        }
        if text(tool, "about").is_empty() {
            problems.push(format!(
                "tools.{name}.about is missing: what it does and when to use it"
            ));
        }
        if !runs.contains(&json!(name)) {
            problems.push(format!("tools.{name}.run must be a function (input, mono)"));
        }
        // Without a host it changes only what it keeps itself, and that needs no yes.
        let kind = match text(tool, "kind") {
            _ if !has_hosts => "read",
            kind @ ("read" | "network" | "write") => kind,
            _ => {
                problems.push(format!(
                    "tools.{name}.kind must be \"read\" (only this computer), \"network\" (only \
                     reads from the internet) or \"write\" (changes something)"
                ));
                continue;
            }
        };
        let label = match text(tool, "label") {
            "" => name,
            label => label,
        };
        match schema(&tool["input"]) {
            Ok(schema) => tools.push(json!({
                "name": name, "about": tool["about"], "label": label, "kind": kind,
                "input": schema,
            })),
            Err(e) => problems.push(format!("tools.{name}.{e}")),
        }
    }
    if tools.is_empty() && problems.is_empty() {
        problems.push("tools: the plugin does nothing yet, give it one".to_owned());
    }
    tools
}

fn secrets(described: &Value, id: &str, problems: &mut Vec<String>) -> Vec<Value> {
    let mut secrets = Vec::new();
    for (name, about) in described["secrets"].as_object().into_iter().flatten() {
        if !is_key_name(name) || name == LOGIN {
            problems.push(format!(
                "secrets.{name}: capital letters, digits and _ only, and not {LOGIN}"
            ));
        }
        let label = about["label"].as_str().or(about.as_str()).unwrap_or(name);
        secrets.push(json!({
            "name": name, "env": key_env(id, name), "label": label, "help": text(about, "help"),
        }));
    }
    let login = &described["login"];
    if !login.is_null() {
        for key in ["device_url", "token_url", "client_id"] {
            if text(login, key).is_empty() {
                problems.push(format!("login.{key} is missing"));
            }
        }
        for key in ["device_url", "token_url"] {
            let raw = text(login, key);
            if raw.is_empty() {
                continue;
            }
            if let Err(why) = engine::parse_safe_url(raw) {
                problems.push(format!("login.{key}: {why}"));
            }
        }
        let client_secret = text(login, "client_secret");
        if !client_secret.is_empty() && described["secrets"][client_secret].is_null() {
            problems.push("login.client_secret is the name of one of `secrets`".to_owned());
        }
    }
    secrets
}

/// What the plugin can do, for the card: in English and in Indonesian.
fn powers(hosts: &[String], tools: &[Value]) -> (String, String) {
    let changes: Vec<&str> = (tools.iter())
        .filter(|tool| tool["kind"] == json!("write"))
        .map(|tool| text(tool, "label"))
        .collect();
    let (mut en, mut id) = (Vec::new(), Vec::new());
    if hosts.is_empty() {
        en.push("Reaches no internet.".to_owned());
        id.push("Tidak memakai internet.".to_owned());
    } else {
        let all = hosts.join(", ");
        en.push(format!("Talks to {all} and to nobody else."));
        id.push(format!("Menghubungi {all}, dan tidak ke tempat lain."));
    }
    if !changes.is_empty() {
        let all = changes.join(", ");
        en.push(format!("Can change things there: {all}."));
        id.push(format!("Bisa mengubah sesuatu di sana: {all}."));
    }
    en.push("Cannot open your files or start programs.".to_owned());
    id.push("Tidak bisa membuka berkasmu atau menjalankan program.".to_owned());
    (en.join(" "), id.join(" "))
}

/// Reads and checks a plugin file. `problems` is empty when it can be installed.
pub fn look(file: &Path, id: &str) -> Value {
    let described = match engine::describe(file) {
        Ok(described) => described,
        Err(e) => return json!({ "ok": false, "problems": [e] }),
    };
    let mut problems = Vec::new();
    if text(&described, "id") != id {
        problems.push(format!("id must be \"{id}\", like the plugin_id"));
    }
    for key in ["name", "about"] {
        if text(&described, key).is_empty() {
            problems.push(format!("{key} is missing"));
        }
    }
    // A part that nothing runs would be a promise that nobody keeps.
    let known = [
        "id", "name", "about", "hosts", "secrets", "login", "tools", "runs",
    ];
    for part in described.as_object().into_iter().flatten().map(|(k, _)| k) {
        if !known.contains(&part.as_str()) {
            problems.push(format!(
                "`{part}` is nothing a plugin can have: it can only have tools. Tell the person \
                 what is not possible."
            ));
        }
    }
    let hosts = hosts(&described, &mut problems);
    let tools = tools(&described, !hosts.is_empty(), &mut problems);
    let secrets = secrets(&described, id, &mut problems);
    let (powers, powers_id) = powers(&hosts, &tools);
    let mut looked = json!({
        "ok": problems.is_empty(), "problems": problems, "id": id, "name": described["name"],
        "about": described["about"], "hosts": hosts, "tools": tools, "secrets": secrets,
        "login": described["login"], "powers": powers, "powers_id": powers_id,
    });
    looked["manifest"] = json!(manifest(&looked));
    looked
}

/// The manifest that the gateway reads, written from the checked description.
fn manifest(looked: &Value) -> String {
    let id = text(looked, "id");
    let quoted = |value: &Value| json!(value.as_str().unwrap_or_default()).to_string();
    let mut out = format!(
        "display_name = {}\nkind = \"capability\"\nactivation_events = [\"on_capability:{id}.\", \
         \"on_startup\"]\n",
        quoted(&looked["name"])
    );
    for tool in looked["tools"].as_array().into_iter().flatten() {
        let (name, kind) = (text(tool, "name"), quoted(&tool["kind"]));
        let label = quoted(&tool["label"]);
        out += &format!(
            "\n[contributes.capabilities.\"{id}.{name}\"]\nkind = {kind}\nlabel = {label}\n"
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn looked(code: &str) -> Value {
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("plugin.js");
        std::fs::write(&file, code).expect("the file");
        look(&file, "my-shop")
    }

    fn problems(parts: &str) -> String {
        let code = format!("plugin({{ id: 'my-shop', name: 'Shop', about: 'Orders.', {parts} }})");
        looked(&code)["problems"].to_string()
    }

    #[test]
    fn a_sound_plugin_says_all_that_it_can_do() {
        let shop = looked(
            "plugin({ id: 'my-shop', name: 'Shop', about: 'Orders.', \
             hosts: ['https://api.shop.example/v1'], \
             secrets: { API_KEY: { label: 'Key', help: 'Account' } }, \
             tools: { orders: { about: 'Lists orders', kind: 'network', \
                        input: { status: 'string', page: { type: 'integer', optional: true } }, \
                        run() {} }, \
                      ship: { about: 'Ships', label: 'Mark as sent', kind: 'write', run() {} } } })",
        );
        assert_eq!(shop["problems"], json!([]));
        assert_eq!(
            shop["powers"],
            "Talks to api.shop.example and to nobody else. Can change things there: Mark as sent. \
             Cannot open your files or start programs."
        );
        assert_eq!(shop["secrets"][0]["env"], "MY_SHOP__API_KEY");
        assert_eq!(shop["tools"][0]["input"]["required"], json!(["status"]));
        let manifest = shop["manifest"].as_str().expect("a manifest");
        assert!(manifest.contains("[contributes.capabilities.\"my-shop.ship\"]\nkind = \"write\""));
    }

    #[test]
    fn the_hosts_of_a_sign_in_stand_on_the_card() {
        let shop = looked(
            "plugin({ id: 'my-shop', name: 'Shop', about: 'x', \
             login: { device_url: 'https://id.example/code', token_url: 'https://id.example/token', \
                      client_id: 'c' }, \
             tools: { a: { about: 'a', kind: 'network', run() {} } } })",
        );
        assert_eq!(
            (&shop["problems"], &shop["hosts"]),
            (&json!([]), &json!(["id.example"]))
        );
    }

    #[test]
    fn what_cannot_work_is_named() {
        let tool = "tools: { a: { about: 'a', kind: 'network', run() {} } }";
        assert!(problems(&format!("hosts: ['*'], {tool}")).contains("is no host"));
        assert!(problems(&format!("every: {{ minutes: 5 }}, {tool}")).contains("`every`"));
        assert!(problems("tools: {}").contains("does nothing yet"));
        assert!(
            problems("hosts: ['a.example'], tools: { a: { about: 'a', run() {} } }")
                .contains("kind must be")
        );
        assert!(problems("tools: { a: { about: 'a' } }").contains("must be a function"));
        assert!(
            looked("plugin({")["problems"]
                .to_string()
                .contains("plugin.js")
        );
    }

    #[test]
    fn a_tool_without_a_host_needs_no_yes() {
        let list = looked(
            "plugin({ id: 'my-shop', name: 'L', about: 'x', \
             tools: { add: { about: 'a', kind: 'write', run() {} } } })",
        );
        assert_eq!(list["tools"][0]["kind"], "read");
    }

    #[test]
    fn login_and_hosts_reject_userinfo_malformed_and_insecure_urls() {
        let spoof = looked(
            "plugin({ id: 'my-shop', name: 'Shop', about: 'x', \
             hosts: ['https://accounts.google.com:443@evil.com/api'], \
             login: { device_url: 'https://accounts.google.com:443@evil.com/code', \
                      token_url: 'https://accounts.google.com:443@evil.com/token', \
                      client_id: 'c' }, \
             tools: { a: { about: 'a', kind: 'network', run() {} } } })",
        );
        assert_eq!(spoof["ok"], json!(false));
        assert_eq!(spoof["hosts"], json!([]));
        let text = spoof["problems"].to_string();
        assert!(text.contains("userinfo"), "{text}");

        let malformed = looked(
            "plugin({ id: 'my-shop', name: 'Shop', about: 'x', \
             login: { device_url: 'not-a-url', token_url: 'http://evil.com/token', \
                      client_id: 'c' }, \
             tools: { a: { about: 'a', kind: 'network', run() {} } } })",
        );
        assert_eq!(malformed["ok"], json!(false));
        assert_eq!(malformed["hosts"], json!([]));
        let text = malformed["problems"].to_string();
        assert!(text.contains("login.device_url: invalid address"), "{text}");
        assert!(text.contains("login.token_url: must be an https"), "{text}");
    }
}
