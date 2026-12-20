# Tasks: extension-api

## 1. Manifest contributes dan metadata capability

- [x] 1.1 Ganti `[ui]` menjadi `[contributes.ui]` di `gateway::plugins` (`PluginUiContributions`, parser, validasi) dan tambahkan `chat_panels`, `message_parts`, `composer_actions`. Verifikasi: `cargo test -p monoharness-gateway plugins`.
- [x] 1.2 Tambahkan `[contributes.capabilities.<id>]` (`kind`, `spill`, label) dan ganti daftar `workspace.*`/`artifact.*` di `core::turn::context_emit`, `core::working_memory`, `web::working_context`, dan `web::sse` dengan pembacaan metadata itu. Verifikasi: `cargo test -p monoharness-core -p monoharness-web`.
- [x] 1.3 Tambahkan `[contributes.channel]` (`place_prefixes`, `text_path`) dan hapus awalan `telegram:`/`wa:`/`whatsapp:` serta pembuka amplop JSON khusus di `gateway::provider` dan `reason::render`. Verifikasi: `cargo test -p monoharness-gateway -p monoharness-reason`.
- [x] 1.4 Tambahkan `[contributes.events]` (`observe`, `hooks` berbatas waktu yang hanya mempersempit) dan `activation_events` di supervisor. Verifikasi: `cargo test -p monoharness-gateway supervisor`.

## 2. Layanan host, bridge, dan route generik

- [x] 2.1 Terbitkan event `session.deleted`, `soul.deleted`, `turn.completed` ke plugin yang melanggan; hapus panggilan `artifact.list`/`artifact.delete` dari `web::routes::sessions`. Verifikasi: `cargo test -p monoharness-web sessions`.
- [x] 2.2 Tambahkan `GET /api/plugins/{id}/blob/{handle}` dengan Range lewat `blob/get` Waist-2. Verifikasi: `cargo test -p monoharness-web plugin_ui`.
- [x] 2.3 Perluas `PluginWebviewHost` dengan `mono:context`, `mono:open_panel`, `mono:insert_ref`, `mono:preview` (dirender `UniversalFilePreview`), dan `mono:event`; tampilkan `chat_panels`, `message_parts` (dengan kartu cadangan), dan `composer_actions`. Verifikasi: `cd web && npx tsc --noEmit && TZ=UTC npx vitest run`.

## 3. Hapus kekhususan plugin dari MonoHarness

- [x] 3.1 Hapus `web::routes::artifacts`, `web::artifacts::ArtifactStore`, `ArtifactSplitPane`, `WorkspaceFilesPanel`, `workspaceAssets`, slice store artifact, dan klien API artifact; pertahankan `SessionsMeta` dan `derive_session_title`. Verifikasi: `cargo test -p monoharness-web && cd web && npx tsc --noEmit && TZ=UTC npx vitest run`.
- [x] 3.2 Ganti nama tool internal `artifact.read` menjadi `receipt.read` di kernel, render, dan provider. Verifikasi: `cargo test -p monoharness-core -p monoharness-reason -p monoharness-gateway`.
- [x] 3.3 Hapus `BUILTIN_PLUGIN_SPECS`; preset plugin resmi dibaca dari katalog data. Verifikasi: `cargo test -p monoharness-gateway marketplace && cargo test -p monoharness-cli`.
- [x] 3.4 Tambahkan pemeriksaan netralitas plugin ke `scripts/check-architecture.py` beserta unit test-nya. Verifikasi: `python3 scripts/check-architecture.py`.

## 4. Pasangan di mono-workspace

- [ ] 4.1 Di repo `mono-workspace`: tambahkan bundle UI (`chat_panels` Artifacts dan Files, `message_parts` kartu artifact, `composer_actions` lampirkan artifact), deklarasi `contributes`, metadata capability, dan langganan `session.deleted`. Verifikasi: test repo `mono-workspace` dan E2E browser terhadap MonoHarness hasil perubahan ini.

## 5. Dokumentasi, gerbang, dan anggaran baris

- [x] 5.1 Perbarui dokumentasi in-repo (panduan ekstensi, Waist-2) dan catat semua breaking change di `CHANGELOG.md`. Verifikasi: `openspec validate extension-api --strict`.
- [ ] 5.2 Jalankan eval gate dan `bash scripts/ci-local.sh --full`; anggaran baris produksi MonoHarness turun. Verifikasi: semua gate lulus.
