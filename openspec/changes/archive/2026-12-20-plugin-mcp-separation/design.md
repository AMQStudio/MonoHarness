# Design: Pemisahan Plugin dan server MCP (`plugin-mcp-separation`)

## Konteks Implementasi Saat Ini (Temuan CodeGraph)

1. **`mcp-bridge` saat ini terdaftar sebagai plugin**:
   - `gateway::plugin_presets` (`BUILTIN_PLUGIN_SPECS`) mendaftarkan `id: "mcp-bridge"`, `kind: PluginKind::Capability`, `tier: PluginTier::Production`, `binary: "body-mcp-bridge"`.
   - `gateway::marketplace` (`OFFICIAL_PLUGIN_RELEASE_REPOS` dan `official_plugin_icon_svg`) memetakan `"mcp-bridge"` ke `"AMQStudio/mono-mcp-bridge"` dan memverifikasinya di pengujian unit `marketplace` serta `plugin_presets`.
   - `gateway::owner::marketplace::marketplace_catalog`, `web::routes::plugins`, dan `cli::commands::plugin::cmd_plugin_catalog` mengekspos `mcp-bridge` di daftar plugin yang sama.
   - Pengujian terkait: `cli` (`cli_tests`, `plugin_ux_tests`, `marketplace_tests`), `gateway` (`marketplace`, `plugin_presets`).

2. **Struktur manifest plugin saat ini (`gateway::plugins`, `web::plugin_ui`)**:
   - `PluginManifest` memuat `display_name`, `icon`, `icon_svg`, `assistant_scope` (`AssistantScope`), `config_schema` (`Vec<PluginConfigField>`), dan `capability_meta` (`BTreeMap<String, CapabilityUiMeta>`).
   - `web::plugin_ui` (`resolve_plugin_manifest_in_state`, `resolve_plugin_visual_in_state`) dan `web/src/kit/PluginsDirectoryPage` merender direktori plugin, setelan, dan pairing.

## Desain Target

### 1. Pemisahan jenis di konfigurasi, manifest, dan katalog
- **Konfigurasi**:
  - `[plugins.<id>]`: deklarasi proses plugin Waist-2 (binary/command, argumen, `assistant_scope`, config plugin, izin/risiko).
  - `[mcp_servers.<id>]`: deklarasi koneksi server MCP standar (transport `stdio` atau Streamable HTTP, URL/command, env/header rahasia, `assistant_scope` opsional, status aktif/nonaktif).
- **Katalog & Marketplace**:
  - `OfficialCatalog` memisahkan jenis entri plugin dari referensi/direktori server MCP; `mcp-bridge` dihapus dari `BUILTIN_PLUGIN_SPECS` dan `OFFICIAL_PLUGIN_RELEASE_REPOS`.
  - Entri plugin pada katalog resmi hanya berisi plugin Waist-2 sejati (`telegram`, `whatsapp`, `workspace`, `web-search`).

### 2. Klien MCP standar di `gateway`
- `gateway` mengimplementasikan klien MCP standar langsung (menemukan `tools/list`, memanggil `tools/call`, membaca `resources/list` & `resources/read`, dan meneruskan metadata UI inline MCP Apps jika didukung server).
- Setiap tool dari server MCP didaftarkan ke tabel kemampuan dengan namespace `mcp.<server_id>.<tool_name>` dan tetap melewati Guardrails (`valve` allow/ask/deny + karantina taint) sebelum dieksekusi.
- Server MCP tidak pernah dibungkus sebagai plugin Waist-2 atau muncul sebagai entri `PluginManifest`.

### 3. Keutuhan paket Plugin
- `PluginManifest` dan supervisor Waist-2 tetap mendukung penuh:
  - UI aplikasi (menu, tombol, halaman setelan, alur pairing),
  - Hook pada titik siklus hidup yang ditentukan (dengan batas waktu dan tetap melewati Guardrails),
  - Sumber event (adapter pesan/sensor),
  - Tool, setelan terstruktur (`config_schema`), cakupan per-soul atau global (`AssistantScope`), serta deklarasi izin dan tingkat risiko.

### 4. WebUI, CLI, dan Dokumentasi
- WebUI memisahkan tab/bagian **Plugins** dan **MCP Servers** pada direktori ekstensi (masing-masing dengan alur tambah, setel, aktif/nonaktif, dan status kesehatan sendiri).
- CLI menyediakan perintah terpisah untuk pengelolaan server MCP di samping `mono plugin`.
- Dokumentasi in-repo (`docs/multi-soul.md`, panduan plugin & MCP) dan `docs.amqs.net` diperbarui agar konsisten membedakan Plugin dan MCP.
