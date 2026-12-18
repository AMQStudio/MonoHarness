# Change: Experiment-Driven Harness (hypothesis testing + product benchmark)

## Why

Arah MonoHarness ditentukan lewat eksperimen yang terukur, bukan dengan
meniru Claude.ai/ChatGPT. Saat ini keputusan perilaku (effort default,
gaya prompting, fitur UI yang memengaruhi model) diambil dari kesan audit
manual. `crates/lab` sudah punya fondasi statistik dan fairness:
- `aggregate_metrics_across_seeds` dan `compare_paired_ablation`
  (`crates/lab/src/metrics.rs`): paired delta + CI 95% t-student.
- `evaluate_holm_bonferroni`, `kerby_rank_biserial`, dan `compute_convex_pareto`
  (`crates/lab/src/pareto.rs`).
- `MeteringProxy` + ledger JSONL (`crates/lab/src/memory/proxy.rs`) dan
  `RunProfile` (`lab/profiles/*.toml`) untuk routing model yang identik
  dan penghitungan token lintas sistem.
- Pola adapter kompetitor yang adil (`lab/adapters/*`,
  `lab/adapters/test_adapters_fair.py`).

Yang belum ada: (1) suite **tugas produk** (file nyata, kode nyata) dengan
grader deterministik, (2) registry hipotesis yang eksplisit, (3) runner
A/B berpasangan yang menulis laporan dan log keputusan, dan (4)
perbandingan langsung dengan agent lain pada tugas yang sama.

## What Changes

- **Suite tugas produk** `lab/product-tasks/` dengan tepat 3 tugas awal
  dan grader deterministik (tanpa LLM judge):
  - T1 kalkulator HTML interaktif: file ada, HTML valid, Playwright klik
    `7 × 8 =` menampilkan `56`.
  - T2 multi-langkah: `stats.py` (mean/median/mode) + test pytest, `fib`
    dibuat memoized, test dijalankan: suite pytest tersembunyi lulus dan
    test buatan agent juga hijau.
  - T3 perbaikan bug yang ditanam di repo fixture kecil dengan satu test
    gagal: test tersembunyi hijau dan tidak ada file lain yang berubah.
- **Registry hipotesis** `lab/hypotheses/*.toml` (id, klaim, metrik,
  varian A/B sebagai override config, ambang sukses, ukuran sampel,
  status) + log keputusan append-only `lab/hypotheses/DECISIONS.md`.
- **Runner** `monoharness-lab product` (satu subcommand baru, memakai
  ulang statistik, proxy, dan profil yang ada): A/B berpasangan untuk
  hipotesis, atau perbandingan sistem (MonoHarness vs OpenCode vs pi).
  Laporan memuat tingkat sukses, token (termasuk rasio cache hit),
  jumlah panggilan model, latensi p50/p95, biaya, dan signifikansi.
- **Adapter kompetitor yang adil** untuk OpenCode (`opencode` v2.6.0) dan
  pi (`pi` 1.10.0, earendil-works/pi) mengikuti aturan AGENTS.md "Fair &
  Full Benchmark Adapters". Ketiga sistem memakai model, effort,
  workspace, timeout, budget, dan permukaan tool yang sama.
- **Sumber pengukuran**: ledger `MeteringProxy` (seragam untuk semua
  sistem) + part `turn.metrics` dari change `unify-turn-event-parts` (untuk
  MonoHarness) + usage yang dilaporkan sendiri oleh tiap tool sebagai
  pembanding. Nilai yang tidak tersedia ditandai `unknown` dengan alasan
  dan MUST NOT diestimasi diam-diam.
- **Contoh hipotesis**: H-001 effort `medium` vs `max` (akurasi setara,
  latensi −40%). H-002 prompting plan-first vs tanpa pada tugas
  multi-langkah, berstatus `blocked` sampai ada flag config generik
  (lihat design). Kartu task yang dipin murni UI dan tidak mengubah
  input model, sehingga tidak bisa diuji sebagai hipotesis model.

### Non-goals

- Framework eksperimen baru, dashboard, atau penyimpanan hasil di luar
  `lab/runs/`.
- LLM-judge untuk tiga tugas perbandingan (rubric judge hanya opsional
  per hipotesis, dan tidak dipakai di T1–T3).
- Run berbayar otomatis: run live hanya atas permintaan eksplisit owner
  (aturan AGENTS.md); default ke alias Palepale yang murah.
- Perubahan perilaku MonoHarness. Varian hanya memakai key config yang
  sudah ada.

## Impact

- **Spec**: `benchmark-evaluation` (ADDED 6).
- **Kode (implementasi nanti)**: `crates/lab/src/product/` (modul baru:
  task loader, runner, report), `crates/lab/src/main.rs` (subcommand
  `product`), `lab/product-tasks/**`, `lab/hypotheses/**`,
  `lab/adapters/{opencode_cli,pi_cli,monoharness_web}/`,
  `lab/adapters/test_adapters_fair.py`, profil
  `lab/profiles/palepale-deepseek-v4.1-flash-1214-medium.toml`.
- **Dependensi**: `unify-turn-event-parts` P9 (`turn.metrics` + ekspor
  `GET /api/turns/metrics`). Sebelum P9 tersedia, MonoHarness diukur dari
  ledger proxy saja.
- **Biaya**: dry-run dan validasi grader offline gratis. Run live
  membutuhkan `--live --profile` + `--max-cost-usd` dan permintaan owner.
- Waist-2, runtime MonoHarness, dan MonoSaaS tidak berubah.
