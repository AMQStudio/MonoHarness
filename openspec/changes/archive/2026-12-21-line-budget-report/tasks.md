# Tasks: line-budget-report

## 1. Spesifikasi

- [x] 1.1 Perbarui spec `eval-gates` agar perhitungan baris kode produksi menjadi laporan non-blocking sementara gerbang evaluasi (privasi, recall, speak/silent, biaya) tetap memblokir. Verifikasi: `openspec validate line-budget-report --strict`.

## 2. Skrip dan Tes

- [x] 2.1 Perbarui `scripts/check-line-budget.py` untuk menghapus baseline file dan `--update-baseline`, mempertahankan aturan hitung serta `--json`, dan melaporkan delta terhadap `git merge-base HEAD origin/main` (fallback `main`, lalu tanpa delta) dengan membaca konten base langsung dari git tanpa checkout. Verifikasi: `python3 scripts/check-line-budget.py`.
- [x] 2.2 Perbarui `scripts/test_line_budget.py` untuk menguji aturan pengecualian tes dan perhitungan delta pada repositori git sementara. Verifikasi: `python3 -m unittest scripts/test_line_budget.py`.

## 3. CI dan Dokumentasi

- [x] 3.1 Hapus `ci/line-budget.json` dan perbarui `.github/workflows/ci.yml`, `scripts/ci-local.sh`, `docs/conformance.md`, `CONTRIBUTING.md`, serta `CHANGELOG.md` (`v0.1.0-rc.2 (unreleased)`). Verifikasi: `python3 scripts/check-architecture.py`.
