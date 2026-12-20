# Design: Laporan tugas terstruktur (`task-report`)

## Konteks Implementasi Saat Ini (Temuan CodeGraph)

1. **Delegasi antar-soul (`gateway::owner::delegations`, `gateway::souls`)**:
   - `GatewayOwner::dispatch_delegation_task` mengirim tugas lewat `turn_submit_delegated_to_soul` lalu meluncurkan `spawn_delegation_watcher` (`watch_delegation_completion`).
   - Saat selesai atau timeout, `watch_delegation_completion` menyimpan string datar melalui `SoulRegistry::set_task_state` dengan `bounded_result_summary`, dan `web::routes::approvals::delegations_handler` mengembalikan `Delegation.result_summary` ke klien.
   - Pengujian terkait: `gateway` `soul_isolation_tests` dan `webui_first_tests` (`delegation_completes_with_deterministic_result_summary`).

2. **Pekerjaan latar (`core::turn::logical`, `gateway::governance::jobs`)**:
   - `core::turn::logical` melacak `WAIT_BACKGROUND` dan `BACKGROUND_COMPLETED` melalui `Progress::apply` dengan `result_event_id` dan potongan bukti (`evidence`).
   - Belum ada kontrak laporan terstruktur maupun fallback deterministik saat tugas berhenti karena batas konteks, anggaran, atau crash.

## Desain Target

### 1. Skema `TaskReport`
Didefinisikan di `protocol` agar dipakai bersama oleh `core`, `gateway`, dan `web`:
- `status`: `completed | incomplete | failed | cancelled`
- `result`: ringkasan hasil akhir tugas
- `artifacts`: daftar artefak yang dihasilkan (id, jenis, path/pointer)
- `decisions`: daftar keputusan penting yang diambil selama tugas
- `remaining_work_or_risks`: pekerjaan tersisa, hambatan, atau risiko yang belum selesai
- `lessons`: daftar pelajaran/kandidat heuristik beserta sumber `EventId` (masukan bagi refleksi Learning)
- `event_refs`: daftar `EventId` referensi ke log event tugas untuk penelusuran detail on-demand

### 2. Penulisan dalam konteks yang sama
- Prompt akhir tugas delegasi dan pekerjaan latar menginstruksikan model menutup giliran dengan menghasilkan `TaskReport` di konteks kerja yang sama (sehingga prefix prompt cache tetap hit dan tidak memicu panggilan model ringkasan tambahan).
- `core::turn::logical` memvalidasi dan menyimpan `TaskReport` pada event penutupan tugas.

### 3. Fallback deterministik tanpa model
- Fungsi murni `build_fallback_task_report(events, reason)` di `core` membaca rentang event tugas dari log ketika tugas terhenti sebelum menulis laporan (konteks penuh, anggaran habis, timeout, crash, atau rekonsiliasi saat boot ulang).
- Fallback menetapkan `status = "incomplete"`, menyusun `result` dari alasan berhenti + ringkasan status terakhir, mengisi `artifacts` dari event artefak yang sudah tercatat, merangkum pemanggilan tool terakhir, dan menyertakan `event_refs` relevan — tanpa memanggil model apa pun.

### 4. Isolasi laporan ke peminta dan kesiapan thread hands
- Peminta tugas (`gateway::owner::delegations` untuk soul pengirim, serta giliran pemanggil di `core::turn::logical` untuk pekerjaan latar) hanya menerima `TaskReport`, tidak pernah menerima transkrip penuh tugas.
- Jika peminta butuh rincian teknis (misalnya isi output tool penuh), ia menarik event tertentu berdasarkan `event_refs`.
- Arsitektur coordinator/thread hands di tahap lanjutan langsung memakai kontrak `TaskReport` dan `build_fallback_task_report` yang sama tanpa merancang ulang format laporan.
