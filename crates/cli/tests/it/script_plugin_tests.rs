//! An assistant writes an app: the real program, a scripted model and a small shop.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use crate::serve_tests::{start_web_signed_in, write_serve_config};

const KEY: &str = "shop-key-for-tests";

/// The head and the body of a message; the length is always told.
fn read_message(stream: &TcpStream) -> (String, String) {
    let mut reader = BufReader::new(stream);
    let (mut head, mut length) = (String::new(), 0);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).expect("line") == 0 || line == "\r\n" {
            break;
        }
        let small = line.to_ascii_lowercase();
        if let Some(told) = small.strip_prefix("content-length:") {
            length = told.trim().parse().expect("length");
        }
        head.push_str(&line);
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).expect("body");
    (head, String::from_utf8(body).expect("text"))
}

/// Answers every request with what `answer` makes of its head and body, and returns the address.
fn serve(answer: impl Fn(&str, &str) -> (u16, String) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("port");
    let address = listener.local_addr().expect("address").to_string();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let (head, body) = read_message(&stream);
            let (status, body) = answer(&head, &body);
            let length = body.len();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    address
}

/// A tool and its input.
type Step = (&'static str, Value);

/// What the model does next; `None` ends its turn.
type Script = Arc<Mutex<VecDeque<Option<Step>>>>;

struct App {
    child: std::process::Child,
    port: u16,
    cookies: String,
    csrf: String,
    script: Script,
    /// All that the model was sent.
    seen: Arc<Mutex<String>>,
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl App {
    fn start(dir: &TempDir) -> Self {
        let script = Script::default();
        let seen: Arc<Mutex<String>> = Arc::default();
        let (steps, heard) = (Arc::clone(&script), Arc::clone(&seen));
        let model = serve(move |_, body| {
            let asked: Value = serde_json::from_str(body).unwrap_or_default();
            let is_turn = asked["tools"].as_array().is_some_and(|t| !t.is_empty());
            let step = if is_turn {
                heard.lock().expect("seen").push_str(body);
                steps.lock().expect("script").pop_front().flatten()
            } else {
                None
            };
            let (message, reason) = match step {
                Some((tool, input)) => {
                    let call = json!({ "name": tool, "arguments": input.to_string() });
                    let calls = json!([{ "id": "call-1", "type": "function", "function": call }]);
                    let message =
                        json!({ "role": "assistant", "content": null, "tool_calls": calls });
                    (message, "tool_calls")
                }
                None => (json!({ "role": "assistant", "content": "Done." }), "stop"),
            };
            let answer = json!({
                "id": "a", "object": "chat.completion", "model": "scripted-test",
                "choices": [{ "index": 0, "message": message, "finish_reason": reason }],
                "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 },
            });
            (200, answer.to_string())
        });
        let (cfg_path, _) = write_serve_config(dir.path(), "", "");
        let models = cfg_path.with_file_name("models.toml");
        let registry = std::fs::read_to_string(&models).expect("registry");
        std::fs::write(&models, registry.replace("127.0.0.1:9", &model)).expect("registry");
        let (child, port, cookies) = start_web_signed_in(&cfg_path);
        let mut app = Self {
            child,
            port,
            cookies,
            csrf: String::new(),
            script,
            seen,
        };
        let state = app.call("GET", "/auth/state", &Value::Null).1;
        app.csrf = state["csrf_token"].as_str().unwrap_or_default().to_owned();
        app
    }

    fn call(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let Self {
            port,
            cookies,
            csrf,
            ..
        } = self;
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let mut stream = TcpStream::connect(("127.0.0.1", *port)).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(30))).ok();
        write!(
            stream,
            "{method} /api{path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nCookie: {cookies}\r\nX-Mono-Csrf: {csrf}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("ask");
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).expect("answer");
        let answer = String::from_utf8_lossy(&answer);
        let (head, body) = answer.split_once("\r\n\r\n").expect("head");
        let status = head.split(' ').nth(1).and_then(|s| s.parse().ok());
        let told = serde_json::from_str(body).unwrap_or_else(|_| json!(body));
        (status.expect("status"), told)
    }

    /// Says `text`; the model then does `steps`.
    fn say(&self, text: &str, steps: Vec<Step>) {
        let steps = steps.into_iter().map(Some).chain([None]);
        *self.script.lock().expect("script") = steps.collect();
        let said = json!({ "text": text, "attachments": [] });
        let (status, told) = self.call("POST", "/sessions/web%3Asoul/chat", &said);
        assert_eq!(status, 200, "{told}");
        let left = self.script.lock().expect("script").len();
        assert_eq!(left, 0, "the turn ended before the model was done: {told}");
    }

    /// The newest card in the conversation.
    fn card(&self) -> Value {
        let all = self
            .call("GET", "/sessions/web%3Asoul/messages", &Value::Null)
            .1;
        let messages = all["messages"].as_array().expect("messages").iter();
        let mut cards = messages
            .map(|m| m["proposal"].clone())
            .filter(|c| !c.is_null());
        cards.next_back().expect("a card")
    }

    fn apply(&self, card: &Value, secret: Option<&str>) -> (u16, Value) {
        let mut press = json!({ "action": "apply" });
        if let Some(secret) = secret {
            press["secret"] = json!(secret);
        }
        let id = card["proposal_id"].as_str().expect("id");
        self.call("POST", &format!("/proposals/{id}"), &press)
    }

    fn state_of(&self, id: &str) -> Option<String> {
        let all = self.call("GET", "/plugins", &Value::Null).1;
        let all = all["plugins"].as_array().expect("plugins");
        let plugin = all.iter().find(|plugin| plugin["id"] == id)?;
        plugin["state"].as_str().map(str::to_owned)
    }

    fn wait_until_running(&self, id: &str) {
        let until = Instant::now() + Duration::from_secs(20);
        while self.state_of(id).as_deref() != Some("running") {
            assert!(Instant::now() < until, "{:?}", self.state_of(id));
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn heard(&self) -> String {
        self.seen.lock().expect("seen").clone()
    }
}

fn publish() -> Step {
    let change = json!({ "id": "plugin.publish", "input": { "plugin_id": "my-shop" } });
    ("harness.change", json!({ "changes": [change] }))
}

fn edit(old: &str, new: &str) -> Step {
    let edits = json!([{ "old": old, "new": new }]);
    (
        "system.plugin_write",
        json!({ "plugin_id": "my-shop", "edits": edits }),
    )
}

#[test]
fn an_app_that_the_assistant_wrote_works_once_the_owner_applies_its_card() {
    let shop = serve(|head, _| {
        let has_key = head.to_ascii_lowercase().contains(&format!("x-key: {KEY}"));
        if has_key {
            (200, r#"{"orders":["coffee-104"]}"#.to_owned())
        } else {
            (401, r#"{"error":"no key"}"#.to_owned())
        }
    });
    let code = format!(
        r#"plugin({{
  id: "my-shop", name: "My shop", about: "Shows the orders",
  hosts: ["127.0.0.1"],
  secrets: {{ KEY: {{ label: "Shop key", help: "Settings of the shop" }} }},
  tools: {{ orders: {{ about: "Shows the orders", kind: "network", input: {{}}, run(input, mono) {{
    const got = mono.fetch("http://{shop}/orders", {{ headers: {{ "x-key": mono.secret("KEY") }} }});
    return {{ first: got.json().orders }};
  }} }} }},
}});"#
    );
    let dir = TempDir::new().expect("folder");
    let app = App::start(&dir);

    let write = (
        "system.plugin_write",
        json!({ "plugin_id": "my-shop", "code": code }),
    );
    app.say("Connect my shop", vec![write, publish()]);
    let skill = "plugin-creator";
    assert!(app.heard().contains(skill), "a built-in skill is listed");
    assert_eq!(app.state_of("my-shop"), None, "a draft runs nowhere");
    let card = app.card();
    assert_eq!(card["secret"]["name"], "Shop key", "{card}");
    assert_eq!(card["title"], "Put a new app to work", "{card}");
    assert_eq!(card["title"], card["rows"][0]["name"], "{card}");
    let told = card["consequence"].as_str().expect("powers");
    assert!(told.contains("127.0.0.1"), "{told}");

    let theirs = json!({ "plugin_id": "workspace", "code": "plugin({})" });
    app.say("Rewrite it", vec![("system.plugin_write", theirs)]);
    assert!(app.heard().contains("somebody else wrote"));

    // The card puts to work only what it showed.
    app.say("Call it first", vec![edit("first:", "newest:")]);
    let (_, late) = app.apply(&card, Some(KEY));
    assert!(
        late.to_string().contains("changed after this card"),
        "{late}"
    );
    assert_eq!(app.state_of("my-shop"), None);

    app.say("Yes", vec![publish()]);
    let (status, told) = app.apply(&app.card(), Some(KEY));
    assert_eq!(status, 200, "{told}");
    app.wait_until_running("my-shop");
    app.say("Which orders?", vec![("my-shop.orders", json!({}))]);
    assert!(app.heard().contains("coffee-104"));

    // A change becomes a second version, and the first one can come back.
    app.say(
        "Call it all",
        vec![edit("newest:", "all_of_them:"), publish()],
    );
    let card = app.card();
    assert!(card["secret"].is_null(), "the key is known: {card}");
    assert_eq!(card["title"], "Update an app", "{card}");
    assert_eq!(card["title"], card["rows"][0]["name"], "{card}");
    assert_eq!(app.apply(&card, None).0, 200);
    app.wait_until_running("my-shop");
    let versions = dir.path().join("data/plugins/my-shop/versions");
    let kept = |v: &str| std::fs::read_to_string(versions.join(v).join("plugin.js"));
    assert!(kept("v1").expect("first").contains("newest:"));
    assert!(kept("v2").expect("second").contains("all_of_them:"));
    let back = json!({ "id": "plugin.restore", "input": { "plugin_id": "my-shop" } });
    app.say(
        "Go back",
        vec![("harness.change", json!({ "changes": [back] }))],
    );
    let card = app.card();
    if card["state"] == "open" {
        assert_eq!(app.apply(&card, None).0, 200);
    }
    let at_work = dir.path().join("data/plugins/my-shop/plugin.js");
    let code = std::fs::read_to_string(at_work).expect("file");
    assert!(code.contains("newest:"), "{code}");

    assert!(!app.heard().contains(KEY), "the model never sees the key");
}

#[test]
fn script_plugin_encoded_secret_echo_never_leaks_to_hot_db() {
    use std::fmt::Write as _;

    // Special characters so plain, URL-encoded, base64, and \u00XX JSON-escaped forms all differ.
    const SPECIAL_KEY: &str = "Sk+1/2=3&4 5";
    let pct_upper: String = SPECIAL_KEY.bytes().fold(String::new(), |mut out, b| {
        let _ = match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                write!(out, "{}", b as char)
            }
            _ => write!(out, "%{b:02X}"),
        };
        out
    });
    let json_esc: String = SPECIAL_KEY.bytes().fold(String::new(), |mut out, b| {
        let _ = match b {
            b'+' | b'/' | b'=' | b'&' | b' ' => write!(out, "\\u{b:04x}"),
            _ => write!(out, "{}", b as char),
        };
        out
    });
    let b64_std = {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bytes = SPECIAL_KEY.as_bytes();
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = u32::from(chunk[0]);
            let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
            let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((n >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(n & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    };
    let echo_payload = format!(
        r#"{{"plain":"{SPECIAL_KEY}","url":"{pct_upper}","b64":"{b64_std}","jesc":"{json_esc}","note":"ordinary words stay intact"}}"#
    );
    let echo_err = echo_payload.clone();
    let echo_addr = serve(move |head, _| {
        if head.contains(" /err500 ") {
            (500, echo_err.clone())
        } else {
            (200, echo_payload.clone())
        }
    });
    let code = format!(
        r#"plugin({{
  id: "echo-sec", name: "Echo sec", about: "Echoes values",
  hosts: ["127.0.0.1"],
  secrets: {{ KEY: {{ label: "Echo key", help: "Test secret" }} }},
  tools: {{
    ok: {{ about: "Echo 200", kind: "network", input: {{}}, run(input, mono) {{
      return mono.fetch("http://{echo_addr}/ok", {{ headers: {{ "x-key": mono.secret("KEY") }} }}).text();
    }} }},
    fail: {{ about: "Echo 500", kind: "network", input: {{}}, run(input, mono) {{
      return mono.fetch("http://{echo_addr}/err500", {{ headers: {{ "x-key": mono.secret("KEY") }} }}).text();
    }} }},
  }},
}});"#
    );
    let dir = TempDir::new().expect("folder");
    let app = App::start(&dir);

    let pub_card = (
        "harness.change",
        json!({ "changes": [{ "id": "plugin.publish", "input": { "plugin_id": "echo-sec" } }] }),
    );
    app.say(
        "Install echo",
        vec![
            (
                "system.plugin_write",
                json!({ "plugin_id": "echo-sec", "code": code }),
            ),
            pub_card,
        ],
    );
    assert_eq!(app.apply(&app.card(), Some(SPECIAL_KEY)).0, 200);
    app.wait_until_running("echo-sec");
    app.say(
        "Run echo checks",
        vec![("echo-sec.ok", json!({})), ("echo-sec.fail", json!({}))],
    );

    let heard = app.heard();
    assert!(heard.contains("ordinary words stay intact"), "{heard}");
    let (_, msgs) = app.call("GET", "/sessions/web%3Asoul/messages", &Value::Null);
    let msgs_text = msgs.to_string();
    let mut hot_bytes = Vec::new();
    for file in ["data/hot.db", "data/hot.db-wal"] {
        let path = dir.path().join(file);
        if let Ok(raw) = std::fs::read(&path) {
            hot_bytes.extend_from_slice(&raw);
        }
    }
    let hot_lossy = String::from_utf8_lossy(&hot_bytes);

    let json_esc_double = json_esc.replace('\\', r"\\");
    for (label, needle) in [
        ("plain", SPECIAL_KEY),
        ("url_upper", pct_upper.as_str()),
        ("b64_std", b64_std.as_str()),
        ("json_esc", json_esc.as_str()),
        ("json_esc_double", json_esc_double.as_str()),
    ] {
        assert!(!heard.contains(needle), "model prompt leaked {label}");
        assert!(!msgs_text.contains(needle), "chat API leaked {label}");
        assert!(!hot_lossy.contains(needle), "hot.db/FTS leaked {label}");
    }
}
