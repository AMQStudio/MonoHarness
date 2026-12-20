# Proposal: line-budget-report

## Ringkasan

Mengubah pemeriksaan anggaran baris kode produksi (`scripts/check-line-budget.py`) dari gerbang CI yang memblokir menjadi laporan informatif non-blocking yang menampilkan jumlah baris per crate dan `web/src` beserta delta terhadap `git merge-base HEAD origin/main` (fallback ke `main`, lalu tanpa delta). Berkas baseline `ci/line-budget.json` dan mode `--update-baseline` dihapus.

## Motivasi

Keputusan pemilik (2026-12-21):
- Gerbang jumlah baris mentah jarang dipakai pada proyek besar.
- Perubahan pemformatan otomatis (seperti `rustfmt`) memicu kegagalan palsu karena menambah baris.
- Batas baris yang memblokir mendorong pemadatan kode yang menurunkan keterbacaan.

## Ruang Lingkup

- **Spec `eval-gates`**: memodifikasi requirement anggaran baris kode produksi (menjadi laporan non-blocking) dan requirement pembaruan baseline (hanya berlaku untuk baseline evaluasi).
- **Skrip & tes**: memperbarui `scripts/check-line-budget.py` dan `scripts/test_line_budget.py`.
- **CI & dokumentasi**: menghapus `ci/line-budget.json`, memperbarui `.github/workflows/ci.yml`, `scripts/ci-local.sh`, `docs/conformance.md`, `CONTRIBUTING.md`, dan `CHANGELOG.md`.

## Di Luar Ruang Lingkup

Gerbang evaluasi offline (`privacy`, `recall`, `speak/silent`, `cost`) dan berkas baseline `crates/conformance/fixtures/eval/baselines.json` tetap memblokir di CI.
