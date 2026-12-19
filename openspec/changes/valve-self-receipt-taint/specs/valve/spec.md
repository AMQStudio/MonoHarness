# valve Delta Spec

## ADDED Requirements

### Requirement: Receipt state gateway sendiri tidak menaikkan taint
Valve SHALL NOT menaikkan taint giliran untuk receipt alat `system.*` yang hanya membaca state gateway sendiri, dan SHALL mengirim penolakan ke model sebagai receipt terstruktur dengan alasan yang bisa dibaca.

#### Scenario: Owner membuat bot baru dengan valve enforcing
- **WHEN** owner meminta bot baru dan agen lebih dulu memanggil `system.soul_manage` (list) dan `system.config_inspect`
- **THEN** aksi `system.soul_manage` (create) berikutnya tidak ditolak dengan `taint_blocked`
