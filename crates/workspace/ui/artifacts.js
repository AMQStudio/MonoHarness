(function () {
  "use strict";
  const B = window.MonoBridge;
  const el = B.el;
  const search = document.getElementById("search");
  const refresh = document.getElementById("refresh");
  const detail = document.getElementById("detail");
  const rows = window.MonoRows(document.getElementById("list"));
  let items = [];

  const fail = function (err) { rows.say((err && err.message) || B.t("errorGeneric"), true); };
  const run = function (capability, args) { return B.invoke(capability, args).then(load).catch(fail); };

  function labels() {
    search.placeholder = B.t("searchPlaceholder");
    search.setAttribute("aria-label", B.t("searchPlaceholder"));
    refresh.title = B.t("refresh");
    refresh.setAttribute("aria-label", B.t("refresh"));
  }

  function preview(art, text) {
    const out = { name: art.title || art.id, mime: art.mime_type || "text/plain" };
    if (art.blob_handle) out.handle = art.blob_handle;
    if (typeof text === "string") out.text = text;
    B.preview(out);
  }

  /** The content of an artifact in a field; saving makes a new version. */
  function edit(id) {
    B.invoke("artifact.get", { id: id }).then(function (res) {
      const art = res.artifact || res;
      const area = el("textarea", { className: "field", placeholder: B.t("editHint"), "aria-label": art.title });
      area.value = art.content || "";
      const close = function () { detail.hidden = true; detail.replaceChildren(); };
      detail.replaceChildren(
        el("h2", { className: "title", text: art.title }),
        area,
        el("div", { className: "strip" }, [
          el("button", { type: "button", className: "primary", text: B.t("saveVersion"), onClick: function () { close(); run("artifact.version", { id: art.id, content: area.value }); } }),
          el("button", { type: "button", text: B.t("preview"), onClick: function () { preview(art, area.value); } }),
          el("button", { type: "button", text: B.t("cancel"), onClick: close })
        ])
      );
      detail.hidden = false;
      area.focus();
    }).catch(fail);
  }

  function render() {
    labels();
    const words = search.value.trim().toLowerCase();
    const found = items.filter(function (a) { return (a.title + " " + a.kind).toLowerCase().includes(words); });
    rows.show({
      empty: B.t("emptyArtifacts"),
      rows: found.map(function (art) {
        const label = art.title || art.id;
        const handle = art.blob_handle || "";
        const actions = [{ label: B.t("editContent"), run: function () { edit(art.id); } }];
        if (handle) {
          actions.unshift({ label: B.t("attach"), run: function () { B.insertRef({ label: label, kind: "artifact", value: handle }); } });
          actions.push({ label: B.t("download"), run: function () { B.downloadHandle(handle, label); } });
        }
        actions.push({ label: art.pinned ? B.t("unpin") : B.t("pin"), run: function () { run("artifact.pin", { id: art.id, pinned: !art.pinned }); } });
        return {
          key: art.id, icon: "layers", title: label,
          meta: [String(art.kind || "").toUpperCase(), art.pinned ? B.t("pinned") : ""].filter(Boolean).join(" · "),
          open: function () { if (handle) preview(art); else edit(art.id); },
          actions: actions,
          rename: function (title) { run("artifact.rename", { id: art.id, title: title }); },
          remove: function () { run("artifact.delete", { id: art.id }); }
        };
      })
    });
  }

  function load() {
    const ctx = B.getContext();
    const args = {};
    if (ctx.soul_id) args.soul_id = ctx.soul_id;
    if (ctx.session_place) args.place = ctx.session_place;
    if (items.length === 0) rows.say(B.t("loading"));
    return B.invoke("artifact.list", args).then(function (res) {
      items = (res && Array.isArray(res.artifacts)) ? res.artifacts : [];
      render();
    }).catch(fail);
  }

  refresh.addEventListener("click", load);
  search.addEventListener("input", render);
  B.onContext(load);
  B.onEvent(function (ev) { if (ev.name === "session.deleted" || ev.name.startsWith("artifact.")) load(); });
  labels();
})();
