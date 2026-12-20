# Change: Gerbang evaluasi otomatis dan anggaran baris kode per crate di CI

## Why

Penyederhanaan arsitektur Tahap 1 akan menyentuh hampir seluruh crate runtime dan frontend. Tanpa pengukuran otomatis yang berjalan di setiap PR, penyederhanaan berisiko menurunkan kualitas privasi, recall memori, ketepatan keputusan speak/silent, efisiensi biaya token, atau justru menambah kompleksitas baris kode.

Perubahan ini menambahkan lima gerbang evaluasi deterministik beserta baseline yang tercatat dari `main` saat ini dan mengikatnya ke `scripts/ci-local.sh --full` serta GitHub Actions CI, sehingga setiap langkah Tahap 1 berikutnya terukur dan regresi langsung diblokir sebelum merge.

## What Changes

- **Gerbang Privasi**: skenario DM dan grup lintas audiens harus menunjukkan `0` kebocoran, memanfaatkan ulang uji non-interferensi yang sudah ada di `monoharness-conformance` (`C-MUST-01`) dan `monoharness-core` (`VisibleScope`).
- **Gerbang Recall**: memindahkan subset kecil dataset evaluasi tetap dari `monoharness-lab` ke fixture `monoharness-conformance` dan memastikan `hit@k` tidak turun di bawah baseline tercatat.
- **Gerbang Speak/Silent**: fixture percakapan grup dan DM di `monoharness-conformance` yang memastikan akurasi keputusan bicara vs diam tidak turun di bawah baseline tercatat.
- **Gerbang Biaya**: tugas terskrip standar yang mencatat total token, tingkat cache hit, dan jumlah panggilan model, lalu gagal bila metrik memburuk lebih dari `5%` dibanding baseline.
- **Anggaran Baris Kode**: skrip penghitung baris kode produksi Rust per crate (tidak termasuk `tests/` dan modul `#[cfg(test)]`) serta TypeScript di `web/src` (tidak termasuk berkas tes), dibandingkan terhadap berkas anggaran di repositori; gagal bila ada angka yang naik.
- **Tata Kelola Baseline**: baseline direkam sekali dari `main` dan hanya diperbarui secara sengaja lewat prosedur eksplisit, tidak pernah ditimpa otomatis oleh CI.

## Impact

- **Crate & skrip terdampak**: `monoharness-conformance` (runner dan fixture gerbang evaluasi), `scripts/` (skrip pemeriksaan anggaran baris), `scripts/ci-local.sh` (`--full` dan `--job`), dan `.github/workflows/ci.yml`.
- **Tidak mengubah perilaku runtime**: hanya menambah pengujian regresi, fixture, baseline, dan gerbang CI.
- **Prasyarat**: wajib lulus dan diarsipkan sebelum langkah `prune-workspace` dimulai.
