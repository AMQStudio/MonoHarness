(function () {
  "use strict";
  const B = window.MonoBridge;
  const el = B.el;
  const byId = function (id) { return document.getElementById(id); };
  const up = byId("up");
  const here = byId("here");
  const use = byId("use");
  const note = byId("note");
  const list = byId("list");
  const recent = byId("recent");
  let shown = null;
  let asked = 0;

  function labels() {
    byId("heading").textContent = B.t("chooseFolder");
    up.textContent = B.t("folderUp");
    use.textContent = B.t("useFolder");
  }

  function fail(err) {
    note.textContent = err.message || B.t("errorGeneric");
  }

  function choose(path) {
    B.invoke("workspace.folders", { path: path, choose: true })
      .then(function (res) { B.setContext(res.context); })
      .catch(fail);
  }

  function folderRow(label, path, onClick) {
    return el("li", { className: "row" }, [el("div", { className: "line" }, [
      el("button", { type: "button", className: "main", title: path, onClick: onClick }, [
        el("span", { className: "tile", icon: "folder" }),
        el("span", { className: "words" }, [el("span", { className: "title", text: label })])
      ])
    ])]);
  }

  function render(res, moved) {
    shown = res;
    labels();
    note.textContent = res.more ? B.t("moreFolders") : "";
    here.textContent = res.here.label || B.t("yourFolders");
    up.disabled = !res.parent;
    use.disabled = !res.can_choose;
    const chips = res.recent.map(function (r) {
      return folderRow(r.label, r.path, function () { choose(r.path); });
    });
    recent.replaceChildren.apply(recent, chips.length === 0 ? [] : [
      el("h2", { className: "hint", text: B.t("recentFolders") }),
      el("ul", { className: "list" }, chips)
    ]);
    const rows = res.folders.map(function (f) {
      return folderRow(f.name, f.path, function () { browse(f.path, true); });
    });
    list.replaceChildren.apply(list, rows.length > 0 ? rows : [el("li", { className: "empty", text: B.t("noFolders") })]);
    list.scrollTop = 0;
    // The button that was pressed is gone; the name of the new folder is read instead.
    if (moved) here.focus();
  }

  function browse(path, moved) {
    const turn = ++asked;
    return B.invoke("workspace.folders", { path: path }).then(function (res) {
      if (turn === asked) render(res, moved);
    });
  }

  up.addEventListener("click", function () {
    if (shown && shown.parent) browse(shown.parent.path, true).catch(fail);
  });
  use.addEventListener("click", function () { if (shown) choose(shown.here.path); });
  labels();
  let started = false;
  B.onContext(function (ctx) {
    labels();
    if (started) return;
    started = true;
    const chosen = ctx.context && ctx.context.value && ctx.context.value.path;
    // A folder chosen before may be gone.
    browse(chosen || "", false).catch(function () { return browse("", false); }).catch(fail);
  });
})();
