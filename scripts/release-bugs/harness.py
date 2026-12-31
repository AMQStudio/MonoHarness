"""Isolated MonoHarness runner for cross-binary release-bug tests (stdlib only)."""
from __future__ import annotations
import atexit, http.cookiejar, json, os, shutil, signal, socket, sqlite3, subprocess, tempfile, threading, time, tomllib, urllib.error, urllib.request
from pathlib import Path

_LIVE: list["Home"] = []
_LOCK = threading.Lock()
atexit.register(lambda: [h.close() for h in list(_LIVE)])


def find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def wait_until(pred, timeout: float, what: str, interval: float = 0.05):
    end = time.monotonic() + timeout
    err = None
    while time.monotonic() < end:
        try:
            v = pred()
            if v:
                return v
        except Exception as e:
            err = e
        threading.Event().wait(interval)
    raise TimeoutError(f"timed out after {timeout:.1f}s waiting for {what}" + (f" ({err})" if err else ""))


def stop_proc(proc: subprocess.Popen | None, sig: int = signal.SIGTERM, timeout: float = 10.0) -> dict:
    if proc is None or proc.poll() is not None:
        return {"exit_code": None if proc is None else proc.returncode, "stop_ms": 0.0, "timed_out": False}
    t0 = time.monotonic()
    try:
        proc.send_signal(sig)
    except ProcessLookupError:
        return {"exit_code": proc.returncode, "stop_ms": 0.0, "timed_out": False}
    timed_out = False
    try:
        proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        proc.kill()
        proc.wait(timeout=5.0)
    return {"exit_code": proc.returncode, "stop_ms": round((time.monotonic() - t0) * 1000.0, 1), "timed_out": timed_out}


def list_child_pids(parent_pid: int) -> list[int]:
    out: list[int] = []
    proc_dir = Path("/proc")
    if not proc_dir.is_dir():
        return out
    for e in proc_dir.iterdir():
        if not e.name.isdigit():
            continue
        try:
            raw = (e / "stat").read_text("utf-8", "ignore")
            fields = raw[raw.rfind(")") + 2 :].split()
            if len(fields) >= 2 and int(fields[1]) == parent_pid:
                out.append(int(e.name))
        except (OSError, ValueError):
            pass
    return out


def cmdline_of(pid: int) -> str:
    try:
        return Path(f"/proc/{pid}/cmdline").read_bytes().replace(b"\x00", b" ").decode("utf-8", "replace")
    except OSError:
        return ""


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


def _parse_json(raw: str):
    try:
        return json.loads(raw)
    except ValueError:
        return raw


class Home:
    def __init__(self, bin_path: str, llm_base_url: str, *, name: str = "rbug", language: str = "id", extra_toml: str = "", plugins_toml: str = "", extra_env: dict[str, str] | None = None, secrets_toml: str = "", model_name: str = "standin", reasoning_effort: str | None = None, nested_reasoning: bool = False, extra_model_toml: str = "") -> None:
        self.bin_path, self.llm_base_url, self.language = bin_path, llm_base_url, language
        self.model_name = model_name
        self.reasoning_effort = reasoning_effort
        self.extra_env = dict(extra_env or {})
        self.root = Path(tempfile.mkdtemp(prefix=f"mono-rbug-{name}-"))
        self.cfg_dir = self.root / ".config" / "monoharness"
        self.data_dir = self.root / ".local" / "share" / "monoharness"
        self.cache_dir = self.root / ".cache"
        for d in (self.cfg_dir, self.data_dir, self.cache_dir):
            d.mkdir(parents=True, exist_ok=True)
        self.cfg_path = self.cfg_dir / "monoharness.toml"
        self.models_path = self.cfg_dir / "models.toml"
        self.secrets_path = self.cfg_dir / "secrets.toml"
        self.log_path = self.root / "web.log"
        self.port = find_free_port()
        self.base = f"http://127.0.0.1:{self.port}"
        self.proc: subprocess.Popen | None = None
        self._log_fh = None
        self.jar = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.jar))
        self.csrf = ""
        self._closed = False
        nested_str = "true" if nested_reasoning else "false"
        self.models_path.write_text(f"""schema = 1
[providers.local]
dialect = "openai_chat"
base_url = "{llm_base_url}"
keyless = true
nested_reasoning = {nested_str}
response_format = false
named_tool_choice = false
parallel_tool_calls = false
retry = {{ max_retries = 0, backoff_base_ms = 100, honor_x_should_retry = false, honor_retry_after = false }}
[models.local-default]
display_name = "Stand-in"
routes = [{{ provider = "local", model = "{model_name}" }}]
{extra_model_toml}
""", "utf-8")
        self.write_config(extra_toml, plugins_toml)
        if secrets_toml:
            self.secrets_path.write_text(secrets_toml, "utf-8")
            os.chmod(self.secrets_path, 0o600)
        with _LOCK:
            _LIVE.append(self)

    def write_config(self, extra_toml: str = "", plugins_toml: str = "") -> None:
        effort_line = f'reasoning_effort = "{self.reasoning_effort}"\n' if self.reasoning_effort else ""
        self.cfg_path.write_text(f"""version = 1
data_dir = "{self.data_dir.as_posix()}"
[registry]
path = "models.toml"
[model]
alias = "local-default"
{effort_line}[soul]
name = "Mono"
language = "{self.language}"
timezone = "Asia/Jakarta"
{extra_toml}
{plugins_toml}
""", "utf-8")

    def start(self, *, register: bool = False, timeout: float = 20.0, wait_auth: bool = True) -> None:
        if self.proc is not None and self.proc.poll() is None:
            return
        env = os.environ.copy()
        env.update({"HOME": str(self.root), "XDG_CONFIG_HOME": str(self.root / ".config"), "XDG_DATA_HOME": str(self.root / ".local" / "share"), "XDG_CACHE_HOME": str(self.cache_dir)})
        env.update(self.extra_env)
        self._log_fh = open(self.log_path, "ab")
        self.proc = subprocess.Popen([self.bin_path, "--config", str(self.cfg_path), "web", "--no-open", "--port", str(self.port)], env=env, stdout=self._log_fh, stderr=subprocess.STDOUT)
        if not wait_auth:
            return
        wait_until(lambda: self._check_ready(), timeout, f"monoharness web on {self.base}")
        self._sign_in(register=register)

    def _check_ready(self) -> bool:
        if self.proc is not None and self.proc.poll() is not None:
            raise RuntimeError(f"monoharness exited early ({self.proc.returncode}):\n{self.log_text()[-2000:]}")
        return self.api("GET", "/api/auth/state")[0] == 200

    def _sign_in(self, *, register: bool) -> None:
        boot_url = wait_until(self._boot_url, 10.0, "boot url")
        self.opener.open(boot_url, timeout=10.0).read()
        _, state = self.api("GET", "/api/auth/state")
        if not state.get("registered"):
            if not register:
                raise RuntimeError("home unregistered")
            st, body = self.api("POST", "/api/auth/register", {"username": "owner", "password": "ReleaseBugPass2026!"})
            if st != 200:
                raise RuntimeError(f"register failed: {st} {body}")
            self.csrf = str(body.get("csrf_token") or "")
        elif not state.get("authenticated"):
            st, body = self.api("POST", "/api/auth/login", {"username": "owner", "password": "ReleaseBugPass2026!"})
            if st != 200:
                raise RuntimeError(f"login failed: {st} {body}")
            self.csrf = str(body.get("csrf_token") or "")
        else:
            self.csrf = str(state.get("csrf_token") or "")

    def _boot_url(self) -> str:
        text = self.log_text()
        marker = f"http://127.0.0.1:{self.port}/auth/boot?t="
        idx = text.rfind(marker)
        if idx < 0:
            return ""
        tail = text[idx:]
        end = min((tail.find(c) for c in (" ", "\n", "\r", "\t", '"', "'") if tail.find(c) >= 0), default=len(tail))
        return tail[:end]

    def api(self, method: str, path: str, data=None, timeout: float = 15.0):
        body = json.dumps(data).encode("utf-8") if data is not None else None
        headers = {"Host": f"127.0.0.1:{self.port}"}
        if body is not None:
            headers.update({"Content-Type": "application/json", "Origin": self.base})
        if self.csrf:
            headers["X-Mono-Csrf"] = self.csrf
        req = urllib.request.Request(f"{self.base}{path}", data=body, headers=headers, method=method)
        try:
            with self.opener.open(req, timeout=timeout) as r:
                return r.status, _parse_json(r.read().decode("utf-8", "replace"))
        except urllib.error.HTTPError as e:
            return e.code, _parse_json(e.read().decode("utf-8", "replace"))
        except OSError as e:
            return 0, str(e)

    def stop(self, sig: int = signal.SIGTERM, timeout: float = 10.0) -> dict:
        res = stop_proc(self.proc, sig=sig, timeout=timeout)
        self.proc = None
        if self._log_fh is not None:
            self._log_fh.close()
            self._log_fh = None
        return res

    def owner_accounts(self) -> list[dict]:
        data = tomllib.loads(self.read_toml()) if self.cfg_path.exists() else {}
        for person in data.get("person", []):
            if person.get("owner") is True:
                return list(person.get("accounts", []))
        return []

    def read_toml(self) -> str:
        return self.cfg_path.read_text("utf-8") if self.cfg_path.exists() else ""

    def log_text(self) -> str:
        return self.log_path.read_text("utf-8", "replace") if self.log_path.exists() else ""

    def hot_db_path(self) -> Path:
        return self.data_dir / "hot.db"

    def pending_weigh_path(self) -> Path:
        return self.data_dir / "pending_weigh.json"

    def read_events(self, limit: int = 500) -> list[dict]:
        db = self.hot_db_path()
        if not db.exists():
            return []
        con = sqlite3.connect(f"file:{db.as_posix()}?mode=ro", uri=True, timeout=5.0)
        try:
            rows = con.execute("SELECT seq, kind_name, actor, place, raw_bytes FROM events ORDER BY seq DESC LIMIT ?", (limit,)).fetchall()
            return [{"seq": s, "kind": k, "actor": a, "place": p, "raw": (b.decode("utf-8", "replace") if isinstance(b, bytes) else str(b or ""))} for s, k, a, p, b in reversed(rows)]
        finally:
            con.close()

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        try:
            if self.proc is not None:
                kids = list_child_pids(self.proc.pid)
                self.stop(signal.SIGTERM, 5.0)
                for pid in kids:
                    if pid_alive(pid):
                        try:
                            os.kill(pid, signal.SIGKILL)
                        except OSError:
                            pass
        finally:
            shutil.rmtree(self.root, ignore_errors=True)
            with _LOCK:
                if self in _LIVE:
                    _LIVE.remove(self)
