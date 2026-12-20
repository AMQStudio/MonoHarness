# slim-core-harness Delta Spec

## ADDED Requirements

### Requirement: Satu buku komitmen deterministik di core
`ExpectationBook` di `core` SHALL menjadi satu-satunya buku yang melacak semua item tunggu (jadwal berulang, pemicu event beserta kondisi, janji, persetujuan tertunda, pertanyaan ke pengguna, delegasi tunggu, pekerjaan latar, dan jadwal konsolidasi) dengan mempertahankan semantik `ExpectKind` (`Effect`, `Response`, `Wait`, `Promise`, `Goal`, `Monitor`, `PendingApproval`). Sistem SHALL NOT memelihara penyimpanan cron, daftar janji, atau peta tunggu paralel di `gateway` maupun `web`.

#### Scenario: Jadwal concierge disimpan dan dipicu dari ExpectationBook
- **WHEN** pengguna membuat jadwal berulang melalui concierge dengan zona waktu IANA
- **THEN** jadwal dicatat sebagai komitmen berulang di `ExpectationBook`, muncul pada daftar jadwal/pekerjaan, dan waktu bangun berikutnya dihitung oleh `ExpectationBook::next_due` tanpa berkas cron terpisah

#### Scenario: Pertanyaan dan janji dibaca langsung dari ExpectationBook
- **WHEN** klien WebUI memanggil daftar pertanyaan aktif atau janji terbuka
- **THEN** `web` mengembalikan proyeksi langsung dari `ExpectationBook` tanpa memindai ulang log event mentah dan tanpa peta pertanyaan terpisah

### Requirement: Buku komitmen bebas dari kalibrator statistik yang tidak dibaca keputusan
`ExpectationBook` SHALL NOT menyimpan struktur kalibrator atau statistik yang tidak digunakan oleh keputusan runtime (`WakeGateCalibrator`, `PlaceDistanceStats`, `ResponseLatencyTracker`). Jendela tunggu respons MUST menggunakan nilai latensi deklarasi body atau nilai default tetap.

#### Scenario: Jendela respons memakai deklarasi body secara deterministik
- **WHEN** `core` membuka ekspektasi `Response` untuk aksi komunikatif pada sebuah place
- **THEN** batas waktu respons ditentukan langsung dari `typical_latency_ms` deskriptor body atau default tetap tanpa memperbarui sketsa latensi maupun statistik jarak balasan
