# Tasks: memory-auto-injection

## 1. Hapus tool baca memori dari runtime dan prompt

- [x] 1.1 Hapus modul `core::turn::context_emit::memory_recall` dan cabang aksi `memory.recall` di `core::turn::actions` serta `core::turn::context_emit`. Verifikasi: `cargo test -p monoharness-core context_plan_c5`.
- [x] 1.2 Hapus referensi dan skema tool `memory.recall` dari `reason::render`, `valve::valve`, `valve::snapshot`, dan `web::routes::turn_driver`, lalu perbarui golden prompt di `reason`. Verifikasi: `cargo test -p monoharness-reason render_tests && cargo test -p monoharness-valve`.

## 2. Terapkan aturan injeksi otomatis di core dan reason

- [x] 2.1 Batasi pemicu recall otomatis di `core::turn::context_emit` hanya pada awal giliran head, awal tugas thread, dan pesan baru ke thread (bukan setiap langkah tool), dengan kueri dari pesan terbaru/brief + judul tugas serta filter audiens `VisibleScope` sebelum pemeringkatan. Verifikasi: `cargo test -p monoharness-core gate_recall_c3`.
- [x] 2.2 Terapkan ambang relevansi minimum, deduplikasi terhadap `EventId` yang sudah ada di konteks kerja aktif, skala batas maksimum item berdasarkan jendela konteks model aktif, dan penyisipan hasil recall sebagai pesan baru di akhir konteks kerja tanpa mengubah prefix statis. Verifikasi: `cargo test -p monoharness-core context_plan_c5 && cargo test -p monoharness-reason render_tests`.

## 3. Dokumentasi, eval gate, dan anggaran baris

- [x] 3.1 Catat penghapusan tool `memory.recall` dan reset snapshot `AutoRecallTriggerState` di `CHANGELOG.md` bagian `Breaking changes`. Verifikasi: tinjau entri `CHANGELOG.md` dan `openspec validate memory-auto-injection --strict`.
- [ ] 3.2 Jalankan seluruh eval gate (`eval-gates-and-line-budget`: privacy, recall, speak/silent, cost, line budget) bersama `bash scripts/ci-local.sh --full`. Verifikasi: semua gate lulus tanpa regresi recall maupun privasi.
- [x] 3.3 Konfirmasi anggaran baris produksi (`line budget`) turun dibanding baseline sebelum perubahan. Verifikasi: laporan gate `line budget` menunjukkan penurunan bersih baris produksi pada `core`, `reason`, dan `valve`.
