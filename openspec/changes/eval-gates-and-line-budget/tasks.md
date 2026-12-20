# Tasks: eval-gates-and-line-budget

Konvensi verifikasi:
- Rust: `source "$HOME/.cargo/env" && cargo test -p <crate> <filter>`
- CI lokal penuh sebelum merge: `bash scripts/ci-local.sh --full`

## 1. Gerbang Privasi, Recall, Speak/Silent, dan Biaya di `monoharness-conformance`

- [ ] 1.1 Tambahkan modul `eval_gates` dan subcommand `eval` di `monoharness-conformance` (`crates/conformance`) dengan laporan JSON terstruktur. Verifikasi: `cargo test -p monoharness-conformance eval_gates_report_schema`.
- [ ] 1.2 Implementasikan gerbang privasi lintas audiens DM/grup (memanfaatkan ulang `run_c_must_01` di `monoharness-conformance` dan pola `VisibleScope` dari `monoharness-core`) dengan syarat lulus `0` kebocoran. Verifikasi: `cargo test -p monoharness-conformance eval_gate_privacy_zero_leaks`.
- [ ] 1.3 Pindahkan subset kecil dataset recall tetap dari sumber non-sealed `monoharness-lab` ke `crates/conformance/fixtures/eval/recall/` dan implementasikan pengecekan `hit@k` terhadap baseline. Verifikasi: `cargo test -p monoharness-conformance eval_gate_recall_baseline`.
- [ ] 1.4 Buat fixture grup dan DM di `crates/conformance/fixtures/eval/speak_silent/` dan implementasikan pengecekan akurasi keputusan Gate terhadap baseline. Verifikasi: `cargo test -p monoharness-conformance eval_gate_speak_silent_baseline`.
- [ ] 1.5 Implementasikan gerbang biaya tugas terskrip standar (total token, cache hit ratio, jumlah panggilan model, toleransi maksimal `5%` lebih buruk dari baseline) menggunakan provider tiruan deterministik. Verifikasi: `cargo test -p monoharness-conformance eval_gate_cost_within_threshold`.

## 2. Anggaran Baris Kode Produksi

- [ ] 2.1 Tambahkan skrip pemeriksaan anggaran baris (mis. `scripts/line-budget.sh` atau `scripts/check-line-budget.py`) yang menghitung baris produksi Rust per crate di `crates/*/src` (mengecualikan `tests/` dan blok `#[cfg(test)]`) dan TypeScript di `web/src` (mengecualikan berkas tes), lengkap dengan mode `--update-baseline`. Verifikasi: unit test skrip memeriksa bahwa penambahan di `#[cfg(test)]` atau `*.test.ts` tidak menaikkan hitungan dan kenaikan baris produksi gagal.
- [ ] 2.2 Rekam baseline awal dari `main` ke berkas baseline evaluasi (`crates/conformance/fixtures/eval/baselines.json`) dan berkas anggaran baris (`ci/line-budget.json`). Verifikasi: `cargo run -p monoharness-conformance -- eval` dan skrip anggaran baris lulus dengan exit code `0`.

## 3. Integrasi CI dan Dokumentasi Baseline

- [ ] 3.1 Pasang gerbang evaluasi dan pemeriksaan anggaran baris ke `scripts/ci-local.sh` (termasuk `--full` dan `--job`) serta `.github/workflows/ci.yml`. Verifikasi: `bash scripts/ci-local.sh --full` lulus penuh.
- [ ] 3.2 Dokumentasikan cara merekam dan memperbarui baseline secara sengaja (termasuk syarat tinjauan pemilik) di `docs/` dan `CONTRIBUTING.md`. Verifikasi: tinjauan dokumen dan `openspec validate eval-gates-and-line-budget --strict`.
