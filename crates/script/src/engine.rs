//! One plugin file in one fresh QuickJS context per call: no files, no programs, only the hosts
//! that the owner approved. A key never reaches the script: it holds a mark, and the host puts the
//! value in when a request leaves for an approved host.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use rquickjs::{CatchResultExt, Context, Ctx, Exception, Function, Object, Promise, Runtime};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

const PRELUDE: &str = include_str!("prelude.js");
/// Memory of one call.
const MEMORY: usize = 64 * 1024 * 1024;
/// Time of one call, the answers of services included.
const TIME: Duration = Duration::from_secs(25);
/// More of an answer is not read.
const MOST_BODY: u64 = 2 * 1024 * 1024;
/// What a plugin keeps with `mono.set`.
const MOST_KEPT: usize = 1024 * 1024;
/// Stands on both sides of the number of a key. No service sends it.
const MARK: char = '\u{E000}';

/// What a script may do, and where its things are.
#[derive(Default)]
pub struct Rights {
    pub hosts: Vec<String>,
    /// Whether it may send anything but questions.
    pub may_change: bool,
    /// Names the script knows, with their values.
    pub secrets: Vec<(String, String)>,
    /// The file with what it keeps.
    pub store: PathBuf,
}

struct Host {
    rights: Rights,
    marked: RefCell<Vec<String>>,
    end: Instant,
}

/// Seconds since 1970.
pub fn now_secs() -> u64 {
    now_ms() / 1000
}

pub fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn hmac_sha256(key: &[u8], text: &[u8]) -> String {
    let mut block = [0u8; 64];
    if key.len() > block.len() {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let pad = |with: u8| block.map(|b| b ^ with);
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(text);
    let outer = Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner.finalize());
    let hex = outer.finalize();
    hex.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `url` goes over a safe line: https, or a service on this very computer.
pub fn is_safe_line(url: &reqwest::Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let is_here = host == "127.0.0.1" || host.ends_with(".localhost");
    url.scheme() == "https" || (url.scheme() == "http" && is_here)
}

impl Host {
    fn mark(&self, value: String) -> String {
        let mut marked = self.marked.borrow_mut();
        marked.push(value);
        format!("{MARK}{}{MARK}", marked.len() - 1)
    }

    /// Puts the values in for the marks.
    fn open(&self, text: &str) -> String {
        let marked = self.marked.borrow();
        let parts = text.split(MARK).enumerate();
        parts
            .map(|(at, part)| match part.parse::<usize>() {
                Ok(n) if at % 2 == 1 => marked.get(n).cloned().unwrap_or_default(),
                _ => part.to_owned(),
            })
            .collect()
    }

    /// Takes out values that a service sent back.
    fn close(&self, text: &str) -> String {
        let marked = self.marked.borrow();
        let long = marked.iter().filter(|value| value.len() >= 6);
        long.fold(text.to_owned(), |text, value| text.replace(value, "***"))
    }

    fn check(&self, url: &reqwest::Url) -> Result<(), String> {
        let host = url.host_str().unwrap_or_default();
        if !is_safe_line(url) {
            return Err(format!("{host}: only https addresses can be reached"));
        }
        let fits = |allowed: &String| match allowed.strip_prefix("*.") {
            Some(end) => host.strip_suffix(end).is_some_and(|h| h.ends_with('.')),
            None => allowed == host,
        };
        if self.rights.hosts.iter().any(fits) {
            return Ok(());
        }
        let all = self.rights.hosts.join(", ");
        Err(format!("{host} is not in `hosts` of this plugin ({all})"))
    }

    fn fetch(&self, url: &str, options: &str) -> Result<String, String> {
        // A key in the name of the host would be a way out, so the host is checked before, too.
        let parse = |url: &str| reqwest::Url::parse(url).map_err(|e| format!("the address: {e}"));
        self.check(&parse(url)?)?;
        let url = parse(&self.open(url))?;
        self.check(&url)?;
        let options: Value = serde_json::from_str(options).map_err(|e| e.to_string())?;
        let method = options["method"].as_str().unwrap_or("GET");
        if !matches!(method, "GET" | "HEAD") && !self.rights.may_change {
            return Err(format!(
                "{method} may change something: only a tool with kind: \"write\" may send it"
            ));
        }
        let left = self.end.saturating_duration_since(Instant::now());
        let client = client(left)?;
        let method = method.parse().map_err(|_| "unknown method".to_owned())?;
        let mut request = client.request(method, url);
        for (name, value) in options["headers"].as_object().into_iter().flatten() {
            request = request.header(name, self.open(value.as_str().unwrap_or_default()));
        }
        if let Some(body) = options["body"].as_str() {
            request = request.body(self.open(body));
        }
        let answer = request.send().map_err(|e| self.close(&reason(e)))?;
        let status = answer.status().as_u16();
        let headers: Map<String, Value> = (answer.headers().iter())
            .filter_map(|(k, v)| Some((k.as_str().to_owned(), json!(self.close(v.to_str().ok()?)))))
            .collect();
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(answer, MOST_BODY), &mut body)
            .map_err(|e| e.to_string())?;
        let body = self.close(&String::from_utf8_lossy(&body));
        Ok(json!({ "status": status, "headers": headers, "body": body }).to_string())
    }

    fn secret(&self, name: &str) -> Result<String, String> {
        match self.rights.secrets.iter().find(|(n, _)| n == name) {
            Some((_, value)) if !value.is_empty() => Ok(self.mark(value.clone())),
            Some(_) => Err(format!("the owner has not given {name} yet")),
            None => Err(format!("{name} is not in `secrets` of this plugin")),
        }
    }

    fn base64(&self, text: &str) -> String {
        let coded = base64::engine::general_purpose::STANDARD.encode(self.open(text));
        if text.contains(MARK) {
            self.mark(coded)
        } else {
            coded
        }
    }

    fn kept(&self) -> Map<String, Value> {
        let text = std::fs::read_to_string(&self.rights.store).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    fn keep(&self, key: String, value: &str) -> Result<(), String> {
        let mut kept = self.kept();
        kept.insert(key, serde_json::from_str(value).unwrap_or(Value::Null));
        let text = Value::Object(kept).to_string();
        if text.len() > MOST_KEPT {
            return Err("a plugin can keep at most 1 MB".to_owned());
        }
        let new = self.rights.store.with_extension("new");
        std::fs::write(&new, text)
            .and_then(|()| std::fs::rename(&new, &self.rights.store))
            .map_err(|e| format!("this was not kept: {e}"))
    }
}

/// A client that follows no redirect, since one could lead to another host.
pub fn client(timeout: Duration) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("monoharness-plugin")
        .build()
        .map_err(|e| e.to_string())
}

/// Why a request failed, without its address, which can hold a key.
fn reason(e: reqwest::Error) -> String {
    let e = e.without_url();
    let deepest = std::iter::successors(std::error::Error::source(&e), |e| e.source()).last();
    deepest.map_or_else(|| e.to_string(), |inner| format!("{e}: {inner}"))
}

/// Gives the script the functions of `host`; what fails there is thrown as an error.
fn install<'js>(ctx: &Ctx<'js>, host: &Rc<Host>) -> rquickjs::Result<()> {
    fn thrown<'js, T>(ctx: &Ctx<'js>, result: Result<T, String>) -> rquickjs::Result<T> {
        result.map_err(|e| Exception::throw_message(ctx, &e))
    }
    let o = Object::new(ctx.clone())?;
    let h = host.clone();
    let fetch =
        move |ctx: Ctx<'js>, url: String, options: String| thrown(&ctx, h.fetch(&url, &options));
    o.set("fetch", Function::new(ctx.clone(), fetch)?)?;
    let h = host.clone();
    let secret = move |ctx: Ctx<'js>, name: String| thrown(&ctx, h.secret(&name));
    o.set("secret", Function::new(ctx.clone(), secret)?)?;
    let h = host.clone();
    let hmac = move |key: String, text: String| {
        hmac_sha256(h.open(&key).as_bytes(), h.open(&text).as_bytes())
    };
    o.set("hmac", Function::new(ctx.clone(), hmac)?)?;
    let h = host.clone();
    let base64 = move |text: String| h.base64(&text);
    o.set("base64", Function::new(ctx.clone(), base64)?)?;
    let h = host.clone();
    let get = move |key: String| h.kept().get(&key).map(Value::to_string);
    o.set("get", Function::new(ctx.clone(), get)?)?;
    let h = host.clone();
    let set = move |ctx: Ctx<'js>, key: String, value: String| thrown(&ctx, h.keep(key, &value));
    o.set("set", Function::new(ctx.clone(), set)?)?;
    #[allow(clippy::cast_precision_loss)]
    let now = || now_ms() as f64;
    o.set("now", Function::new(ctx.clone(), now)?)?;
    let h = host.clone();
    let log = move |text: String| eprintln!("{}", h.close(&text));
    o.set("log", Function::new(ctx.clone(), log)?)?;
    ctx.globals().set("__host", o)
}

/// What the file says about itself. It runs without rights.
pub fn describe(file: &Path) -> Result<Value, String> {
    run(file, Rights::default(), |ctx| {
        let describe: Function = ctx.globals().get("__describe")?;
        describe.call::<_, String>(())
    })
}

/// Runs the tool `name` with `input`.
pub fn call(file: &Path, rights: Rights, name: &str, input: &Value) -> Result<Value, String> {
    run(file, rights, |ctx| {
        let call: Function = ctx.globals().get("__call")?;
        let promise: Promise = call.call((name, input.to_string()))?;
        promise.finish::<String>()
    })
}

fn run(
    file: &Path,
    rights: Rights,
    then: impl FnOnce(&Ctx<'_>) -> rquickjs::Result<String>,
) -> Result<Value, String> {
    let code = std::fs::read_to_string(file).map_err(|e| format!("plugin.js: {e}"))?;
    let end = Instant::now() + TIME;
    let host = Rc::new(Host {
        rights,
        marked: RefCell::default(),
        end,
    });
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(MEMORY);
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > end)));
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    let text = context.with(|ctx| {
        let mut options = rquickjs::context::EvalOptions::default();
        options.filename = Some("plugin.js".to_owned());
        install(&ctx, &host)
            .and_then(|()| ctx.eval::<(), _>(PRELUDE))
            .and_then(|()| ctx.eval_with_options::<(), _>(code, options))
            .and_then(|()| then(&ctx))
            .catch(&ctx)
            .map_err(|e| host.close(&e.to_string()))
    });
    let text = text.map_err(|e| {
        if Instant::now() > end {
            format!("it took longer than {} seconds", TIME.as_secs())
        } else {
            e
        }
    })?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};

    use super::*;

    /// Answers one request with the request itself, and gives the address.
    fn echo() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = listener.local_addr().expect("an address");
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("a request");
            let mut asked = [0u8; 4096];
            let n = stream.read(&mut asked).expect("its text");
            let head =
                format!("HTTP/1.1 200 OK\r\ncontent-length: {n}\r\nconnection: close\r\n\r\n");
            stream.write_all(head.as_bytes()).expect("the head");
            stream.write_all(&asked[..n]).expect("the body");
        });
        format!("http://{address}")
    }

    fn tool(body: &str, rights: Rights) -> Result<Value, String> {
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("plugin.js");
        let code = format!("plugin({{ tools: {{ t: {{ run(input, mono) {{ {body} }} }} }} }})");
        std::fs::write(&file, code).expect("the file");
        let store = dir.path().join("store.json");
        call(&file, Rights { store, ..rights }, "t", &json!({}))
    }

    fn with_key(may_change: bool) -> Rights {
        Rights {
            hosts: vec!["127.0.0.1".to_owned()],
            may_change,
            secrets: vec![("KEY".to_owned(), "a-very-secret-key".to_owned())],
            ..Rights::default()
        }
    }

    #[test]
    fn signs_like_everybody_else() {
        // RFC 4231, test case 2.
        assert_eq!(
            hmac_sha256(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn a_key_reaches_the_service_and_never_the_script() {
        let body = format!(
            "const r = mono.fetch('{}/x', {{ headers: {{ 'x-key': mono.secret('KEY') }} }}); \
             return [r.text(), String(mono.secret('KEY'))];",
            echo()
        );
        let seen = tool(&body, with_key(false)).expect("an answer");
        assert!(seen[0].as_str().is_some_and(|t| t.contains("x-key: ***")));
        assert!(!seen.to_string().contains("a-very-secret-key"));
    }

    #[test]
    fn only_approved_hosts_are_reached_and_only_by_https() {
        let at = |url: &str| {
            tool(
                &format!("return mono.fetch('{url}').text()"),
                with_key(true),
            )
        };
        let why = at("https://elsewhere.example/").expect_err("another host");
        assert!(why.contains("elsewhere.example is not in `hosts`"), "{why}");
        let why = at("http://elsewhere.example/").expect_err("an open line");
        assert!(why.contains("only https"), "{why}");
        let smuggled = "return mono.fetch('https://' + mono.secret('KEY') + '.example/').text()";
        assert!(tool(smuggled, with_key(true)).is_err());
    }

    #[test]
    fn a_tool_that_only_reads_sends_nothing_but_questions() {
        let body = "return mono.fetch('http://127.0.0.1:1/', { method: 'post', json: {} }).status";
        let why = tool(body, with_key(false)).expect_err("a change");
        assert!(why.contains("only a tool with kind: \"write\""), "{why}");
        let why = tool(body, with_key(true)).expect_err("nobody listens there");
        assert!(!why.contains("kind"), "{why}");
    }

    #[test]
    fn a_script_has_no_files_programs_or_modules() {
        let body = "return ['require', 'process', 'std', 'os', '__host', 'XMLHttpRequest'] \
                    .filter((n) => typeof globalThis[n] !== 'undefined')";
        assert_eq!(tool(body, Rights::default()), Ok(json!([])));
    }

    #[test]
    fn what_a_plugin_keeps_is_there_the_next_time() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("plugin.js");
        let code = "plugin({ tools: { t: { run(_, mono) { \
                    mono.set('n', (mono.get('n') ?? 0) + 1); return mono.get('n'); } } } })";
        std::fs::write(&file, code).expect("the file");
        let again = || {
            let store = dir.path().join("store.json");
            let rights = Rights {
                store,
                ..Rights::default()
            };
            call(&file, rights, "t", &json!({}))
        };
        assert_eq!((again(), again()), (Ok(json!(1)), Ok(json!(2))));
    }

    #[test]
    fn too_much_memory_ends_the_call_and_not_the_process() {
        let body = "const all = []; while (true) all.push('x'.repeat(1 << 20) + all.length);";
        assert!(tool(body, Rights::default()).is_err());
    }
}
