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
Manifest plugin SHALL mendukung `[contributes.ui]`, `[contributes.capabilities.<id>]` dengan `kind` dan `spill`, `[contributes.channel]`, `[contributes.events]` (`observe`, `hooks`), dan `activation_events`. Surface UI adalah `sidebar_views`, `status_bar`, `settings_sections`, `commands`, `chat_panels`, `message_parts`, dan `composer_actions`; surface lain MUST ditolak dengan menyebut namanya. Manifest tanpa `contributes` MUST tetap valid.

#### Scenario: Adaptor kanal mendeklarasikan awalan place sendiri
- **WHEN** plugin kanal mendeklarasikan `place_prefixes = ["tg:"]` dan `text_path = "text"`
- **THEN** gateway mengenali place berawalan `tg:` sebagai kanal plugin tersebut dan merender teks pesan dari `text`, tanpa daftar awalan bawaan di kode

#### Scenario: Hook tidak bisa memperluas izin
- **WHEN** hook plugin mengembalikan `allow` untuk aksi yang ditolak Guardrails
- **THEN** aksi tetap ditolak dan hasil hook dicatat sebagai diabaikan

#### Scenario: Surface right_panels
- **WHEN** manifest masih mendeklarasikan `right_panels`
- **THEN** pemuatan manifest gagal dengan pesan yang menyebut `right_panels` dan menunjuk ke `chat_panels`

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

### Requirement: Declared before-action hooks run and can only refuse
Before dispatching an action the gateway SHALL ask every enabled plugin that declares a
`guardrails.before_action` hook for that capability, all at the same time and within each hook's time limit.
A `deny` SHALL produce a refused receipt. An `allow` SHALL never overturn a Guardrails refusal. On timeout or
plugin failure the hook's declared `on_failure` (`allow` by default, or `deny`) SHALL apply and be recorded.
A manifest that declares any other hook event MUST be refused when it is loaded.

#### Scenario: Plugin denies an action
- **WHEN** Guardrails allow an action and a matching hook answers `deny`
- **THEN** the action is not dispatched and the model receives a refused receipt with the plugin's reason

#### Scenario: Protective hook does not answer
- **WHEN** a hook with `on_failure = "deny"` does not answer within its time limit
- **THEN** the action is refused and the timeout is recorded

#### Scenario: Ordinary hook does not answer
- **WHEN** a hook without `on_failure` does not answer within its time limit
- **THEN** the action continues, and the timeout is recorded

### Requirement: Tool results can declare how they are shown
A tool result MAY carry `display` items of type `diff`, `terminal` or `file`. The shell SHALL render items by type alone, for every plugin equally, and MUST treat their content as untrusted text. A result with no valid item SHALL show its raw content.

#### Scenario: Third-party plugin edits a file
- **WHEN** a third-party plugin returns a valid `diff` item
- **THEN** the turn shows the changed-files card and the Changes tab without any change in the web shell

#### Scenario: Markup inside output
- **WHEN** a `terminal` item contains HTML or terminal escape codes
- **THEN** the page shows them as harmless text or removes the codes, and nothing executes

#### Scenario: Unknown type
- **WHEN** an item has a type outside the closed set
- **THEN** the item is dropped with a log entry and the raw result stays available

### Requirement: A plugin can attach one context to a conversation
A plugin view MAY send `mono:set_context` with a label and an opaque value of at most 4 KiB after a user action in that view. The host SHALL keep at most one context per plugin and conversation, SHALL return the value only to that plugin, and MUST NOT accept a context from a tool result, a message or the model.

#### Scenario: Context reaches the plugin
- **WHEN** a conversation has a context from a plugin and the assistant calls one of that plugin's capabilities
- **THEN** the call carries the value beside its payload, and calls to other plugins do not

#### Scenario: Model invents a context
- **WHEN** the model writes a `context` field in a call payload
- **THEN** the plugin receives the stored context, or none, and the invented one has no effect

#### Scenario: Context changes while an approval waits
- **WHEN** the user changes or removes the context before answering an approval of that plugin
- **THEN** the approval is no longer valid and nothing runs
