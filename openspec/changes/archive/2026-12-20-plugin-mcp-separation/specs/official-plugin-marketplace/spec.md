# official-plugin-marketplace Delta Spec

## ADDED Requirements

### Requirement: Pemisahan penuh antara Plugin dan server MCP
Konfigurasi, manifest, katalog/marketplace, WebUI, CLI, dan dokumentasi MUST memisahkan Plugin dan server MCP sebagai dua jenis ekstensi yang berbeda. Server MCP SHALL dihubungkan langsung melalui klien MCP standar di `gateway` (dengan semua pemanggilan tool tetap melewati Guardrails) dan SHALL NOT pernah dibungkus atau didaftarkan sebagai plugin (`mcp-bridge` dihapus dari preset dan katalog plugin).

#### Scenario: Katalog plugin resmi tidak lagi memuat pembungkus MCP
- **WHEN** pengguna meminta daftar katalog plugin resmi melalui CLI atau WebUI
- **THEN** katalog hanya menampilkan plugin Waist-2 sejati dan tidak memuat `mcp-bridge`, sementara server MCP dikelola pada bagian dan konfigurasi `[mcp_servers.*]` terpisah

#### Scenario: Tool dari server MCP tetap melewati Guardrails tanpa menjadi plugin
- **WHEN** pengguna mendaftarkan server MCP pada `[mcp_servers.*]` dan model memanggil salah satu tool-nya
- **THEN** `gateway` memanggil server MCP secara langsung lewat klien MCP standar setelah keputusan Guardrails mengizinkan, tanpa proses `body-mcp-bridge` maupun entri `PluginManifest`

### Requirement: Plugin mempertahankan kapabilitas paket lengkap di atas Waist-2
Setiap plugin Waist-2 MUST tetap mendukung deklarasi manifest untuk UI aplikasi (menu, tombol, halaman setelan, pairing), hook ber-timeout yang melewati Guardrails, sumber event, tool, konfigurasi, cakupan per-soul atau global, serta izin dan tingkat risiko.

#### Scenario: Plugin dengan UI, hook, dan cakupan per-soul tetap berjalan penuh
- **WHEN** sebuah plugin Waist-2 dipasang dengan `PluginManifest` yang mendeklarasikan halaman setelan, pairing, dan cakupan `AssistantScope`
- **THEN** WebUI merender UI plugin tersebut dan supervisor menjalankan proses plugin sesuai cakupan soul dan batas Guardrails yang dideklarasikan
