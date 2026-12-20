# official-plugin-marketplace Specification

## Purpose

The official plugin marketplace is the versioned, in-repository catalog of MonoHarness-official
plugins plus the shared Gateway query surface that CLI, future TUI, and future Web use to read
it. It records publisher, version, platform, Waist-2 compatibility, requested access, and
artifact verification metadata per plugin, and it never treats missing or invalid verification
metadata as approval for online installation.

## Requirements

### Requirement: Versioned Official Catalog In Repository
The system SHALL ship a versioned official catalog (`schema_version: 1`, `catalog_version`,
publisher) embedded in the Gateway build, listing Telegram and WhatsApp under their existing
IDs `telegram` and `whatsapp`. Each entry SHALL record display name, description, publisher,
version, platform, kind, tier, binary, Waist-2 compatibility range, requested access (secret
names only, pairing requirement, network access), and artifact verification metadata.

#### Scenario: Catalog lists telegram and whatsapp with unchanged IDs
- **WHEN** a consumer reads the official catalog
- **THEN** it contains exactly the entries `telegram` and `whatsapp`, each with publisher,
  version `0.1.0`, platform, kind, tier, binary, Waist-2 compatibility range, requested
  access, and artifact verification metadata present.

#### Scenario: Catalog metadata cannot drift from plugin presets
- **WHEN** the catalog is validated
- **THEN** every entry ID resolves to a built-in plugin preset and the entry display name,
  description, kind, tier, binary, requested secret names, and pairing flag match that
  preset; any mismatch or duplicate ID fails validation.

### Requirement: Beginner-Friendly Multilingual Public Copy
Each entry SHALL carry localized copy (`display_name`, `summary`, `description`, optional
`setup_guidance`/`permissions`, `labels`) for `id` and `en` from extraction manifests, with
`default_locale: "id"` and entry `capabilities`. Absent locale uses the default; explicit
locale tries primary subtag, then `en`, then preset copy. Titles are brand-only, never
Mono-prefixed; empty copy fails validation. No absolute paths or runtime sibling needs.

#### Scenario: Default Indonesian copy comes from the extraction manifest
- **WHEN** whatsapp copy is resolved without a locale
- **THEN** the display name is `WhatsApp` and the summary is the manifest sentence
  "Ngobrol dengan agen Anda dari WhatsApp di ponsel yang sudah Anda bawa."

#### Scenario: English and unsupported locales resolve by fallback
- **WHEN** whatsapp copy is resolved for `en-US`
- **THEN** the English summary is returned.
- **WHEN** it is resolved for an unsupported explicit locale such as `fr`
- **THEN** the English copy is returned (not the `id` default).

#### Scenario: Mono-prefixed titles are rejected
- **WHEN** an entry locale display name is `Mono-WhatsApp`
- **THEN** catalog validation fails.

#### Scenario: Capability labels are exposed per locale
- **WHEN** telegram copy is resolved for `id`
- **THEN** label `chat.speak` reads "Kirim Pesan" and the entry `capabilities` list
  includes `chat.send_buttons` from the manifest technical metadata.

### Requirement: Waist-2 Compatibility Is Declared And Checked
Each catalog entry SHALL declare a Waist-2 compatibility range (minimum and maximum
major/minor protocol versions). Compatibility SHALL follow the protocol rule: equal major
version and minor version not greater than the supported version.

#### Scenario: Shipped entries are compatible with the current protocol
- **WHEN** telegram and whatsapp compatibility ranges are checked against the current
  supported protocol version (1.0)
- **THEN** both ranges include 1.0 and report compatible.

#### Scenario: Invalid range is rejected
- **WHEN** an entry declares a minimum greater than its maximum
- **THEN** catalog validation fails.

### Requirement: Artifact Verification Metadata Is Honest And Fail-Closed
Catalog entries SHALL carry artifact metadata (`kind`, `download_url`, `sha256`, `signature`,
`verification_status`). Shipped entries in this slice are `local_build` with null URL,
digest, and signature, and `verification_status: "unverified"`; no release URL or signature
verification SHALL be claimed. Approval for online installation requires verified status
**and** a well-formed 64-hex `sha256`; missing or invalid metadata is never approval.

#### Scenario: Shipped entries are not approved for online installation
- **WHEN** the shipped catalog is queried
- **THEN** every entry reports unverified status, null download URL/digest/signature, and
  computed `approved_for_online_install` false.

#### Scenario: Verified status without a valid digest is rejected
- **WHEN** an entry claims verified status with a missing or malformed `sha256`
- **THEN** catalog validation fails and the entry is not approved for online installation.

#### Scenario: Offline fixture bytes verify only against a matching digest
- **WHEN** fixture bytes are checked against an entry whose verified SHA-256 matches them
- **THEN** verification succeeds; tampered bytes or an unverified entry fail verification.

### Requirement: Shared Gateway Query Surface
The Gateway admin socket SHALL expose `marketplace.catalog` (all official entries) and
`marketplace.info` (one entry by `id`) returning the catalog JSON enriched with the computed
`approved_for_online_install` flag per entry. Unknown methods or unknown plugin IDs SHALL
error rather than return an empty approval. Existing `plugins.list` and `config.schema`
behavior SHALL NOT change. Query responses SHALL contain secret names only, never secret
values.

#### Scenario: Owner queries the catalog over the admin socket
- **WHEN** `marketplace.catalog` is called
- **THEN** the result includes `schema_version`, `catalog_version`, `publisher`, and the
  telegram/whatsapp entries with `approved_for_online_install` computed per entry.

#### Scenario: Owner queries one entry and an unknown ID
- **WHEN** `marketplace.info` is called with `whatsapp`
- **THEN** the whatsapp entry is returned with pairing required in its requested access.
- **WHEN** it is called with an unknown ID
- **THEN** the call errors and returns no entry.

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
