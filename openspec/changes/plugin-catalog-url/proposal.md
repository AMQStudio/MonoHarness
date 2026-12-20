# Change: Katalog plugin dari URL, bukan dari dalam kernel

## Why

Kernel masih membawa daftar plugin resmi di dalam binary: `official-catalog.json` (di-`include_str!` oleh `gateway::marketplace`) dan `gateway::plugin_presets` yang dibangun darinya. Daftar itu menyebut `telegram`, `whatsapp`, `workspace`, dan `web-search` beserta repo rilis, ikon, rahasia, dan flag pairing. Akibatnya:

- Plugin resmi tetap istimewa: hanya mereka yang bisa didaftarkan otomatis (`concierge::plugin_manage` membuat entri `[plugins.<id>]` dari preset), punya ikon sebelum dipasang, dan dicari binary-nya di samping executable dan di `target/` workspace.
- Menambah atau memperbarui plugin resmi butuh rilis MonoHarness baru.
- `scripts/check-architecture.py` harus memberi pengecualian khusus untuk file katalog itu.
- Kode marketplace besar (`gateway::marketplace` ~2.100 baris, `plugin_presets` ~320 baris, `owner::marketplace` ~280 baris) untuk sesuatu yang sebenarnya data.

Keputusan pemilik (2026-12-20): plugin tetap dirilis di GitHub Releases; MonoHarness hanya punya pemasangan generik plus satu setelan `plugin_catalog_url`; katalog kurasi di-host oleh MonoSaaS; tidak ada server marketplace atau UI marketplace terpisah.

## What Changes

- **BREAKING**: `official-catalog.json`, `gateway::plugin_presets`, pendaftaran otomatis preset, dan pencarian binary bawaan (di samping executable dan di `target/`) dihapus. Kernel tidak lagi mengenal plugin mana pun.
- **BREAKING**: pembangunan plugin dari source (`install_from_github_source`, `install_via_github`, `plugin_source_root`, CLI `plugin install --from-source`, dan opsi `from_source` di RPC/WebUI) dihapus. Plugin hanya dipasang dari aset GitHub Release atau path binary lokal.
- **Pemasangan generik** (sudah ada, dipertahankan): dari `owner/repo` (aset GitHub Release untuk target platform, diverifikasi dengan `SHA256SUMS` rilis) atau dari path binary lokal. Setelah dipasang, plugin menjelaskan dirinya sendiri lewat manifest-nya (`mono.plugin.toml`: nama, ikon, kontribusi) dan `status --json` (rahasia yang dibutuhkan, pairing, `config_schema`).
- **Setelan `plugin_catalog_url`** (opsional, kosong secara bawaan; pengguna atau komunitas meng-host katalog sendiri): URL dokumen katalog JSON. Bila diisi, `marketplace.catalog`, CLI `monoharness plugin catalog`, dan tab Plugin di WebUI menampilkan entrinya dengan tombol pasang; bila kosong, hanya pemasangan dari `owner/repo` atau path yang tersedia.
- **Format katalog sederhana** (`schema_version: 2`): per entri `id`, `repo` (`owner/repo`), `display_name` dan `summary` per bahasa, `icon_svg` opsional, `kind`. Katalog tidak dipercaya untuk keamanan: integritas tetap dari `SHA256SUMS` rilis, dan izin dari Guardrails.
- **Concierge**: `plugin.manage` untuk id yang belum terpasang mengembalikan `NOT_INSTALLED` dengan petunjuk memasang (dari katalog bila id ada di sana), tidak lagi mendaftarkan otomatis.
- `scripts/check-architecture.py` menghapus pengecualian file katalog; nama plugin resmi tidak boleh muncul di mana pun di kode produksi kernel, gateway, dan web shell.

## Impact

- Spesifikasi: `official-plugin-marketplace` (diubah besar).
- Kode: `gateway::marketplace`, `gateway::plugin_presets` (dihapus), `gateway::owner::marketplace`, `gateway::concierge::plugin_manage`, `gateway::config_schema`, `gateway::provider`, `gateway::plugins`, `gateway::supervisor`, `cli::commands::plugin`, `web::plugin_ui`, tab Plugin di web shell, `scripts/check-architecture.py`.
- Repo lain: MonoSaaS meng-host `catalog.json` kurasi dan mengisi `plugin_catalog_url` tenant (perubahan terpisah di MonoSaaS). Plugin resmi memastikan `status --json` dan manifest-nya lengkap (telegram, whatsapp, workspace, web-search).
- Baris produksi `crates/gateway` turun ~700 dan total ~860.
