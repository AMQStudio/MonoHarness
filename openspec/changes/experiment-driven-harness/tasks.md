# Tasks: experiment-driven-harness

Konvensi verifikasi: `source "$HOME/.cargo/env" && cargo test -p monoharness-lab <filter>`;
adapter Python: `cd lab/adapters && uv run python -m unittest test_adapters_fair`;
tanpa `--live` semua task gratis dan deterministik. Run live hanya atas
permintaan eksplisit owner. Nama test di bawah adalah test baru.

## 1. Tugas produk dan grader (offline)

- [x] 1.1 Skema `task.toml` + loader `crates/lab/src/product/task.rs`
      (menolak path `sealed`). Verifikasi: `cargo test -p monoharness-lab product_task_toml_parses`.
- [x] 1.2 T1 `lab/product-tasks/t1-calculator/` (prompt, fixture kosong,
      solusi referensi, grader HTML + Playwright memakai Chromium yang
      di-pin `web/e2e`). Verifikasi: `monoharness-lab product check --tasks T1`
      (lulus pada solusi, gagal pada fixture).
- [x] 1.3 T2 `t2-stats-fib/` (fixture `fib.py` naif, pytest tersembunyi,
      pemeriksa test buatan agent). Verifikasi: `product check --tasks T2`.
- [x] 1.4 T3 `t3-seeded-bug/` (repo fixture + bug + satu test gagal, test
      tersembunyi, pemeriksa "hanya file bug yang berubah"). Verifikasi:
      `product check --tasks T3`.
- [x] 1.5 Workspace segar per run (salin fixture, `git init`, state tool
      di luar workspace). Verifikasi: `cargo test -p monoharness-lab product_workspace_is_fresh_and_isolated`.

## 2. Pengukuran

- [ ] 2.1 Profil `lab/profiles/palepale-deepseek-v4.1-flash-1214-medium.toml`
      (`reasoning_effort = "medium"`, `usage_paths`, `pricing`). Verifikasi:
      `RunProfile::parse_toml_str` test + smoke panggilan tunggal hanya atas
      izin owner.
- [ ] 2.2 Run record + agregasi ledger per run (satu `MeteringProxy` per
      sistem×tugas×seed; `input = uncached + cached`, null bila tidak
      diketahui). Verifikasi: `cargo test -p monoharness-lab product_run_record_from_ledger`.
- [ ] 2.3 Penegak budget (`max_cost_usd`, `max_model_calls`, timeout) dari
      ledger. Verifikasi: `cargo test -p monoharness-lab product_budget_stops_run`.

## 3. Adapter sistem (fair)

- [ ] 3.1 Verifikasi docs resmi via Context7 + `--help` versi terpasang
      untuk OpenCode v2.6.0 (key provider, varian effort, isolasi config,
      `--standalone`, `--auto`, `step_finish.tokens`) dan pi 1.10.0
      (`models.json`, `--thinking`, `--tools`, `message_end.usage`,
      semantik `input` vs `cacheRead`). Catat di header adapter.
- [x] 3.2 `lab/adapters/opencode_cli/adapter.py` + test di
      `test_adapters_fair.py` (config resmi, isolasi, fail-closed tanpa
      binary atau versi salah, parse usage dari fixture NDJSON).
- [x] 3.3 `lab/adapters/pi_cli/adapter.py` + test serupa (fixture
      `message_end`).
- [ ] 3.4 `lab/adapters/monoharness_web/adapter.py` (binary + data dir temp,
      provider → proxy, effort medium, web search mati, baca `turn.metrics`
      setelah `unify-turn-event-parts` P9; sebelum itu ledger saja) + test.
- [ ] 3.5 Test fairness lintas adapter: model, effort, timeout, budget,
      dan prompt identik; tool tambahan mati. Verifikasi: `uv run python
      -m unittest test_adapters_fair -k parity`.

## 4. Registry hipotesis dan runner

- [x] 4.1 Skema hipotesis + validasi (key override harus terdaftar di
      config schema). Verifikasi: `cargo test -p monoharness-lab hypothesis_rejects_unknown_config_key`.
- [x] 4.2 `lab/hypotheses/H-001-effort-medium-vs-max.toml` (`proposed`) dan
      `H-002-plan-first.toml` (`blocked`, dengan alasan).
- [ ] 4.3 `monoharness-lab product run` mode hipotesis (pasangan task×seed)
      dan mode sistem. Verifikasi: run dengan adapter tiruan deterministik
      di test `product_runner_pairs_by_task_and_seed`.
- [ ] 4.4 Report (`summary.json`, `report.md`): sukses, token, cache hit
      rate, panggilan model, p50/p95, biaya, delta berpasangan
      (`compare_paired_ablation`), Holm, efek, label `underpowered`.
      Verifikasi: `cargo test -p monoharness-lab product_report_golden`.
- [ ] 4.5 Entri append-only `lab/hypotheses/DECISIONS.md` (runner tidak
      pernah mengubah `status`). Verifikasi: `cargo test -p monoharness-lab decisions_log_appends_only`.
- [x] 4.6 `product check` masuk `scripts/ci-local.sh` (offline).

## 5. Run live (hanya atas permintaan owner)

- [ ] 5.1 Perbandingan sistem: MonoHarness vs OpenCode vs pi, T1–T3 × ≥ 3
      seed, `--live --profile … --max-cost-usd …`. Laporan di
      `lab/runs/<tanggal>-product-bench/`.
- [ ] 5.2 H-001 dengan seed sesuai registry; entri DECISIONS.md.

## 6. Docs

- [ ] 6.1 `docs/` + MonoDocs EN/ID: cara menulis hipotesis, menjalankan
      `product check`/`run`, membaca laporan, dan aturan biaya.
