(function () {
  "use strict";

  const I18N = {
    en: {
      artifacts: "Artifacts",
      files: "Files",
      attachArtifact: "Attach Artifact",
      refresh: "Refresh",
      preview: "Preview",
      openInArtifacts: "Open in Artifacts",
      download: "Download",
      attach: "Attach",
      pin: "Pin",
      unpin: "Unpin",
      rename: "Rename",
      delete: "Delete",
      save: "Save",
      cancel: "Cancel",
      newFolder: "New folder",
      folderNamePrompt: "Folder name:",
      renamePrompt: "New name:",
      confirmDelete: "Delete this item?",
      yes: "Yes",
      no: "No",
      emptyArtifacts: "No artifacts in this conversation yet.",
      emptyFiles: "This folder is empty.",
      loading: "Loading…",
      root: "Folder",
      back: "Back",
      pinned: "Pinned",
      version: "Version",
      saveVersion: "Save new version",
      editHint: "Edit artifact content...",
      searchPlaceholder: "Search",
      errorGeneric: "That didn't work.",
      selectToAttach: "Select an artifact to attach to your message.",
      attached: "Attached",
      open: "Open",
      chooseFolder: "Work in a folder",
      useFolder: "Use this folder",
      folderUp: "Up",
      recentFolders: "Recent",
      yourFolders: "Your folders",
      noFolders: "No folders in here.",
      more: "More",
      editContent: "Edit content",
      folder: "Folder",
      moreFolders: "Only the first 500 folders are listed."
    },
    id: {
      artifacts: "Artefak",
      files: "Berkas",
      attachArtifact: "Lampirkan Artefak",
      refresh: "Muat ulang",
      preview: "Pratinjau",
      openInArtifacts: "Buka di Artefak",
      download: "Unduh",
      attach: "Lampirkan",
      pin: "Sematkan",
      unpin: "Lepas sematan",
      rename: "Ubah nama",
      delete: "Hapus",
      save: "Simpan",
      cancel: "Batal",
      newFolder: "Folder baru",
      folderNamePrompt: "Nama folder:",
      renamePrompt: "Nama baru:",
      confirmDelete: "Hapus item ini?",
      yes: "Ya",
      no: "Tidak",
      emptyArtifacts: "Belum ada artefak di obrolan ini.",
      emptyFiles: "Folder ini kosong.",
      loading: "Memuat…",
      root: "Folder",
      back: "Kembali",
      pinned: "Disematkan",
      version: "Versi",
      saveVersion: "Simpan versi baru",
      editHint: "Edit isi artefak...",
      searchPlaceholder: "Cari",
      errorGeneric: "Belum berhasil.",
      selectToAttach: "Pilih artefak untuk dilampirkan ke pesanmu.",
      attached: "Terlampir",
      open: "Buka",
      chooseFolder: "Kerja di folder",
      useFolder: "Pakai folder ini",
      folderUp: "Naik",
      recentFolders: "Terakhir dipakai",
      yourFolders: "Foldermu",
      noFolders: "Tidak ada folder di sini.",
      more: "Lainnya",
      editContent: "Ubah isi",
      folder: "Folder",
      moreFolders: "Hanya 500 folder pertama yang ditampilkan."
    }
  };

  let seq = 1;
  let pinnedOrigin = null;
  const pending = new Map();
  const contextListeners = new Set();
  const eventListeners = new Set();
  let ctx = {
    soul_id: "",
    session_place: "",
    locale: "en",
    theme: "light",
    part: null,
    context: null
  };

  let readySent = false;
  function announceReady() {
    if (readySent || pinnedOrigin === null) return;
    readySent = true;
    const send = function () { postToHost({ type: "mono:ready" }); };
    if (typeof requestAnimationFrame === "function") {
      requestAnimationFrame(function () { requestAnimationFrame(send); });
    } else {
      send();
    }
  }

  function applyTheme(theme) {
    const mode = theme === "dark" ? "dark" : "light";
    if (document.documentElement) {
      document.documentElement.setAttribute("data-theme", mode);
    }
  }

  function applyThemeMessage(msg) {
    // The colours of the page around this frame, so both look like one.
    Object.keys(msg.tokens || {}).forEach(function (name) {
      if (/^[a-z0-9]+$/.test(name)) document.documentElement.style.setProperty("--" + name, String(msg.tokens[name]));
    });
    const next =
      (typeof msg.theme === "string" && msg.theme) ||
      (msg.payload && typeof msg.payload.theme === "string" && msg.payload.theme) ||
      (typeof msg.mode === "string" && msg.mode) ||
      (msg.dark === true ? "dark" : msg.dark === false ? "light" : "");
    if (!next) return;
    ctx.theme = next;
    applyTheme(next);
    announceReady();
  }

  function normalizeContext(raw) {
    if (!raw || typeof raw !== "object") return;
    if (raw.soul_id !== undefined) ctx.soul_id = String(raw.soul_id || "");
    if (raw.session_place !== undefined) ctx.session_place = String(raw.session_place || "");
    if (raw.locale !== undefined) ctx.locale = String(raw.locale || "en");
    if (raw.theme !== undefined) ctx.theme = String(raw.theme || "light");
    if (raw.part !== undefined) ctx.part = raw.part;
    if (raw.context !== undefined) ctx.context = raw.context;
    if (!ctx.locale) ctx.locale = "en";
    applyTheme(ctx.theme);
  }

  window.addEventListener("message", function (event) {
    if (event.source !== window.parent) return;
    const msg = event.data;
    if (!msg || typeof msg !== "object" || typeof msg.type !== "string") return;

    // Under sandbox without allow-same-origin and referrerPolicy="no-referrer",
    // pin the host origin from the first mono:theme or mono:context message.
    if (pinnedOrigin === null) {
      if (msg.type !== "mono:theme" && msg.type !== "mono:context") return;
      if (typeof event.origin !== "string" || !event.origin) return;
      pinnedOrigin = event.origin;
    } else if (event.origin !== pinnedOrigin) {
      return;
    }

    if (msg.type === "mono:theme") {
      applyThemeMessage(msg);
      return;
    }

    if (msg.type === "mono:context") {
      normalizeContext(msg);
      contextListeners.forEach(function (cb) { cb(ctx); });
      return;
    }

    if (msg.type === "mono:invoke_result") {
      const id = msg.reqId;
      const entry = pending.get(id);
      if (!entry) return;
      pending.delete(id);
      if (msg.ok === false || msg.error) {
        const message = (msg.error && msg.error.message) || msg.error || t("errorGeneric");
        entry.reject(new Error(String(message)));
      } else {
        entry.resolve(msg.result);
      }
      return;
    }

    if (msg.type === "mono:event") {
      const ev = {
        name: msg.event || "",
        payload: msg.payload || {}
      };
      eventListeners.forEach(function (cb) { cb(ev); });
    }
  });

  /** What `el` may set as text. Links and scripts are not among them: names of files come from outside. */
  const PLAIN_ATTRIBUTES = {
    "aria-expanded": function (node, v) { node.setAttribute("aria-expanded", v); },
    "aria-label": function (node, v) { node.setAttribute("aria-label", v); },
    disabled: function (node) { node.disabled = true; },
    id: function (node, v) { node.id = v; },
    placeholder: function (node, v) { node.placeholder = v; },
    role: function (node, v) { node.setAttribute("role", v); },
    title: function (node, v) { node.title = v; },
    type: function (node, v) { node.type = v; },
    value: function (node, v) { node.value = v; }
  };

  function postToHost(msg) {
    if (pinnedOrigin === null) return false;
    window.parent.postMessage(msg, pinnedOrigin);
    return true;
  }

  function invoke(capability, payload) {
    const reqId = "ws-ui-" + Date.now() + "-" + (seq++);
    return new Promise(function (resolve, reject) {
      if (pinnedOrigin === null) {
        reject(new Error("Host origin not pinned yet."));
        return;
      }
      pending.set(reqId, { resolve: resolve, reject: reject });
      postToHost({
        type: "mono:invoke",
        reqId: reqId,
        capability: capability,
        payload: payload || {}
      });
    });
  }

  function t(key) {
    const lang = String(ctx.locale || "en").toLowerCase().startsWith("id") ? "id" : "en";
    const dict = I18N[lang] || I18N.en;
    return dict[key] || I18N.en[key] || key;
  }

  function formatBytes(bytes) {
    const n = Number(bytes);
    if (!Number.isFinite(n) || n < 0) return "";
    if (n < 1024) return n + " B";
    if (n < 1024 * 1024) return (n / 1024).toFixed(1) + " KB";
    return (n / (1024 * 1024)).toFixed(1) + " MB";
  }

  function downloadHandle(handle, filename) {
    if (!handle) return;
    postToHost({ type: "mono:download", handle: handle, name: filename || "" });
  }

  // Lucide icons, 24 by 24.
  const ICONS = {
    more: "M5 12h.01M12 12h.01M19 12h.01",
    refresh: "M3 12a9 9 0 0 1 15-6.7L21 8M21 3v5h-5M21 12a9 9 0 0 1-15 6.7L3 16M3 21v-5h5",
    folder: "M4 20h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.7-.9L9.6 3.9A2 2 0 0 0 7.9 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
    folderPlus: "M12 10v6M9 13h6M4 20h16a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.7-.9L9.6 3.9A2 2 0 0 0 7.9 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
    file: "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7ZM14 2v4a2 2 0 0 0 2 2h4",
    layers: "m12.8 2.2 8.6 3.9a1 1 0 0 1 0 1.8l-8.6 3.9a2 2 0 0 1-1.6 0L2.6 7.9a1 1 0 0 1 0-1.8l8.6-3.9a2 2 0 0 1 1.6 0ZM2 12l9.2 4.2a2 2 0 0 0 1.6 0L22 12M2 17l9.2 4.2a2 2 0 0 0 1.6 0L22 17",
    download: "M12 15V3M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5",
    chevron: "m9 18 6-6-6-6"
  };

  function icon(name) {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    const attrs = { viewBox: "0 0 24 24", class: "icon", "aria-hidden": "true" };
    Object.keys(attrs).forEach(function (k) { svg.setAttribute(k, attrs[k]); });
    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", ICONS[name] || ICONS.file);
    svg.appendChild(path);
    return svg;
  }

  /** What a file is, in a word: "HTML", "PDF", "PNG". */
  function kindOf(mime, name) {
    const ending = /\.([a-z0-9]{1,5})$/i.exec(name || "");
    const sub = String(mime || "").split(";")[0].split("/").pop();
    return (ending ? ending[1] : /^[a-z0-9]{1,8}$/i.test(sub) ? sub : "").toUpperCase();
  }

  ["refresh:refresh", "mkdir:folderPlus"].forEach(function (pair) {
    const node = document.getElementById(pair.split(":")[0]);
    if (node) node.appendChild(icon(pair.split(":")[1]));
  });

  // A page with `data-fit` on its body is as high as its content; the page around it follows.
  if (document.body && document.body.hasAttribute("data-fit")) {
    new ResizeObserver(function () {
      postToHost({ type: "mono:resize", height: Math.ceil(document.body.getBoundingClientRect().height) });
    }).observe(document.body);
    contextListeners.add(function () {
      postToHost({ type: "mono:resize", height: Math.ceil(document.body.getBoundingClientRect().height) });
    });
  }

  window.MonoBridge = {
    icon: icon,
    kindOf: kindOf,
    invoke: invoke,
    openPanel: function (panelId) {
      postToHost({ type: "mono:open_panel", panelId: panelId });
    },
    insertRef: function (ref) {
      postToHost({ type: "mono:insert_ref", ref: ref });
    },
    preview: function (preview) {
      postToHost({ type: "mono:preview", preview: preview });
    },
    /** Attaches a context to the conversation, or removes it with `null`. Only after a click. */
    setContext: function (context) {
      postToHost({ type: "mono:set_context", context: context });
    },
    downloadHandle: downloadHandle,
    formatBytes: formatBytes,
    getContext: function () { return ctx; },
    onContext: function (cb) {
      contextListeners.add(cb);
      if (ctx.soul_id || ctx.session_place || ctx.part) cb(ctx);
      return function () { contextListeners.delete(cb); };
    },
    onEvent: function (cb) {
      eventListeners.add(cb);
      return function () { eventListeners.delete(cb); };
    },
    t: t,
    el: function (tag, attrs, children) {
      const node = document.createElement(tag);
      if (attrs) {
        Object.keys(attrs).forEach(function (k) {
          const v = attrs[k];
          if (k === "icon") node.appendChild(icon(v));
          else if (k === "className") node.className = v;
          else if (k === "text") node.appendChild(document.createTextNode(v));
          else if (k.startsWith("on") && typeof v === "function") {
            node.addEventListener(k.slice(2).toLowerCase(), v);
          } else if (Object.hasOwn(PLAIN_ATTRIBUTES, k) && v !== null && v !== undefined && v !== false) {
            PLAIN_ATTRIBUTES[k](node, String(v));
          }
        });
      }
      if (Array.isArray(children)) {
        children.forEach(function (c) {
          if (c) node.appendChild(typeof c === "string" ? document.createTextNode(c) : c);
        });
      }
      return node;
    }
  };
})();
