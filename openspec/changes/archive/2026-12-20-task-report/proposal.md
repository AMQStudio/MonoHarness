# Change: Laporan tugas terstruktur (`TaskReport`) dan fallback tanpa model

## Why

Saat ini delegasi antar-soul di `gateway::owner::delegations` dan `gateway::souls` hanya menghasilkan string bebas terpotong (`bounded_result_summary`), sementara pekerjaan latar di `core::turn::logical` mengembalikan pointer event mentah tanpa struktur hasil yang seragam. Akibatnya peminta tugas tidak mendapat ringkasan terstruktur tentang artefak, keputusan, sisa pekerjaan/risiko, maupun pelajaran, dan saat tugas berhenti mendadak (konteks penuh, anggaran habis, timeout, atau crash) peminta hanya melihat kegagalan kasar tanpa jejak apa yang sudah tercapai.

Setiap tugas delegasi dan pekerjaan latar harus ditutup dengan satu `TaskReport` terstruktur yang ditulis di konteks yang sama (tanpa panggilan ringkasan ekstra), disertai mekanisme fallback deterministik dari log saat model tidak bisa menyelesaikannya. Kontrak ini langsung berlaku untuk delegasi antar-soul dan pekerjaan latar saat ini, dan menjadi fondasi yang dipakai oleh coordinator/thread hands di tahap berikutnya.

## What Changes

- Mendefinisikan tipe terstruktur `TaskReport` di `protocol` dan `core` dengan field: `status`, `result`, `artifacts`, `decisions`, `remaining_work_or_risks`, `lessons`, dan `event_refs` (daftar `EventId` acuan ke log tugas).
- Mewajibkan setiap delegasi antar-soul dan pekerjaan latar menutup tugas dengan menulis `TaskReport` di dalam konteks kerja yang sama (memanfaatkan prompt cache yang sudah hangat, tanpa panggilan model ringkasan terpisah).
- Menyediakan pembuat fallback `TaskReport` deterministik dari log event tanpa memanggil model ketika tugas tidak bisa selesai normal (konteks penuh, anggaran habis, timeout, atau crash), dengan `status = "incomplete"`, daftar pemanggilan tool terakhir, artefak yang sudah tercatat, dan `event_refs`.
- Memastikan peminta tugas (soul pengirim delegasi atau giliran pemanggil pekerjaan latar) hanya menerima `TaskReport`, tidak pernah menerima transkrip penuh; detail lebih lanjut dapat ditarik dari log melalui `event_refs`.
- Mengalirkan field `lessons` beserta sumbernya ke jalur refleksi akhir tugas untuk Learning.

## Impact

- **Crate & modul terdampak**: `protocol` (definisi `TaskReport`), `core` (`turn::logical`, `turn::actions`, `event::types`, `turn::sleep_and_beliefs`), `gateway` (`owner::delegations`, `souls`, `governance::jobs`), `web` (`routes::approvals` / `delegations_handler`, `web/src/api/types`).
- **Spec terdampak**: `multi-agent-coordination`.
- **Breaking changes (kebijakan pra-rilis, tanpa migrasi — data lama di-reset)**:
  - Field string `result_summary` pada rekaman `DelegationTask` (`gateway::souls`), event penyelesaian pekerjaan latar (`core::turn::logical`), dan tipe `Delegation` di WebUI diganti dengan objek terstruktur `TaskReport`. Jurnal delegasi lama di-reset tanpa migrasi.
  - Seluruh breaking change dicatat di `CHANGELOG.md` pada bagian `Breaking changes`.
