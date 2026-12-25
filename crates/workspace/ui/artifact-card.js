(function () {
  "use strict";
  const B = window.MonoBridge;
  const el = B.el;
  const root = document.getElementById("root");

  function render(part) {
    if (!part || typeof part !== "object") { root.replaceChildren(); return; }
    const title = part.title || part.name || part.artifact_id || part.id || "";
    const name = part.name || title;
    const mime = part.mime || part.mime_type || "application/octet-stream";
    const handle = part.blob_handle || "";
    const open = function () {
      const preview = { name: name, mime: mime };
      if (handle) preview.handle = handle;
      if (typeof part.text === "string") preview.text = part.text;
      B.preview(preview);
    };
    const quiet = function (label, icon, onClick) { return el("button", { type: "button", className: "quiet", icon: icon, title: label, "aria-label": label, onClick: onClick }); };
    root.replaceChildren(el("div", { className: "line card" }, [
      el("button", { type: "button", className: "main", title: B.t("preview"), onClick: open }, [
        el("span", { className: "tile", icon: "layers" }),
        el("span", { className: "words" }, [
          el("span", { className: "title", text: title }),
          el("span", { className: "meta", text: [B.kindOf(mime, name), part.version != null ? B.t("version") + " " + part.version : ""].filter(Boolean).join(" · ") })
        ])
      ]),
      handle ? quiet(B.t("download"), "download", function () { B.downloadHandle(handle, name); }) : null,
      quiet(B.t("openInArtifacts"), "chevron", function () { B.openPanel("artifacts"); })
    ]));
  }

  B.onContext(function (ctx) { render(ctx.part); });
  B.onEvent(function (ev) { if (ev.name === "part:update") render(ev.payload); });
})();
