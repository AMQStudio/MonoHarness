# config-reload Delta Spec

## ADDED Requirements

### Requirement: Hot reload registry model atomik dan fail-closed
`config.reload` SHALL membangun ulang registry `models.toml` penuh, memvalidasinya, lalu menukarnya secara atomik; bila validasi gagal registry lama MUST tetap aktif dan galat dikembalikan. Request yang sedang berjalan SHALL memakai snapshot registry lama. `ReloadReport` SHALL memuat alias yang ditambah dan dipensiunkan.

#### Scenario: Urutan rute diubah lalu reload
- **WHEN** operator menukar urutan rute alias lalu menjalankan `/reload`
- **THEN** request baru memakai urutan baru tanpa restart dan sesi serta soul tidak berubah

#### Scenario: Reload dengan registry rusak
- **WHEN** registry hasil edit memuat provider tak dikenal
- **THEN** reload gagal, registry lama tetap melayani, dan galat `unknown_provider` dilaporkan
