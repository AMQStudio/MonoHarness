(function () {
  "use strict";
  const B = window.MonoBridge;
  const el = B.el;
  const hint = document.getElementById("hint");
  const list = document.getElementById("list");

  const say = function (text) { list.replaceChildren(el("p", { className: "empty", text: text })); };

  B.onContext(function (ctx) {
    const args = {};
    if (ctx.soul_id) args.soul_id = ctx.soul_id;
    if (ctx.session_place) args.place = ctx.session_place;
    hint.textContent = B.t("selectToAttach");
    B.invoke("artifact.list", args).then(function (res) {
      const items = ((res && res.artifacts) || []).filter(function (art) { return art.blob_handle; });
      if (items.length === 0) { say(B.t("emptyArtifacts")); return; }
      list.replaceChildren.apply(list, items.map(function (art) {
        const label = art.title || art.id;
        return el("div", { className: "row" }, [el("div", { className: "line" }, [
          el("button", { type: "button", className: "main", onClick: function () { B.insertRef({ label: label, kind: "artifact", value: art.blob_handle }); } }, [
            el("span", { className: "tile", icon: "layers" }),
            el("span", { className: "words" }, [el("span", { className: "title", text: label }), el("span", { className: "meta", text: String(art.kind || "").toUpperCase() })])
          ])
        ])]);
      }));
    }).catch(function (err) { say((err && err.message) || B.t("errorGeneric")); });
  });
})();
