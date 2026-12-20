# Tasks: harness-architecture

Setiap langkah Tahap 1 diimplementasikan melalui perubahan OpenSpec tersendiri secara berurutan. Setiap langkah wajib lulus `scripts/ci-local.sh --full`, E2E paritas produksi, dan gerbang evaluasi sebelum digabungkan dan diarsipkan.

## 1. Tahap 1 — Penyederhanaan di Rust

- [x] 1.1 Gerbang evaluasi (privasi, recall, speak/silent, biaya) dan pemeriksaan anggaran baris kode produksi per crate di CI. Verifikasi: change `eval-gates-and-line-budget` archived.
- [x] 1.2 Pangkas workspace: keluarkan `crates/lab` ke workspace Cargo sendiri, embedder 6 -> 3, indeks vektor 3 -> 1 (flat), dan hapus kode tanpa pemanggil. Verifikasi: change `prune-workspace` archived.
- [x] 1.3 Satukan seluruh status tunggu (jadwal, catatan persetujuan, delegasi, job, pertanyaan/janji) ke satu buku Commitment di `monoharness-core`. Verifikasi: change `commitment-single-book` archived.
- [x] 1.4 Terapkan aturan injeksi memori otomatis (waktu pencarian, kueri, ambang relevansi, deduplikasi, tambah di akhir konteks kerja tanpa menulis ulang prefiks stabil). Verifikasi: change `memory-auto-injection` archived.
- [x] 1.5 Pindahkan pelipatan giliran sepenuhnya ke sisi klien; server `monoharness-web` hanya mengalirkan event. Verifikasi: change `client-only-turn-fold` archived.
- [x] 1.6 Wajibkan Report terstruktur di akhir tugas thread beserta fallback Report deterministik tanpa model dari Event Log. Verifikasi: change `task-report` archived.
- [x] 1.7 Tambahkan fallback tidur malam (03:00 waktu lokal setelah 24 jam tanpa tidur), batas biaya harian otomatis, catatan log aktivitas, dan satu sakelar nonaktif. Verifikasi: change `sleep-schedule` archived.
- [x] 1.8 Pisahkan Plugin dan server MCP di manifest, konfigurasi, UI, dan dokumentasi. Verifikasi: change `plugin-mcp-separation` archived.
- [x] 1.9 Ganti codec biner manual event dan snapshot di `monoharness-core` dengan codec `serde` (reset state lama sesuai kebijakan pra-rilis). Verifikasi: change `serde-state-codecs` archived.
- [x] 1.10 Sederhanakan Guardrails menjadi dua tingkat kepercayaan (`Untrusted`, `Trusted`) dan tabel `allow`/`ask`/`deny` tanpa solver SMT sambil mempertahankan karantina tiga pintu. Verifikasi: change `guardrails-two-trust-levels` archived.

## 2. Keputusan bahasa setelah Tahap 1

- [x] 2.1 Keputusan pemilik: kernel tetap Rust, tanpa spike penulisan ulang Go. Alasan: build inkremental setelah satu edit 3–4 detik dan siklus edit-uji satu crate ~8 detik (mold + sccache), sedangkan penulisan ulang ~133 ribu baris tidak memberi penghematan baris maupun keamanan tipe. Bagian yang ingin ditulis dalam bahasa lain dibuat sebagai plugin. Verifikasi: catatan keputusan ini.
