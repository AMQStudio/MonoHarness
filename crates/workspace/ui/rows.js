/** A list of things that can be opened, renamed and deleted. Used by the artifacts and the files. */
(function () {
  "use strict";
  const B = window.MonoBridge;
  const el = B.el;

  /** A field with Save and Cancel; Enter saves, Escape leaves. */
  function nameForm(label, value, onSave, onCancel) {
    const input = el("input", { type: "text", className: "field", placeholder: label, "aria-label": label });
    input.value = value;
    const save = function () { if (input.value.trim()) onSave(input.value.trim()); };
    input.addEventListener("keydown", function (ev) {
      if (ev.key !== "Enter" && ev.key !== "Escape") return;
      ev.preventDefault();
      if (ev.key === "Enter") save(); else onCancel();
    });
    const form = el("div", { className: "strip" }, [
      input,
      el("button", { type: "button", className: "primary", text: B.t("save"), onClick: save }),
      el("button", { type: "button", text: B.t("cancel"), onClick: onCancel })
    ]);
    return { node: form, focus: input };
  }

  function deleteForm(onYes, onNo) {
    const no = el("button", { type: "button", text: B.t("no"), onClick: onNo });
    const form = el("div", { className: "strip", role: "group", "aria-label": B.t("confirmDelete") }, [
      el("span", { className: "ask", text: B.t("confirmDelete") }),
      el("button", { type: "button", className: "danger", text: B.t("yes"), onClick: onYes }),
      no
    ]);
    form.addEventListener("keydown", function (ev) { if (ev.key === "Escape") { ev.preventDefault(); onNo(); } });
    return { node: form, focus: no };
  }

  /**
   * Shows `rows` in `list`. A row: { key, icon, title, meta, open, actions: [{ label, run }], rename, remove }.
   * `adding`, when set, is { label, save, cancel } for a field above the rows.
   */
  window.MonoRows = function (list) {
    let shown = { rows: [], empty: "" };
    let at = { key: null, mode: null };

    function go(key, mode) { at = { key: key, mode: mode }; draw(true); }
    function close() { const key = at.key; at = { key: null, mode: null }; draw(false, key); }

    function draw(focusForm, focusKey) {
      const nodes = [];
      let focus = null;
      if (shown.adding) {
        const form = nameForm(shown.adding.label, "", shown.adding.save, shown.adding.cancel);
        nodes.push(el("div", { className: "row" }, [form.node]));
        focus = form.focus;
      }
      if (shown.rows.length === 0 && !shown.adding) nodes.push(el("p", { className: "empty", text: shown.empty }));
      shown.rows.forEach(function (row) {
        const on = at.key === row.key;
        const more = el("button", { type: "button", className: "quiet", icon: "more", title: B.t("more"), "aria-label": B.t("more") + ": " + row.title, "aria-expanded": on ? "true" : "false", onClick: function () { if (on) close(); else go(row.key, "actions"); } });
        const line = el("div", { className: "line" }, [
          el("button", { type: "button", className: "main", disabled: !row.open, onClick: row.open }, [
            el("span", { className: "tile", icon: row.icon }),
            el("span", { className: "words" }, [el("span", { className: "title", text: row.title }), el("span", { className: "meta", text: row.meta })])
          ]),
          more
        ]);
        let form = null;
        if (on && at.mode === "rename") form = nameForm(B.t("renamePrompt"), row.title, function (name) { at = { key: null, mode: null }; row.rename(name); }, close);
        else if (on && at.mode === "delete") form = deleteForm(function () { at = { key: null, mode: null }; row.remove(); }, close);
        else if (on) {
          const buttons = row.actions.map(function (a) { return el("button", { type: "button", text: a.label, onClick: a.run }); });
          buttons.push(el("button", { type: "button", text: B.t("rename"), onClick: function () { go(row.key, "rename"); } }));
          buttons.push(el("button", { type: "button", className: "danger", text: B.t("delete"), onClick: function () { go(row.key, "delete"); } }));
          form = { node: el("div", { className: "strip" }, buttons), focus: buttons[0] };
        }
        if (form && focusForm) focus = form.focus;
        if (focusKey === row.key) focus = more;
        nodes.push(el("div", { className: "row" }, [line, form && form.node]));
      });
      list.replaceChildren.apply(list, nodes);
      if (focus) {
        focus.focus();
        if (typeof focus.select === "function") focus.select();
      }
    }

    return {
      show: function (next) { shown = next; draw(false); },
      say: function (text, failed) { list.replaceChildren(el("p", { className: failed ? "empty failed" : "empty", role: failed ? "alert" : "status", text: text })); }
    };
  };
})();
