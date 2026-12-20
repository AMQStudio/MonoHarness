# Tasks: task-report

## 1. Definisi TaskReport dan pembuat fallback deterministik

- [x] 1.1 Tambahkan tipe terstruktur `TaskReport` di `protocol` (`status`, `result`, `artifacts`, `decisions`, `remaining_work_or_risks`, `lessons`, `event_refs`) dan sertakan dalam event penutupan tugas di `core::event`. Verifikasi: `cargo test -p monoharness-protocol && cargo test -p monoharness-core`.
- [x] 1.2 Implementasikan fungsi deterministik `build_fallback_task_report` di `core` yang menyusun laporan `status = "incomplete"` (pemanggilan tool terakhir, artefak tercatat, `event_refs`) langsung dari log event tanpa memanggil model saat konteks penuh, anggaran habis, timeout, atau crash. Verifikasi: `cargo test -p monoharness-core fallback_task_report`.

## 2. Integrasi pada delegasi antar-soul, pekerjaan latar, dan WebUI

- [x] 2.1 Perbarui `core::turn::logical` agar pekerjaan latar menutup dengan `TaskReport` dalam konteks yang sama (atau fallback bila gagal) dan hanya meneruskan `TaskReport` ke giliran peminta, serta meneruskan `lessons` ke jalur Learning. Verifikasi: `cargo test -p monoharness-core`.
- [x] 2.2 Perbarui `gateway::owner::delegations`, `gateway::souls`, dan tipe `Delegation` di `web` untuk menyimpan serta mengembalikan `TaskReport` (menggantikan string datar `result_summary`) dengan fallback deterministik saat timeout/restart. Verifikasi: `cargo test -p monoharness-gateway soul_isolation_tests && cargo test -p monoharness-gateway webui_first_tests`.

## 3. Dokumentasi, eval gate, dan anggaran baris

- [x] 3.1 Catat penggantian `result_summary` dengan `TaskReport` dan reset jurnal delegasi lama di `CHANGELOG.md` bagian `Breaking changes`. Verifikasi: tinjau entri `CHANGELOG.md` dan `openspec validate task-report --strict`.
- [ ] 3.2 Jalankan seluruh eval gate (`eval-gates-and-line-budget`: privacy, recall, speak/silent, cost, line budget) bersama `bash scripts/ci-local.sh --full`. Verifikasi: semua gate lulus tanpa regresi.
- [ ] 3.3 Konfirmasi anggaran baris produksi (`line budget`) tetap turun atau tidak melebihi batas tahap setelah pembersihan jalur ringkasan lama. Verifikasi: laporan gate `line budget` lulus.
