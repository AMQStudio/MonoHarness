//! One plugin file in one fresh QuickJS context per call: no files, no programs, only the hosts
//! that the owner approved. A key never reaches the script: it holds a mark, and the host puts the
//! value in when a request leaves for an approved host.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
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
/// Maximum bytes kept with `mono.set`.
const MOST_KEPT: usize = 1024 * 1024;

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
    mark: String,
    marked: RefCell<Vec<String>>,
    end: Instant,
}

/// Unique delimiter per call so untrusted text cannot forge a secret placeholder.
fn new_mark() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut hash = Sha256::new();
    for _ in 0..2 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(now_ms());
        hash.update(hasher.finish().to_le_bytes());
    }
    hash.update(SEQ.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    hash.update(std::process::id().to_le_bytes());
    let digest = hash.finalize();
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("\u{E000}{hex}\u{E000}")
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

/// Parses an address that carries no userinfo and goes over a safe line.
pub fn parse_safe_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|e| format!("invalid address: {e}"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("address must not contain userinfo".to_owned());
    }
    if !is_safe_line(&url) {
        return Err("must be an https address".to_owned());
    }
    if url.host_str().is_none() {
        return Err("address has no host".to_owned());
    }
    Ok(url)
}

/// Whether `host` matches one of the approved `hosts` entries (exact or `*.domain`).
pub fn host_allowed(host: &str, hosts: &[String]) -> bool {
    let host = host.to_ascii_lowercase();
    hosts
        .iter()
        .any(|allowed| match allowed.strip_prefix("*.") {
            Some(end) => host
                .strip_suffix(&end.to_ascii_lowercase())
                .is_some_and(|h| h.ends_with('.')),
            None => allowed.eq_ignore_ascii_case(&host),
        })
}

impl Host {
    fn mark(&self, value: String) -> String {
        let mut marked = self.marked.borrow_mut();
        marked.push(value);
        format!("{}{}{}", self.mark, marked.len() - 1, self.mark)
    }

    /// Puts the values in for the marks, transforming each inserted secret with `escape`.
    fn open_with(&self, text: &str, escape: impl Fn(&str) -> String) -> String {
        let marked = self.marked.borrow();
        let parts = text.split(&self.mark).enumerate();
        parts
            .map(|(at, part)| match part.parse::<usize>() {
                Ok(n) if at % 2 == 1 => marked.get(n).map_or_else(String::new, |v| escape(v)),
                _ => part.to_owned(),
            })
            .collect()
    }

    /// Puts the values in for the marks verbatim.
    fn open(&self, text: &str) -> String {
        self.open_with(text, ToOwned::to_owned)
    }

    /// Puts the values in for the marks escaped as JSON string contents.
    fn open_json(&self, text: &str) -> String {
        self.open_with(text, |v| {
            let quoted = serde_json::to_string(v).unwrap_or_else(|_| "\"\"".to_owned());
            quoted[1..quoted.len() - 1].to_owned()
        })
    }

    /// Encodes `[name, value]` pairs as percent-encoded `name=value&...`, opening marks before
    /// encoding so special characters and mark delimiters are preserved safely.
    fn encode_pairs(&self, value: &Value) -> Option<String> {
        let items = value.as_array()?;
        let encoded: Vec<String> = items
            .iter()
            .filter_map(|pair| {
                let name = pair.get(0)?.as_str()?;
                let val = pair.get(1)?.as_str()?;
                Some(format!(
                    "{}={}",
                    percent_encode_utf8(&self.open(name)),
                    percent_encode_utf8(&self.open(val))
                ))
            })
            .collect();
        (!encoded.is_empty()).then(|| encoded.join("&"))
    }

    /// Takes out marked values (and their encoded forms) that a service sent back.
    fn close(&self, text: &str) -> String {
        let marked = self.marked.borrow();
        let refs: Vec<&str> = marked.iter().map(String::as_str).collect();
        monoharness_workspace::waist2_io::redact::redact_encoded(text, &refs, "***")
    }

    fn check(&self, url: &reqwest::Url) -> Result<(), String> {
        let host = url.host_str().unwrap_or_default();
        if !url.username().is_empty() || url.password().is_some() {
            return Err(format!("{host}: address must not contain userinfo"));
        }
        if !is_safe_line(url) {
            return Err(format!("{host}: only https addresses can be reached"));
        }
        if host_allowed(host, &self.rights.hosts) {
            return Ok(());
        }
        let all = self.rights.hosts.join(", ");
        Err(format!("{host} is not in `hosts` of this plugin ({all})"))
    }

    fn fetch(&self, url: &str, options: &str) -> Result<String, String> {
        // A key in the name of the host would be a way out, so the host is checked before, too.
        let parse = |url: &str| {
            reqwest::Url::parse(url).map_err(|e| self.close(&format!("the address: {e}")))
        };
        self.check(&parse(url)?)?;
        let mut url = parse(&self.open(url))?;
        self.check(&url)?;
        let options: Value =
            serde_json::from_str(options).map_err(|e| self.close(&e.to_string()))?;
        if let Some(extra) = self.encode_pairs(&options["query"]) {
            let combined = match url.query() {
                Some(existing) if !existing.is_empty() => format!("{existing}&{extra}"),
                _ => extra,
            };
            url.set_query(Some(&combined));
        }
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
        if let Some(form) = self.encode_pairs(&options["form"]) {
            request = request.body(form);
        } else if options.get("form").is_some_and(Value::is_array) {
            request = request.body(String::new());
        } else if let Some(body) = options["body"].as_str() {
            let opened = if options["json_body"].as_bool() == Some(true) {
                self.open_json(body)
            } else {
                self.open(body)
            };
            request = request.body(opened);
        }
        let answer = request.send().map_err(|e| self.close(&reason(e)))?;
        let status = answer.status().as_u16();
        let headers: Map<String, Value> = (answer.headers().iter())
            .filter_map(|(k, v)| {
                Some((self.close(k.as_str()), json!(self.close(v.to_str().ok()?))))
            })
            .collect();
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(answer, MOST_BODY), &mut body)
            .map_err(|e| self.close(&e.to_string()))?;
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
        let plain = self.open(text);
        let coded = base64::engine::general_purpose::STANDARD.encode(&plain);
        if text.contains(&self.mark) {
            // Mark the plain combined string (e.g. `user:key`) as well so it is redacted too.
            let _ = self.mark(plain);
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

/// Percent-encodes UTF-8 text per RFC 3986 (leaving only unreserved bytes literal).
fn percent_encode_utf8(raw: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(raw.len() * 2);
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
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
        mark: new_mark(),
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
            .map(|out| host.close(&out))
            .catch(&ctx)
            .map_err(|e| host.close(&e.to_string()))
    });
    let text = text.map_err(|e| {
        if Instant::now() > end {
            format!("it took longer than {} seconds", TIME.as_secs())
        } else {
            host.close(&e)
        }
    })?;
    serde_json::from_str(&text).map_err(|e| host.close(&e.to_string()))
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

    #[test]
    fn untrusted_marker_text_cannot_spoof_a_secret_placeholder() {
        let body = format!(
            "mono.secret('KEY'); \
             const spoof = '\\uE0000\\uE000'; \
             const r = mono.fetch('{}/x', {{ method: 'post', body: spoof }}); \
             return [r.text(), mono.base64(spoof)];",
            echo()
        );
        let seen = tool(&body, with_key(true)).expect("an answer");
        let echoed = seen[0].as_str().expect("echoed text");
        assert!(echoed.contains('\u{E000}'), "{echoed}");
        assert!(!echoed.contains("a-very-secret-key"), "{echoed}");
        assert!(!echoed.contains("***"), "{echoed}");
        let encoded = seen[1].as_str().expect("encoded");
        let expected = base64::engine::general_purpose::STANDARD.encode("\u{E000}0\u{E000}");
        assert_eq!(encoded, expected);
    }

    #[test]
    fn parse_safe_url_and_fetch_reject_userinfo() {
        let why =
            parse_safe_url("https://accounts.google.com:443@evil.com/token").expect_err("userinfo");
        assert!(why.contains("userinfo"), "{why}");
        let why = parse_safe_url("not-a-url").expect_err("malformed");
        assert!(why.contains("invalid address"), "{why}");
        let why = parse_safe_url("http://evil.com/token").expect_err("http");
        assert!(why.contains("https"), "{why}");
        let body = "return mono.fetch('https://127.0.0.1:443@127.0.0.1/').text()";
        let why = tool(body, with_key(false)).expect_err("userinfo fetch");
        assert!(why.contains("userinfo"), "{why}");
    }

    /// Serves a fixed status, headers, and body once, and returns the URL.
    fn reply_once(status: u16, headers: Vec<(String, String)>, body: String) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = listener.local_addr().expect("an address");
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("a request");
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let reason = if status == 200 {
                "OK"
            } else {
                "Internal Error"
            };
            let mut head = format!(
                "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\nconnection: close\r\n",
                body.len()
            );
            for (k, v) in headers {
                head.push_str(&format!("{k}: {v}\r\n"));
            }
            head.push_str("\r\n");
            stream.write_all(head.as_bytes()).expect("head");
            stream.write_all(body.as_bytes()).expect("body");
        });
        format!("http://{address}")
    }

    fn pct(raw: &str, all: bool, plus_space: bool, upper: bool) -> String {
        let mut out = String::new();
        for &b in raw.as_bytes() {
            if plus_space && b == b' ' {
                out.push('+');
            } else if !all && (b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
            {
                out.push(b as char);
            } else if upper {
                out.push_str(&format!("%{b:02X}"));
            } else {
                out.push_str(&format!("%{b:02x}"));
            }
        }
        out
    }

    #[test]
    fn redacts_encoded_secrets_in_status_200_and_500_and_keeps_ordinary_words() {
        let key = "a??b+c/d=e&f g";
        let basic_plain = format!("user:{key}");
        let basic_b64 = base64::engine::general_purpose::STANDARD.encode(&basic_plain);
        let variants = [
            key.to_owned(),
            pct(key, false, false, true),
            pct(key, false, false, false),
            pct(key, false, true, true),
            pct(key, false, true, false),
            pct(key, true, false, true),
            pct(key, true, false, false),
            base64::engine::general_purpose::STANDARD.encode(key),
            base64::engine::general_purpose::STANDARD_NO_PAD.encode(key),
            base64::engine::general_purpose::URL_SAFE.encode(key),
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key),
            // Shifted base64 offsets 1 and 2
            base64::engine::general_purpose::STANDARD.encode(format!("X{key}")),
            base64::engine::general_purpose::STANDARD.encode(format!("XX{key}")),
            // Basic auth plain & base64
            basic_plain.clone(),
            basic_b64.clone(),
            // JSON escaped
            serde_json::to_string(key)
                .unwrap()
                .trim_matches('"')
                .replace('/', "\\/"),
        ];
        for status in [200, 500] {
            let body = format!(
                "ok=status word=hello {} ",
                variants
                    .iter()
                    .enumerate()
                    .map(|(i, v)| format!("v{i}=[{v}]"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            let headers = vec![
                ("X-Plain".to_owned(), key.to_owned()),
                ("X-Url".to_owned(), pct(key, false, false, true)),
                (
                    "X-B64".to_owned(),
                    base64::engine::general_purpose::STANDARD.encode(key),
                ),
                ("X-Basic".to_owned(), basic_b64.clone()),
            ];
            let url = reply_once(status, headers, body);
            let js = format!(
                "const b = mono.base64('user:' + mono.secret('KEY')); \
                 const r = mono.fetch('{url}/x', {{ headers: {{ authorization: 'Basic ' + b, 'x-key': mono.secret('KEY') }} }}); \
                 return {{ status: r.status, headers: r.headers.get('x-url'), hdr_b64: r.headers.get('x-b64'), hdr_basic: r.headers.get('x-basic'), body: r.text() }};"
            );
            let rights = Rights {
                hosts: vec!["127.0.0.1".to_owned()],
                may_change: false,
                secrets: vec![("KEY".to_owned(), key.to_owned())],
                ..Rights::default()
            };
            let seen = tool(&js, rights).expect("answer");
            let flat = seen.to_string();
            for (i, v) in variants.iter().enumerate() {
                if i == 11 || i == 12 {
                    // For shifted base64 of a longer string, the shared secret bytes must be gone.
                    assert!(
                        !flat.contains(v),
                        "status {status} leaked v{i} ({v}) in {flat}"
                    );
                } else {
                    assert!(
                        !flat.contains(v),
                        "status {status} leaked v{i} ({v}) in {flat}"
                    );
                }
            }
            assert!(flat.contains("status"), "ordinary word corrupted: {flat}");
            assert!(flat.contains("hello"), "short word corrupted: {flat}");
        }
    }

    #[test]
    fn redacts_six_char_key_and_error_return_paths() {
        let key = "s3cr+t";
        let url_low = pct(key, false, false, false);
        let b64_np = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key);
        let url = reply_once(
            500,
            vec![],
            format!("boom {key} {url_low} {b64_np} plainword"),
        );
        let js = format!(
            "const r = mono.fetch('{url}', {{ headers: {{ 'x-k': mono.secret('KEY') }} }}); \
             throw new Error('failed: ' + r.text());"
        );
        let rights = Rights {
            hosts: vec!["127.0.0.1".to_owned()],
            may_change: false,
            secrets: vec![("KEY".to_owned(), key.to_owned())],
            ..Rights::default()
        };
        let err = tool(&js, rights).expect_err("should throw");
        assert!(!err.contains(key), "{err}");
        assert!(!err.contains(&url_low), "{err}");
        assert!(!err.contains(&b64_np), "{err}");
        assert!(err.contains("plainword"), "{err}");
    }

    #[test]
    fn redacts_unicode_json_escaped_special_key_in_200_500_and_thrown_error() {
        let key = "a+b/c=d&e f\"g\\é";
        let esc_once = key
            .chars()
            .map(|c| {
                if matches!(c, '+' | '/' | '=' | '&' | ' ' | '"' | '\\') || !c.is_ascii() {
                    format!("\\u{:04x}", c as u32)
                } else {
                    c.to_string()
                }
            })
            .collect::<String>();
        let esc_twice = esc_once.replace('\\', "\\\\");
        let esc_thrice = esc_once.replace('\\', "\\\\\\\\");
        let body =
            format!("Laporan penjualan selesai. e1={esc_once} e2={esc_twice} e3={esc_thrice} ok");

        let rights = || Rights {
            hosts: vec!["127.0.0.1".to_owned()],
            may_change: false,
            secrets: vec![("KEY".to_owned(), key.to_owned())],
            ..Rights::default()
        };

        for status in [200, 500] {
            let url = reply_once(status, vec![], body.clone());
            let js = format!(
                "const r = mono.fetch('{url}', {{ headers: {{ 'x-k': mono.secret('KEY') }} }}); \
                 return {{ status: r.status, body: r.text() }};"
            );
            let seen = tool(&js, rights()).expect("answer");
            let body_out = seen["body"].as_str().expect("body string");
            assert_eq!(
                body_out, "Laporan penjualan selesai. e1=*** e2=*** e3=*** ok",
                "status {status} leaked: {body_out}"
            );
            let flat = seen.to_string();
            assert!(
                !flat.contains(&esc_once),
                "status {status} leaked e1: {flat}"
            );
            assert!(
                !flat.contains(&esc_twice),
                "status {status} leaked e2: {flat}"
            );
            assert!(
                !flat.contains(&esc_thrice),
                "status {status} leaked e3: {flat}"
            );
        }

        let url = reply_once(500, vec![], body);
        let js = format!(
            "const r = mono.fetch('{url}', {{ headers: {{ 'x-k': mono.secret('KEY') }} }}); \
             throw new Error('gagal: ' + r.text());"
        );
        let err = tool(&js, rights()).expect_err("should throw");
        assert!(!err.contains(&esc_once), "throw leaked e1: {err}");
        assert!(!err.contains(&esc_twice), "throw leaked e2: {err}");
        assert!(!err.contains(&esc_thrice), "throw leaked e3: {err}");
        assert!(err.contains("Laporan penjualan selesai."), "{err}");
    }

    #[test]
    fn special_characters_in_secret_round_trip_for_json_form_query_and_header() {
        let key = "a\"b\\c/+= é";

        // Capture full raw HTTP request (request line, headers, body) once and return it encoded
        // as hex so redaction does not mask the test's own assertion against what the service saw.
        let capture_once = || {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
            let addr = listener.local_addr().expect("addr");
            let (tx, rx) = std::sync::mpsc::channel::<String>();
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut content_len = None;
                let mut head_end = None;
                loop {
                    let n = stream.read(&mut chunk).expect("read");
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if head_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        head_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        for line in head.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse::<usize>().ok();
                            }
                        }
                    }
                    if let Some(he) = head_end
                        && buf.len() >= he + content_len.unwrap_or(0)
                    {
                        break;
                    }
                }
                let raw = String::from_utf8(buf).expect("valid utf8 request");
                tx.send(raw).expect("send");
                let resp = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
                stream.write_all(resp.as_bytes()).expect("write");
            });
            (format!("http://{addr}"), rx)
        };

        let rights = || Rights {
            hosts: vec!["127.0.0.1".to_owned()],
            may_change: true,
            secrets: vec![("X".to_owned(), key.to_owned())],
            ..Rights::default()
        };

        let split_req = |raw: String| -> (String, String, String) {
            let (head, body) = raw.split_once("\r\n\r\n").expect("http split");
            let first = head.lines().next().unwrap_or_default().to_owned();
            (first, head.to_owned(), body.to_owned())
        };

        // 1. JSON body
        let (url, rx) = capture_once();
        let js = format!(
            "return mono.fetch('{url}/j', {{ method: 'POST', json: {{ key: mono.secret('X') }} }}).status;"
        );
        assert_eq!(tool(&js, rights()), Ok(json!(200)));
        let (_, _, body) = split_req(rx.recv().expect("req"));
        let parsed: Value = serde_json::from_str(&body).expect("valid json body");
        assert_eq!(parsed["key"].as_str(), Some(key), "raw body: {body}");

        // 2. Form body
        let (url, rx) = capture_once();
        let js = format!(
            "return mono.fetch('{url}/f', {{ method: 'POST', form: {{ key: mono.secret('X') }} }}).status;"
        );
        assert_eq!(tool(&js, rights()), Ok(json!(200)));
        let (_, _, body) = split_req(rx.recv().expect("req"));
        let form_pairs: Vec<(String, String)> =
            reqwest::Url::parse(&format!("http://x/?{body}"))
                .expect("parse form")
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
        assert_eq!(form_pairs, vec![("key".to_owned(), key.to_owned())], "raw form: {body}");

        // 3. Query string (with an existing query parameter too)
        let (url, rx) = capture_once();
        let js = format!(
            "return mono.fetch('{url}/q?keep=1', {{ query: {{ key: mono.secret('X') }} }}).status;"
        );
        assert_eq!(tool(&js, rights()), Ok(json!(200)));
        let (first_line, _, _) = split_req(rx.recv().expect("req"));
        let target = first_line.split_whitespace().nth(1).expect("target");
        let q_pairs: Vec<(String, String)> =
            reqwest::Url::parse(&format!("http://x{target}"))
                .expect("parse query")
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
        assert_eq!(
            q_pairs,
            vec![
                ("keep".to_owned(), "1".to_owned()),
                ("key".to_owned(), key.to_owned()),
            ],
            "raw target: {target}"
        );

        // 4. Header (kept raw as provided)
        let (url, rx) = capture_once();
        let js = format!(
            "return mono.fetch('{url}/h', {{ headers: {{ 'x-key': mono.secret('X') }} }}).status;"
        );
        assert_eq!(tool(&js, rights()), Ok(json!(200)));
        let (_, head, _) = split_req(rx.recv().expect("req"));
        let hdr_val = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case("x-key").then(|| v.trim().to_owned())
            })
            .expect("x-key header");
        assert_eq!(hdr_val, key, "raw header: {head}");

        // 5. Raw body written as plugin's own text stays verbatim
        let (url, rx) = capture_once();
        let js = format!(
            "return mono.fetch('{url}/r', {{ method: 'POST', headers: {{ 'content-type': 'text/plain' }}, body: 'raw=' + mono.secret('X') }}).status;"
        );
        assert_eq!(tool(&js, rights()), Ok(json!(200)));
        let (_, _, body) = split_req(rx.recv().expect("req"));
        assert_eq!(body, format!("raw={key}"));
    }
}
