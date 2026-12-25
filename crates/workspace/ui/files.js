(function () {
  "use strict";
  const B = window.MonoBridge;
  const el = B.el;
  const crumbs = document.getElementById("crumbs");
  const mkdir = document.getElementById("mkdir");
  const refresh = document.getElementById("refresh");
  const rows = window.MonoRows(document.getElementById("list"));
  let path = "";
  let entries = [];
  let adding = false;

  const fail = function (err) { rows.say((err && err.message) || B.t("errorGeneric"), true); };
  const run = function (capability, args) { return B.invoke(capability, args).then(load).catch(fail); };
  const inside = function (name) { return path ? path + "/" + name : name; };
  const go = function (next) { path = next; adding = false; return load(); };

  function labels() {
    [[mkdir, "newFolder"], [refresh, "refresh"]].forEach(function (x) { x[0].title = B.t(x[1]); x[0].setAttribute("aria-label", B.t(x[1])); });
    const parts = path.split("/").filter(Boolean);
    const nodes = [el("button", { type: "button", text: (B.getContext().context || {}).label || B.t("root"), onClick: function () { go(""); } })];
    parts.forEach(function (part, i) {
      nodes.push(B.icon("chevron"));
      nodes.push(el("button", { type: "button", text: part, onClick: function () { go(parts.slice(0, i + 1).join("/")); } }));
    });
    crumbs.replaceChildren.apply(crumbs, nodes);
  }

  function render() {
    labels();
    rows.show({
      empty: B.t("emptyFiles"),
      adding: adding ? {
        label: B.t("folderNamePrompt"),
        save: function (name) { adding = false; run("workspace.mkdir", { path: inside(name) }); },
        cancel: function () { adding = false; render(); mkdir.focus(); }
      } : null,
      rows: entries.map(function (entry) {
        const name = entry.name || entry.path || "";
        const at = entry.path || inside(name);
        const dir = entry.kind === "dir" || entry.is_dir === true;
        const handle = dir ? "" : entry.blob_handle || "";
        return {
          key: at, icon: dir ? "folder" : "file", title: name,
          meta: dir ? B.t("folder") : [B.kindOf(entry.mime, name), B.formatBytes(entry.size_bytes || entry.size)].filter(Boolean).join(" · "),
          open: dir ? function () { go(at); } : handle ? function () { B.preview({ name: name, mime: entry.mime || "application/octet-stream", handle: handle }); } : null,
          actions: handle ? [
            { label: B.t("attach"), run: function () { B.insertRef({ label: name, kind: "file", value: handle }); } },
            { label: B.t("download"), run: function () { B.downloadHandle(handle, name); } }
          ] : [],
          rename: function (next) { run("workspace.rename", { from: at, to: inside(next) }); },
          remove: function () { run("workspace.delete", { path: at, recursive: dir }); }
        };
      })
    });
  }

  function load() {
    return B.invoke("workspace.list_dir", { path: path }).then(function (res) {
      entries = (res && Array.isArray(res.entries)) ? res.entries : [];
      render();
    }).catch(fail);
  }

  mkdir.addEventListener("click", function () { adding = true; render(); });
  refresh.addEventListener("click", load);
  B.onContext(load);
  labels();
})();
