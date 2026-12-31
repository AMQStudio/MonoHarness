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
  const pairs = (fields) =>
    Object.entries(fields)
      .filter(([, value]) => value !== undefined && value !== null)
      .map(([name, value]) => [String(name), String(value)]);
  const mono = {
    fetch(url, options = {}) {
      const headers = {};
      for (const [name, value] of Object.entries(options.headers ?? {})) {
        headers[name.toLowerCase()] = String(value);
      }
      const to = String(url);
      const query = options.query ? pairs(options.query) : undefined;
      let body = options.body;
      let form;
      let jsonBody = false;
      let type = "application/json";
      if (options.form) {
        form = pairs(options.form);
        body = undefined;
        type = "application/x-www-form-urlencoded";
      } else if (options.json !== undefined) {
        body = stringify(options.json);
        jsonBody = true;
      }
      if (body !== undefined && typeof body !== "string") {
        body = stringify(body);
        jsonBody = true;
      }
      if (body !== undefined || form !== undefined) headers["content-type"] ??= type;
      const method = String(options.method ?? "GET").toUpperCase();
      return answer(
        parse(host.fetch(to, stringify({ method, headers, query, form, body, json_body: jsonBody }))),
      );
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
