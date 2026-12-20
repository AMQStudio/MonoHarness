# Change: Kernel ramping dan Extension API yang setara untuk semua plugin

## Why

MonoHarness harus menjadi kernel yang ramping dan menyediakan semua yang dibutuhkan ekstensi di atasnya, seperti VS Code dengan extension-nya. Saat ini kernel dan web shell masih "mengenal" plugin tertentu:

- `mono-workspace` diistimewakan: route khusus `/api/artifacts` di `web::routes::artifacts` yang hafal nama capability `artifact.*` dan kode error plugin, `ArtifactStore` lama di `web::artifacts` yang sudah tidak dipanggil, `ArtifactSplitPane` dan `WorkspaceFilesPanel` di kit inti, penghapusan sesi yang memanggil `artifact.list`/`artifact.delete` langsung, dan daftar `workspace.*` yang ditulis di `core::turn::context_emit`, `core::working_memory`, `web::working_context`, dan `web::sse`.
- Adaptor kanal diistimewakan: awalan place `telegram:`/`wa:`/`whatsapp:` di `gateway::provider`, teks prompt dan pembuka amplop JSON WhatsApp/Telegram di `reason::render`.
- Katalog plugin resmi ditulis sebagai konstanta Rust (`gateway::plugin_presets`) di samping data katalog (`official-catalog.json`).
- Tool internal kernel `artifact.read` (membaca output tool yang di-spill) memakai nama yang bentrok dengan capability `artifact.*` milik plugin.

Akibatnya plugin pihak ketiga tidak bisa menyamai plugin resmi, dan setiap fitur plugin menambah kode di kernel.

## What Changes

- **Prinsip kernel ramping**: kernel berisi event log dan replay, Runner dan buku Commitment, Gate, Guardrails (karantina tiga pintu, izin, approval), Audience/privasi, dan plugin host (siklus hidup, manifest, registri kontribusi, routing capability, bus event). Privasi dan keamanan tetap di kernel dan tidak bisa diganti plugin. Kernel, gateway, dan web shell SHALL NOT menyebut id plugin, nama capability plugin, atau kode error plugin.
- **Manifest `contributes` yang setara untuk semua plugin** (proses terpisah lewat Waist-2, bahasa apa pun):
  - UI: `sidebar_views`, `right_panels`, `status_bar`, `settings_sections`, `commands` (sudah ada) ditambah `chat_panels`, `message_parts`, dan `composer_actions`.
  - Capability beserta metadata jenis (`read`/`write`/`exec`/`network`) dan petunjuk spill output panjang.
  - Provider: model, embedder, adaptor kanal (termasuk awalan place dan pembuka amplop pesan), penyimpanan memori.
  - Event: berlangganan event kernel (`session.deleted`, `soul.deleted`, `turn.completed`) dan hook berbatas waktu yang hanya boleh mempersempit izin.
  - `activation_events`: plugin dijalankan saat dibutuhkan.
- **Layanan host yang sama untuk semua plugin**: storage dan blob per plugin, secrets, penjadwal lewat buku Commitment, notifikasi, log, tema dan bahasa, serta bridge UI (`mono:invoke`, `mono:open_panel`, `mono:insert_ref`, `mono:preview`, konteks sesi/soul aktif).
- **Route generik saja**: semua lewat `/api/plugins/{id}/…` (aset UI, invoke, unduhan blob dengan Range). Route khusus satu plugin dihapus.
- **Katalog sebagai data**: plugin resmi hanya entri di katalog data; `BUILTIN_PLUGIN_SPECS` dihapus.
- **Fitur artifact dan file workspace pindah ke `mono-workspace`** sebagai bundle UI plugin itu sendiri (perubahan pasangan di repo `mono-workspace`).
- **Gerbang CI netralitas plugin**: `scripts/check-architecture.py` gagal bila kernel atau web shell menyebut id plugin, nama capability plugin, atau kode error plugin di kode produksi.

## Impact

- **Crate dan modul terdampak**: `core` (`turn::context_emit`, `turn::actions`, `working_memory`, `state`), `reason` (`render`), `gateway` (`plugins`, `plugin_presets`, `marketplace`, `provider`, `capabilities`, `owner`), `web` (`routes::artifacts`, `routes::sessions`, `artifacts`, `plugin_ui`, `working_context`, `sse`), frontend `web` (`kit/ArtifactSplitPane`, `kit/WorkspaceFilesPanel`, `kit/PluginWebviewHost`, `store`, `api`), `scripts/check-architecture.py`, dan repo `mono-workspace`.
- **Spec terdampak**: spec baru `extension-api`.
- **Breaking changes (kebijakan pra-rilis, tanpa migrasi; data lama di-reset)**:
  - Route `/api/artifacts*` dan berkas `web_artifacts.json` dihapus; artifact hanya tersedia lewat UI dan route generik plugin `mono-workspace`.
  - Tool internal `artifact.read` diganti nama menjadi `receipt.read`.
  - `BUILTIN_PLUGIN_SPECS` dihapus; preset plugin resmi dibaca dari katalog data.
  - Bagian manifest `[ui]` diganti nama menjadi `[contributes.ui]`; manifest juga mendapat `contributes` lain dan `activation_events`. Plugin tanpa bagian `contributes` tetap jalan tanpa kontribusi UI.
  - Semua breaking change dicatat di `CHANGELOG.md` bagian `Breaking changes`.
