# official-plugin-marketplace Specification

## Purpose

The official plugin marketplace is the versioned, in-repository catalog of MonoHarness-official
plugins plus the shared Gateway query surface that CLI, future TUI, and future Web use to read
it. It records publisher, version, platform, Waist-2 compatibility, requested access, and
artifact verification metadata per plugin, and it never treats missing or invalid verification
metadata as approval for online installation.

## Requirements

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

### Requirement: Katalog plugin dibaca dari URL yang dapat diatur
Sistem SHALL membaca katalog plugin hanya dari dokumen JSON di `plugin_catalog_url` bila setelan itu diisi, dan SHALL NOT menanam daftar plugin apa pun di dalam binary. Hasil terakhir yang valid SHALL disimpan di data dir dan dipakai bila pengambilan gagal.

#### Scenario: Katalog ditampilkan dari URL
- **WHEN** `plugin_catalog_url` menunjuk dokumen katalog yang valid dan pemilik membuka daftar katalog lewat CLI, WebUI, atau `marketplace.catalog`
- **THEN** semua entri dokumen itu ditampilkan dengan nama, ringkasan sesuai bahasa, ikon, dan repo, tanpa entri lain dari dalam binary

#### Scenario: Jaringan gagal memakai cache terakhir
- **WHEN** pengambilan katalog gagal setelah sebelumnya pernah berhasil
- **THEN** katalog dari cache terakhir ditampilkan bersama keterangan bahwa data mungkin usang

#### Scenario: Tanpa URL katalog
- **WHEN** `plugin_catalog_url` kosong
- **THEN** daftar katalog kosong dengan pesan cara mengisi URL, dan pemasangan dari `owner/repo` atau path lokal tetap tersedia

### Requirement: Dokumen katalog divalidasi dan diambil dengan aman
Dokumen katalog (`schema_version: 2`) MUST divalidasi ketat: entri unik dengan `id`, `repo` berbentuk `owner/repo`, `display_name` dan `summary` per bahasa, `kind`, dan `icon_svg` opsional. Dokumen MUST diambil hanya lewat `https://` kecuali alamat loopback, dengan timeout dan batas ukuran.

#### Scenario: Dokumen katalog tidak valid
- **WHEN** dokumen di `plugin_catalog_url` memiliki id ganda atau `repo` yang bukan `owner/repo`
- **THEN** dokumen ditolak, cache terakhir yang valid tetap dipakai, dan pesan galatnya menyebut entri yang salah

#### Scenario: URL bukan https
- **WHEN** `plugin_catalog_url` memakai `http://` ke alamat non-loopback
- **THEN** pengambilan ditolak tanpa permintaan jaringan

### Requirement: Pemasangan plugin generik dan eksplisit
Sistem SHALL memasang plugin hanya lewat langkah eksplisit dari katalog yang dikonfigurasi, dari `owner/repo` (aset GitHub Release untuk target platform yang diverifikasi dengan `SHA256SUMS` rilis) atau dari path binary lokal, dan SHALL NOT mendaftarkan plugin secara otomatis dari daftar bawaan. Setelah dipasang, metadata plugin (nama, ikon, kontribusi, rahasia yang dibutuhkan, pairing, `config_schema`) MUST berasal dari manifest dan `status --json` plugin itu sendiri.

#### Scenario: Enable plugin yang belum terpasang
- **WHEN** concierge diminta `plugin.manage` `enable` untuk id yang belum terpasang
- **THEN** permintaan ditolak dengan kode `NOT_INSTALLED` beserta petunjuk untuk asisten: pasang dengan `install` bila id ada di katalog, atau sampaikan dengan bahasa biasa bahwa plugin itu belum tersedia; tanpa membuat entri `[plugins.<id>]`

#### Scenario: Checksum rilis tidak cocok
- **WHEN** aset rilis yang diunduh tidak cocok dengan `SHA256SUMS`
- **THEN** pemasangan gagal tanpa menulis binary apa pun
