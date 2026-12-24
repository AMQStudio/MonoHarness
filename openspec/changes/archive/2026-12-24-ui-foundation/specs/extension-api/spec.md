## MODIFIED Requirements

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
