# Change: Pemisahan tegas antara Plugin dan server MCP

## Why

Saat ini MonoHarness membungkus konektivitas server MCP ke dalam sebuah plugin bernama `mcp-bridge` (`AMQStudio/mono-mcp-bridge`, `body-mcp-bridge`) yang terdaftar di `gateway::plugin_presets` (`BUILTIN_PLUGIN_SPECS`) dan `gateway::marketplace` (`OFFICIAL_PLUGIN_RELEASE_REPOS`) sejajar dengan plugin penuh seperti `telegram`, `whatsapp`, `workspace`, dan `web-search`. Pendekatan ini mengaburkan dua hal yang sangat berbeda:
- **Plugin** adalah paket fleksibel di atas Waist-2 yang membawa UI aplikasi (menu, tombol, halaman setelan, pairing), hook pada titik siklus hidup, sumber event, tool, konfigurasi, cakupan per-soul/global, serta deklarasi izin dan risiko.
- **Server MCP** adalah endpoint standar Model Context Protocol yang menyediakan tool, resource, dan opsional UI inline berbasis MCP Apps tanpa perlu dibungkus sebagai proses plugin Waist-2.

Memisahkan keduanya di konfigurasi, manifest, katalog/marketplace, WebUI, dan dokumentasi membuat model ekstensi lebih jujur, menghilangkan lapisan jembatan yang tidak perlu, dan menjaga plugin tetap kaya fitur.

## What Changes

- **Dua jenis terpisah di konfigurasi & katalog**: memisahkan deklarasi `[plugins.*]` dan `[mcp_servers.*]` pada konfigurasi `gateway`, skema konfigurasi, katalog/marketplace, CLI, WebUI, dan dokumentasi.
- **Klien MCP standar di gateway**: menghapus `mcp-bridge` dari daftar plugin bawaan (`gateway::plugin_presets`) dan katalog plugin resmi (`gateway::marketplace`); server MCP tidak pernah dibungkus sebagai plugin, melainkan dihubungkan langsung oleh klien MCP standar di `gateway` untuk tool, resource, dan UI inline MCP Apps bila didukung server. Semua pemanggilan tool MCP tetap melewati Guardrails.
- **Plugin tetap paket lengkap**: `PluginManifest` dan runtime plugin Waist-2 mempertahankan UI aplikasi (menu, tombol, halaman setelan, pairing), hook terdefinisi (dengan timeout dan tetap lewat Guardrails), sumber event, tool, konfigurasi, cakupan per-soul/global, serta deklarasi izin dan risiko.

## Impact

- **Crate & modul terdampak**: `gateway` (`config`, `config_schema`, `plugins`, `plugin_presets`, `marketplace`, `owner::marketplace`, `supervisor`, modul klien MCP baru di `gateway`), `web` (`routes::plugins`, `plugin_ui`, `web/src/kit/PluginsDirectoryPage`, `web/src/api/types`, `web/src/api/client`), `cli` (`commands::plugin`, `commands::mcp`), serta dokumentasi in-repo dan `docs.amqs.net`.
- **Spec terdampak**: `official-plugin-marketplace`.
- **Breaking changes (kebijakan pra-rilis, tanpa migrasi — data lama di-reset)**:
  - Entri plugin `mcp-bridge` dihapus dari `BUILTIN_PLUGIN_SPECS`, `OFFICIAL_PLUGIN_RELEASE_REPOS`, katalog resmi, dan konfigurasi `[plugins.mcp-bridge]`; konfigurasi server MCP dipindahkan ke bagian terpisah `[mcp_servers.*]`. Konfigurasi `mcp-bridge` lama tidak dimigrasikan dan di-reset.
  - Seluruh breaking change dicatat di `CHANGELOG.md` pada bagian `Breaking changes`.
