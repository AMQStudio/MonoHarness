# Tasks: plugin-mcp-separation

## 1. Hapus pembungkus `mcp-bridge` dari preset dan katalog plugin

- [ ] 1.1 Hapus `mcp-bridge` dari `BUILTIN_PLUGIN_SPECS` (`gateway::plugin_presets`), `OFFICIAL_PLUGIN_RELEASE_REPOS` dan `official_plugin_icon_svg` (`gateway::marketplace`), serta perbarui pengujian katalog dan CLI terkait. Verifikasi: `cargo test -p monoharness-gateway marketplace && cargo test -p monoharness-cli marketplace_tests`.

## 2. Tambahkan jenis konfigurasi dan klien MCP terpisah di gateway

- [ ] 2.1 Tambahkan skema konfigurasi `[mcp_servers.*]` terpisah dari `[plugins.*]` di `gateway::config` dan `gateway::config_schema`, serta implementasikan klien MCP standar di `gateway` untuk penemuan/eksekusi tool, resource, dan dukungan metadata MCP Apps dengan setiap pemanggilan tool melewati Guardrails. Verifikasi: `cargo test -p monoharness-gateway`.

## 3. Pisahkan tampilan Plugins dan MCP Servers di WebUI, CLI, dan dokumentasi

- [ ] 3.1 Tambahkan rute API server MCP di `web::routes` dan pisahkan tab/bagian Plugins vs MCP Servers pada `web/src/kit/PluginsDirectoryPage` serta perintah CLI terkait, sambil memastikan seluruh fitur paket `PluginManifest` tetap berfungsi utuh. Verifikasi: `cargo test -p monoharness-web && cd web && npx tsc --noEmit && TZ=UTC npx vitest run`.
- [ ] 3.2 Perbarui dokumentasi in-repo (`docs/multi-soul.md` dan panduan ekstensi) serta catat penghapusan plugin `mcp-bridge` dan pemisahan `[mcp_servers.*]` di `CHANGELOG.md` bagian `Breaking changes`. Verifikasi: `openspec validate plugin-mcp-separation --strict`.

## 4. Eval gate dan anggaran baris

- [ ] 4.1 Jalankan seluruh eval gate (`eval-gates-and-line-budget`: privacy, recall, speak/silent, cost, line budget) bersama `bash scripts/ci-local.sh --full`. Verifikasi: semua gate lulus tanpa regresi.
- [ ] 4.2 Konfirmasi anggaran baris produksi (`line budget`) sesuai target tahap setelah pemangkasan jalur jembatan MCP lama. Verifikasi: laporan gate `line budget` lulus.
