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
