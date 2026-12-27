// What a plugin sees. `__host` is taken away before the plugin is read.
((host) => {
  const { stringify, parse } = JSON;
  const answer = (r) => ({
    ok: r.status >= 200 && r.status < 300,
    status: r.status,
    headers: { get: (name) => r.headers[String(name).toLowerCase()] ?? null },
    text: () => r.body,
    json: () => parse(r.body),
  });
  const words = (all) => all.map((x) => (typeof x === "string" ? x : stringify(x))).join(" ");
  const query = (fields) =>
    Object.entries(fields)
      .filter(([, value]) => value !== undefined && value !== null)
      .map(([name, value]) => `${encodeURIComponent(name)}=${encodeURIComponent(value)}`)
      .join("&");
  const mono = {
    fetch(url, options = {}) {
      const headers = {};
      for (const [name, value] of Object.entries(options.headers ?? {})) {
        headers[name.toLowerCase()] = String(value);
      }
      let to = String(url);
      if (options.query) to += (to.includes("?") ? "&" : "?") + query(options.query);
      let body = options.body;
      let type = "application/json";
      if (options.form) {
        body = query(options.form);
        type = "application/x-www-form-urlencoded";
      } else if (options.json !== undefined) {
        body = stringify(options.json);
      }
      if (body !== undefined && typeof body !== "string") body = stringify(body);
      if (body !== undefined) headers["content-type"] ??= type;
      const method = String(options.method ?? "GET").toUpperCase();
      return answer(parse(host.fetch(to, stringify({ method, headers, body }))));
    },
    secret: (name) => host.secret(String(name)),
    hmacSha256: (key, text) => host.hmac(String(key), String(text)),
    base64: (text) => host.base64(String(text)),
    get: (key) => {
      const value = host.get(String(key));
      return value === null || value === undefined ? undefined : parse(value);
    },
    set: (key, value) => host.set(String(key), stringify(value ?? null)),
    now: () => host.now(),
  };
  let plugin;
  globalThis.plugin = (described) => {
    plugin = described;
  };
  const log = (...all) => host.log(words(all));
  globalThis.console = { log, info: log, warn: log, error: log };
  globalThis.fetch = mono.fetch;
  // The description without its functions, as the installer reads it.
  globalThis.__describe = () => {
    if (!plugin || typeof plugin !== "object") throw new Error("the file must call plugin({...}) once");
    const described = parse(stringify(plugin));
    described.runs = Object.entries(plugin.tools ?? {})
      .filter(([, tool]) => typeof tool?.run === "function")
      .map(([name]) => name);
    return stringify(described);
  };
  globalThis.__call = async (name, input) =>
    stringify((await plugin.tools[name].run(parse(input), mono)) ?? null);
})(__host);
delete globalThis.__host;
