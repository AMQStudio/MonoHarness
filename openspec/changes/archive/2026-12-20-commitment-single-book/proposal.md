# Change: Satu buku komitmen di core untuk semua yang menunggu

## Why

Saat ini MonoHarness sudah memiliki satu buku ekspektasi deterministik di `core` (`ExpectationBook` dengan `ExpectKind`: `Effect`, `Response`, `Wait`, `Promise`, `Goal`, `Monitor`, `PendingApproval`), tetapi lima jalur tunggu lain tetap hidup terpisah di luar `core`:
- Jadwal concierge di `gateway` menyimpan berkas cron sendiri (`PersistedSchedule`).
- Persetujuan (`approval`) disimpan rangkap di peta `pending` milik `valve::approvals`, lapisan `gateway::governance::approvals`, dan rute `web::routes::approvals`, terpisah dari `ExpectKind::PendingApproval` di `core`.
- Delegasi antar-soul (`gateway::owner::delegations` dan `gateway::souls`) menyimpan daftar tugas tunggu sendiri.
- Pekerjaan latar (`gateway::governance::jobs`) dan rute pertanyaan/janji di `web` (`web::routes::questions`, `web::routes::promises`) memelihara penyimpanan memori terpisah atau memindai ulang event mentah.

Selain itu, `ExpectationBook` menyimpan beberapa kalibrator dan statistik (`WakeGateCalibrator`, `PlaceDistanceStats`, `ResponseLatencyTracker`) yang menambah kompleksitas state dan snapshot padahal tidak lagi menggerakkan keputusan produksi atau dapat diganti dengan nilai tetap dari deskriptor body. Menyatukan seluruh jalur tunggu ke satu buku komitmen di `core` memangkas duplikasi state, menghilangkan ketidaksinkronan status antara runtime dan WebUI, serta menurunkan anggaran baris kode.

## What Changes

- Menjadikan `ExpectationBook` di `core` sebagai satu-satunya sumber kebenaran untuk segala hal yang menunggu: jadwal berulang, pemicu event beserta kondisi, janji (`Promise`), kartu persetujuan (`PendingApproval`), pertanyaan ke pengguna (`Wait`/`Response`), delegasi dan tugas latar yang sedang menunggu, serta jadwal konsolidasi tidur.
- Mempertahankan semantik `ExpectKind` yang ada (`Effect`, `Response`, `Wait`, `Promise`, `Goal`, `Monitor`, `PendingApproval`) tanpa menambah varian duplikat.
- Memindahkan jadwal concierge `gateway` ke `ExpectationBook` sebagai komitmen berulang (`Monitor`/`Promise` dengan `RecurrenceSpec`) dan menghapus penyimpanan cron terpisah.
- Menyatukan catatan persetujuan menjadi satu rekaman `ExpectKind::PendingApproval` di `ExpectationBook`; `valve::approvals` hanya menangani validasi kriptografi grant dan batas kuota tanpa menyimpan salinan peta pending terpisah, sementara pola UI kartu persetujuan di WebUI tetap sama.
- Memproyeksikan delegasi tunggu, pekerjaan tata kelola (`jobs`), pertanyaan aktif (`questions`), dan daftar janji (`promises`) langsung dari `ExpectationBook` tanpa peta paralel di `gateway` maupun `web`.
- Menghapus kalibrator dan statistik di `ExpectationBook` yang tidak dibaca oleh keputusan produksi (`WakeGateCalibrator`, `PlaceDistanceStats`, dan `ResponseLatencyTracker` / `LatencySketch`), mengganti jendela tunggu respons dengan nilai deklarasi body atau default tetap.

## Impact

- **Crate & modul terdampak**: `core` (`expectations`, `state`, `turn::inbound`, `turn::context_emit`, `ledger`), `valve` (`approvals`, `valve`), `gateway` (`concierge::schedule_manage`, `governance::approvals`, `governance::jobs`, `owner::delegations`, `souls`, `runtime`), `web` (`routes::approvals`, `routes::promises`, `routes::questions`, `routes::sessions`).
- **Spec terdampak**: `slim-core-harness`, `hitl-governance`.
- **Breaking changes (kebijakan pra-rilis, tanpa migrasi — data lama di-reset)**:
  - Format snapshot `ExpectationBook` berubah karena penghapusan field kalibrator (`response_latency`, `place_distances`, `wake_gate`) dan penyimpanan terpadu untuk jadwal, delegasi, serta pertanyaan. Data snapshot lama di-reset.
  - Berkas penyimpanan jadwal terpisah milik concierge (`schedules.json`) dan peta pending persetujuan terpisah dihapus; data jadwal dan approval lama tidak dimigrasikan.
  - Bentuk respons internal rute `/api/promises`, `/api/jobs`, `/api/schedules`, `/api/questions`, dan `/api/approvals` diselaraskan ke proyeksi tunggal `ExpectationBook` (pola kartu approval di WebUI tetap sama).
  - Seluruh breaking change dicatat di `CHANGELOG.md` pada bagian `Breaking changes`.
