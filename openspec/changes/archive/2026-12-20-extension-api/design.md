# Design: extension-api

## Lapisan

| Lapisan | Isi | Bisa diganti plugin? |
| --- | --- | --- |
| Kernel | Event log + replay, Runner + buku Commitment, Gate, Guardrails (karantina tiga pintu, izin, approval), Audience/privasi, plugin host | Tidak |
| Layanan host | Storage/blob per plugin, secrets, penjadwal (Commitment), notifikasi, log, tema/bahasa, bridge UI | Tidak, tapi tersedia sama rata |
| Extension | Semua fitur lain: kanal, model, embedder, memori, workspace/artifact, pencarian web, MCP | Ya |

Plugin tetap berjalan di proses terpisah lewat Waist-2, seperti extension host VS Code. Ini menjaga isolasi dan membuat plugin bisa ditulis dalam bahasa apa pun. Privasi dan keamanan tidak didelegasikan ke plugin, karena satu plugin tidak bisa dipercaya menjaga privasi plugin lain.

## Manifest

Bagian `[ui]` yang sudah ada diganti nama menjadi `[contributes.ui]` dan ditambah tiga titik kontribusi:

- `chat_panels`: panel di samping chat, dibuka lewat `mono:open_panel` atau dari `message_parts`.
- `message_parts`: renderer untuk part bertipe `plugin:<id>/<kind>` yang dikeluarkan receipt plugin; host menampilkan kartu ringkas bawaan bila renderer tidak tersedia.
- `composer_actions`: tombol dan sumber lampiran di kotak pesan; hasilnya masuk lewat `mono:insert_ref`.

`[contributes.capabilities.<id>]` memuat `kind = "read" | "write" | "exec" | "network"`, `spill = true|false`, dan label. Kernel memakai metadata ini, bukan daftar nama, untuk pengungkapan capability, ringkasan working memory, dan redaksi SSE.

`[contributes.channel]` untuk adaptor kanal memuat `place_prefixes` dan aturan pembuka amplop pesan (`text_path`). Ini menggantikan awalan `telegram:`/`wa:` dan pembuka amplop di `gateway::provider` dan `reason::render`.

`[contributes.events]` memuat `observe = [...]` dan `hooks = [...]`. Hook berbatas waktu dan hasilnya hanya boleh mempersempit keputusan Guardrails.

`activation_events` (`on_startup`, `on_capability:<id>`, `on_place:<prefix>`, `on_ui:<surface>`) menentukan kapan supervisor menjalankan plugin.

## Bridge UI

Panel plugin tetap iframe sandbox (`allow-scripts`, tanpa `allow-same-origin`, pesan diverifikasi lewat `event.source` dan `event.origin`). Pesan yang didukung:

- `mono:invoke` → `mono:invoke_result` (sudah ada).
- `mono:context` dari host: soul dan sesi aktif, bahasa, tema.
- `mono:open_panel`, `mono:insert_ref`, `mono:preview` dari plugin. `mono:preview` dirender host dengan `UniversalFilePreview` yang sudah ada, supaya hanya ada satu previewer.
- `mono:event` dari host untuk event yang dilanggan plugin.

Token tema dan komponen dasar kit dipublikasikan sebagai paket yang bisa di-bundle plugin supaya tampilan panel seragam.

## Route

Hanya route generik:

- `GET /api/plugins/{id}/ui/{entry}` (sudah ada).
- `POST /api/plugins/{id}/ui/invoke` (sudah ada, tetap lewat Guardrails dan cek capability yang dideklarasikan).
- `GET /api/plugins/{id}/blob/{handle}` dengan dukungan Range, lewat `blob/get` Waist-2. Ini menggantikan unduhan file workspace di `web::routes::artifacts`.

## Artifact dan file workspace

`ArtifactSplitPane`, `WorkspaceFilesPanel`, `workspaceAssets`, slice store artifact, `web::routes::artifacts`, dan `web::artifacts::ArtifactStore` dihapus dari MonoHarness. `mono-workspace` menyediakan `chat_panels` (Artifacts, Files), `message_parts` (kartu artifact), dan `composer_actions` (lampirkan artifact) di bundle UI-nya sendiri, serta berlangganan `session.deleted` untuk membersihkan artifact sesi. `SessionsMeta` dan `derive_session_title` tetap di web shell karena itu fitur sesi, bukan artifact.

Tool internal kernel `artifact.read` diganti nama `receipt.read` agar tidak bentrok dengan namespace plugin.

## Gerbang netralitas

`scripts/check-architecture.py` mendapat pemeriksaan baru: file produksi di `crates/{protocol,core,store,reason,valve,gateway,web,cli}/src` dan `web/src` tidak boleh memuat id plugin resmi (dibaca dari katalog data), nama capability plugin (`workspace.*`, `artifact.*` milik plugin, `web_search.*`), atau kode error plugin. Pengecualian eksplisit dan sempit: berkas katalog data, tautan berbagi sosial di `ShareChatModal`, dan test.

## Risiko

- Panel dalam iframe sedikit kurang menyatu, misalnya drag-drop dari panel ke chat. Ditutup dengan `mono:insert_ref` dan tes E2E browser.
- Fitur artifact dan file workspace butuh perubahan di dua repo yang dirilis bersamaan; `runtime-manifest.json` MonoSaaS harus memuat versi `mono-workspace` yang cocok.
