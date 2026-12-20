# extension-api Specification

## Purpose

Kontrak yang sama untuk semua plugin: manifest `contributes` (UI, capability, kanal, event), route generik `/api/plugins/{id}/…`, bridge UI `mono:*`, event host lewat Waist-2, dan layanan host. Kernel, gateway, dan web shell tidak menyebut plugin tertentu.

## Requirements

### Requirement: Kernel dan web shell netral terhadap plugin
Kode produksi kernel, gateway, dan web shell MUST NOT menyebut id plugin, nama capability milik plugin, atau kode error milik plugin. Perilaku yang berbeda per plugin SHALL berasal hanya dari manifest plugin dan katalog data. `scripts/check-architecture.py` MUST gagal bila aturan ini dilanggar.

#### Scenario: Gerbang CI menolak nama plugin di kernel
- **WHEN** kode produksi di `crates/core/src` menambahkan pengecekan `capability_id == "workspace.run"`
- **THEN** `python3 scripts/check-architecture.py` keluar dengan kode bukan nol dan menyebut berkas serta baris pelanggarannya

#### Scenario: Plugin pihak ketiga setara dengan plugin resmi
- **WHEN** plugin pihak ketiga mendeklarasikan `chat_panels`, `message_parts`, capability `kind = "exec"`, dan langganan `session.deleted` di manifest-nya
- **THEN** WebUI menampilkan panel dan part-nya, kernel memperlakukan capability-nya seperti capability exec lain, dan plugin menerima event `session.deleted`, tanpa perubahan kode di MonoHarness

### Requirement: Manifest contributes yang seragam
Manifest plugin SHALL mendukung `[contributes.ui]` (`sidebar_views`, `right_panels`, `status_bar`, `settings_sections`, `commands`, `chat_panels`, `message_parts`, `composer_actions`), `[contributes.capabilities.<id>]` dengan `kind` dan `spill`, `[contributes.channel]` untuk adaptor kanal, `[contributes.events]` (`observe`, `hooks`), dan `activation_events`. Manifest tanpa bagian `contributes` MUST tetap valid dan plugin berjalan tanpa kontribusi UI.

#### Scenario: Adaptor kanal mendeklarasikan awalan place sendiri
- **WHEN** plugin kanal mendeklarasikan `place_prefixes = ["tg:"]` dan `text_path = "text"`
- **THEN** gateway mengenali place berawalan `tg:` sebagai kanal plugin tersebut dan merender teks pesan dari `text`, tanpa daftar awalan bawaan di kode

#### Scenario: Hook tidak bisa memperluas izin
- **WHEN** hook plugin mengembalikan `allow` untuk aksi yang ditolak Guardrails
- **THEN** aksi tetap ditolak dan hasil hook dicatat sebagai diabaikan

### Requirement: Layanan host dan route generik yang sama untuk semua plugin
Host SHALL menyediakan untuk setiap plugin: storage dan blob per plugin, secrets, penjadwal lewat buku Commitment, notifikasi, log, konteks tema/bahasa/soul/sesi, dan bridge UI (`mono:invoke`, `mono:context`, `mono:open_panel`, `mono:insert_ref`, `mono:preview`, `mono:event`). Route HTTP untuk plugin MUST hanya berbentuk `/api/plugins/{id}/…`; route khusus satu plugin MUST NOT ada.

#### Scenario: Unduhan blob plugin dengan Range
- **WHEN** WebUI meminta `GET /api/plugins/workspace/blob/{handle}` dengan header `Range: bytes=0-1023`
- **THEN** host mengambil blob lewat `blob/get` Waist-2 dan membalas `206 Partial Content` dengan 1024 byte pertama

#### Scenario: Plugin mati, fitur plugin gagal tertutup
- **WHEN** plugin yang menyumbang `chat_panels` terputus
- **THEN** panelnya tidak ditampilkan dan route `/api/plugins/{id}/…` membalas `503` dengan kode `plugin_unavailable`, tanpa data cadangan dari kernel

### Requirement: Artifact dan file workspace sepenuhnya milik plugin workspace
MonoHarness MUST NOT memuat route, store, komponen UI, atau slice state khusus artifact maupun file workspace. Tool internal kernel untuk membaca output tool yang di-spill SHALL bernama `receipt.read`.

#### Scenario: Menghapus sesi membersihkan artifact lewat event
- **WHEN** pengguna menghapus sebuah sesi
- **THEN** kernel menerbitkan event `session.deleted` dan plugin yang melanggannya membersihkan datanya sendiri, tanpa web shell memanggil capability plugin apa pun
