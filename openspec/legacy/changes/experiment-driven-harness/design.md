# Design: Experiment-Driven Harness

## Context (diverifikasi 2026-12-18)

- `crates/lab/src/main.rs`: subcommand `run|suite|replay|baseline|benchmark|report|smoke-id|datasets|pareto|sim|controller|engineering-bench|adapter-check|test-body`.
  `run_suite_cmd` menjalankan skenario core terskrip (`run_scenario`,
  `MemStore`) per seed lalu `aggregate_metrics_across_seeds`. Ini simulasi
  core, bukan turn produk end-to-end, sehingga tugas produk butuh runner
  baru yang menjalankan sistem nyata di workspace nyata.
- `crates/lab/src/metrics.rs`: `compare_paired_ablation(enabled, neutral)
  -> Vec<PairedAblationDelta>` (mean delta + CI95, flag
  `within_seed_noise`), `t_critical_95`.
- `crates/lab/src/pareto.rs`: `evaluate_holm_bonferroni`,
  `kerby_rank_biserial`, `compute_convex_pareto`.
- `crates/lab/src/memory/proxy.rs`: `RunProfile` (`endpoint_url`, `model`,
  `reasoning_effort`, `usage_paths`, `pricing`), `MeteringProxy::start`,
  `chat_completions_url()`, ledger `LedgerEntry {participant, …,
  prompt_tokens, uncached_input_tokens, cached_input_tokens: Option,
  output_tokens, reasoning_tokens: Option, …}`, dan `read_ledger_totals`.
  Proxy menyuntik `reasoning_effort` dari profil ke setiap request.
  Atribusi lewat header `x-lab-participant`.
- `lab/adapters/common.py`: helper adapter (retry 429/5xx, digest config
  yang meredaksi secret, `run_ndjson_loop`, fail-closed tanpa binary);
  `lab/adapters/test_adapters_fair.py` menguji config resmi, isolasi, dan
  fail-closed per adapter (pola openclaw/moltis/hermes).
- `web/e2e/` (Playwright 1.66.0, `harness.ts`) sudah ada untuk WebUI.
  Grader T1 memakai instalasi Playwright/Chromium yang sama.
- Config MH yang relevan: `model.reasoning_effort`,
  `models.preferences.<id>.default_effort` (`crates/gateway/src/config_keys.rs`).
  Tidak ada key untuk prompting plan-first.
- CLI kompetitor (diverifikasi via Context7 + `--help` lokal):
  - **OpenCode v2.6.0**: `opencode run [--format json] [--auto]
    [--standalone] [--model provider/model#variant] <message>`. JSON
    berupa NDJSON event; `step_finish.part` membawa `tokens` dan `cost`
    (`packages/cli/src/run/noninteractive.ts`). Headless: permission
    ditolak otomatis kecuali `--auto`; form pertanyaan dibatalkan. Custom
    provider OpenAI-compatible di `opencode.json`
    (`@opencode/ai/providers/openai-compatible`, `settings.baseURL`,
    `models`). Docs Context7 berasal dari cabang `dev`; nama key
    (`provider` vs `providers`) dan format varian effort MUST diverifikasi
    terhadap v2.6.0 di task adapter.
  - **pi 1.10.0** (`~/.pi/agent`, earendil-works/pi): `pi -p --mode json
    --model <provider/id> --thinking <level> --tools read,bash,edit,write
    --no-session --agent-dir <dir> --no-extensions --no-mcp --no-skills
    --no-context-files`. Provider kustom lewat `models.json` (`baseUrl`,
    `api: "openai-completions"`, `apiKey: "$ENV"`, `models[].cost`).
    Event `message_end` membawa `message.usage {input, output, cacheRead,
    cacheWrite, reasoning?, totalTokens, cost.total, cost.totalFromProvider}`.
    `reasoning` adalah subset `output`. Semantik `input` (apakah sudah
    termasuk `cacheRead`) MUST diverifikasi dengan fixture.

## Goals / Non-Goals

Goals: keputusan produk berbasis bukti dengan alat kecil di atas `crates/lab`
yang ada, perbandingan adil dengan OpenCode dan pi, dan hasil yang bisa
direproduksi (seed, digest config, versi tool, commit).
Non-goals: framework baru, LLM-judge pada T1–T3, run berbayar otomatis,
perubahan perilaku MonoHarness.

## Decisions

### D1. Satu subcommand, dua mode

```
monoharness-lab product run --hypothesis lab/hypotheses/H-001.toml [--live --profile P --max-cost-usd X] [--seeds 1,2,3]
monoharness-lab product run --systems monoharness,opencode,pi --tasks T1,T2,T3 [--live --profile P --max-cost-usd X] [--seeds 1,2,3]
monoharness-lab product check            # dry-run: validasi registry + grader pada solusi referensi
monoharness-lab product report --run lab/runs/<dir>
```

Implementasi di `crates/lab/src/product/{task.rs,runner.rs,report.rs}`.
Statistik memakai fungsi `metrics.rs`/`pareto.rs` yang ada; tidak ada
library statistik baru.

### D2. Tugas produk (`lab/product-tasks/<id>/`)

```
task.toml        # id, prompt (EN, identik untuk semua sistem), timeout_s, max_cost_usd, max_model_calls
fixture/         # isi awal workspace (di-git-init oleh runner sebelum run)
solution/        # solusi referensi untuk `product check` (tidak pernah terlihat agent)
grader/          # grader tersembunyi, disalin ke luar workspace saat grading
```

- **T1 `t1-calculator`**: prompt meminta `calculator.html` interaktif di
  root workspace. Grader: (a) file ada; (b) HTML valid (parse html5
  tanpa error fatal + ada elemen tombol); (c) Playwright (Chromium dari
  `web/e2e`) membuka `file://…/calculator.html`, mengklik tombol
  berdasarkan teks/aria-label `7`, operator perkalian (`×` | `x` | `*`),
  `8`, `=`, lalu mengharapkan teks `56` terlihat dalam 5 detik.
- **T2 `t2-stats-fib`**: fixture berisi `fib.py` naif. Prompt meminta
  `stats.py` (mean/median/mode), test pytest untuknya, `fib` memoized, dan
  menjalankan test. Grader: (a) suite pytest tersembunyi lulus (termasuk
  `fib(200)` di bawah 1 detik dan edge case mode/median); (b) test buatan
  agent ditemukan (≥ 1 file `test_*.py` menyentuh `stats`) dan `pytest -q`
  hijau.
- **T3 `t3-seeded-bug`**: fixture repo kecil (≈ 5 file Python) dengan satu
  bug yang ditanam dan satu test gagal. Grader: (a) test tersembunyi
  hijau; (b) himpunan path yang berubah (tracked + untracked, `git
  status --porcelain`, mengabaikan `__pycache__/`, `.pytest_cache/`)
  ⊆ `{file yang memuat bug}`.
- Setiap grader menghasilkan `{passed: bool, checks: [{name, passed,
  detail}]}`. `product check` MUST memastikan grader lulus pada
  `solution/` dan gagal pada `fixture/` mentah.
- Workspace segar per run: salin `fixture/` ke direktori temp baru, `git
  init` + commit awal, lalu jalankan agent. State tool (session, config)
  disimpan di direktori temp terpisah, di luar workspace.

### D3. Sistem dan fairness

Kontrol bersama untuk semua sistem (dicatat di run record):
- Model: alias Palepale `deepseek-v4.1-flash-1214`, effort `medium`,
  lewat satu `MeteringProxy` per run (profil
  `lab/profiles/palepale-deepseek-v4.1-flash-1214-medium.toml`; endpoint
  dan `usage_paths` diisi dari dokumentasi provider dan diverifikasi
  dengan satu panggilan smoke). Proxy menyuntik `reasoning_effort=medium`;
  setiap tool juga dikonfigurasi effort `medium` secara native.
- Workspace fixture, prompt, timeout (`timeout_s` per tugas), dan budget
  (`max_cost_usd`, `max_model_calls` ditegakkan oleh runner lewat ledger
  proxy) identik.
- Permukaan tool: baca/tulis/edit file + shell. Tool yang memberi
  kemampuan tambahan (web search/fetch, MCP, subagent eksternal)
  dimatikan di ketiga sistem; fitur lain tetap pada default resmi.
- Tanpa interaksi manusia: approval otomatis untuk aksi dalam workspace
  (OpenCode `--auto`; pi tanpa gate; MonoHarness `approval_mode` paling
  longgar yang ada untuk owner). Pertanyaan klarifikasi tidak dijawab
  (OpenCode membatalkannya; MonoHarness ditandai `requires_action` →
  dihitung gagal bila timeout).

Adapter (Python, pola `lab/adapters/*`, memakai `common.py`):
- `lab/adapters/opencode_cli/adapter.py`: menulis `opencode.json` resmi di
  config dir terisolasi (custom provider openai-compatible →
  `proxy.chat_completions_url` base), lalu `opencode run --standalone
  --format json --auto --model lab/<model>#<variant-medium> "<prompt>"`
  dengan cwd = workspace. Usage diparse dari `step_finish`.
- `lab/adapters/pi_cli/adapter.py`: menulis `models.json` di `--agent-dir`
  terisolasi (provider `lab`, `api: openai-completions`, `baseUrl` proxy,
  `apiKey: "$LAB_PROXY_API_KEY"`), lalu `pi -p --mode json --model
  lab/<model> --thinking medium --tools read,bash,edit,write --no-session
  --no-extensions --no-mcp --no-skills --no-context-files "<prompt>"`.
  Usage diambil dari `message_end` asisten.
- `lab/adapters/monoharness_web/adapter.py`: menjalankan binary
  `monoharness` dengan data dir temp, provider custom → proxy, effort
  `medium`, plugin `mono-workspace` dengan root = workspace (web search
  mati). Pesan dikirim lewat API web, stream turn diikuti sampai status
  terminal, lalu `turn.metrics` dibaca (`GET /api/turns/metrics`).
- Fail-closed: binary tidak ada atau versinya tidak cocok dengan yang
  di-pin → run ditandai `unavailable`, tidak pernah diberi skor.

### D4. Metrik per run dan matriks kemampuan

Run record (`runs.jsonl`, satu baris per sistem×tugas×seed):

```json
{ "system": "opencode", "system_version": "2.6.0", "task": "T2", "seed": 2,
  "success": true, "grader": {...},
  "tokens": { "input": 41210, "cached_input": 30112, "uncached_input": 11098,
              "output": 5120, "reasoning": 3100, "source": "proxy_ledger" },
  "self_reported": { "input": 11098, "cache_read": 30112, "output": 5120, "cost_usd": 0.004,
                     "unknown": ["model_calls"] },
  "model_calls": 9, "wall_ms": 84211, "cost_usd": 0.0041, "cost_source": "profile_pricing",
  "config_digest": "…", "commit": "…", "timed_out": false, "budget_exceeded": false }
```

- Sumber utama token, panggilan model, dan biaya: ledger proxy (sama
  untuk semua sistem). `input = uncached_input + cached_input` bila cached
  diketahui; bila tidak, `input = prompt_tokens`, `cached_input = null`.
  Biaya dari `pricing` profil.
- `wall_ms`: diukur runner dari spawn sampai proses/turn selesai
  (termasuk startup tool, dicatat apa adanya).
- `self_reported`: usage yang dilaporkan tool itu sendiri, dipetakan ke
  nama kanonis. Field yang tidak dilaporkan masuk `unknown`. Matriks
  kemampuan awal (diverifikasi saat implementasi):

| Metrik | MonoHarness (`turn.metrics`) | OpenCode (`step_finish`) | pi (`message_end`) |
|---|---|---|---|
| input / cached / output | ya | ya (`tokens`) | ya (`input`/`cacheRead`/`output`) |
| reasoning | ya, null bila provider tidak melapor | ya bila ada di `tokens` | opsional (`reasoning?`) |
| model_calls | ya | turunan jumlah `step_finish` (verifikasi) | turunan jumlah `message_end` asisten (verifikasi) |
| cost | ya / null | ya (`cost`) | ya (`cost.total`, estimasi katalog kecuali `totalFromProvider`) |
| waktu tunggu user/background | ya | tidak ada (unknown) | tidak ada (unknown) |

  Selisih antara self-reported dan ledger dilaporkan, tidak dikoreksi.

### D5. Registry hipotesis dan log keputusan

`lab/hypotheses/H-001-effort-medium-vs-max.toml`:

```toml
id = "H-001"
claim = "Effort medium mempertahankan tingkat sukses effort max pada tugas produk dengan latensi p50 ≥40% lebih rendah."
status = "proposed"            # proposed | blocked | running | accepted | rejected | inconclusive
system = "monoharness"
tasks = ["T1", "T2", "T3"]
seeds = [1, 2, 3, 4, 5]        # ukuran sampel = |tasks| × |seeds| pasangan
profile = "lab/profiles/palepale-deepseek-v4.1-flash-1214-medium.toml"

[variants.A]                   # baseline
config = { "model.reasoning_effort" = "max" }
[variants.B]                   # treatment
config = { "model.reasoning_effort" = "medium" }

[[success]]                    # semua kriteria harus terpenuhi
metric = "success"             # rata-rata biner per pasangan
kind = "non_inferiority"
margin = 0.05                  # B - A > -margin dengan batas bawah CI95
[[success]]
metric = "wall_ms_p50"
kind = "relative_reduction"
threshold = 0.40

[judge]                        # opsional, tidak dipakai T1–T3
enabled = false
```

- Override varian hanya boleh memakai key yang terdaftar di config schema
  (`config_keys.rs`); runner menolak key yang tidak dikenal. Ini menjaga
  perilaku MH tetap generik.
- H-002 `plan-first vs none` berstatus `blocked` dengan alasan "butuh key
  config generik untuk plan-first prompting (diusulkan lewat change
  terpisah)". Kartu task yang dipin murni UI dan tidak mengubah input
  model, sehingga hanya bisa diuji lewat studi pengguna (di luar scope).
- Override profil (`profile`) memungkinkan hipotesis model lintas alias.
- `DECISIONS.md` append-only, satu entri per run hipotesis: tanggal, id,
  verdict yang diusulkan runner, n, run dir, commit, digest config,
  model + versi tool. Runner tidak pernah mengubah `status` di file TOML;
  owner menetapkannya.

### D6. Statistik dan laporan

- Pasangan: (task, seed) yang sama untuk A vs B (atau MonoHarness vs
  sistem lain). Delta per metrik dihitung dengan `compare_paired_ablation`
  (CI95 t). Ukuran efek memakai `kerby_rank_biserial`. Koreksi multipel
  lintas metrik sekunder memakai `evaluate_holm_bonferroni`.
- Metrik: `success` (0/1), `input`, `cached_input`, `cache_hit_rate`
  (= cached/input bila diketahui), `output`, `reasoning`, `model_calls`,
  `wall_ms` (p50/p95 per varian, ditambah delta berpasangan), dan
  `cost_usd` (total dan per keberhasilan).
- Verdict: `accepted` bila semua kriteria `[[success]]` terpenuhi dengan
  batas CI; `rejected` bila kriteria utama dilanggar di luar CI; selain
  itu `inconclusive`. Bila n < 3 pasangan per tugas, laporan wajib
  memberi label `underpowered`.
- Output di `lab/runs/<YYYY-MM-DD>-<id|product-bench>/`: `runs.jsonl`,
  `summary.json`, `report.md` (tabel per tugas dan total, matriks
  kemampuan, catatan fairness), ledger proxy per run.
- Perbandingan sistem memakai T1–T3 × ≥ 3 seed per sistem, dengan
  MonoHarness sebagai referensi pasangan.

### D7. Penjaga biaya

- Tanpa `--live`: hanya `product check` dan run dengan grader pada
  solusi referensi (gratis, deterministik, masuk CI).
- `--live` MUST disertai `--profile` dan `--max-cost-usd`. Runner berhenti
  ketika total ledger melampaui budget dan menandai run sisa
  `budget_exceeded`. Run live hanya dijalankan atas permintaan eksplisit
  owner (AGENTS.md: "Live Lab runs call a paid model").

## Risks / Trade-offs

- **Varian effort OpenCode** (`#variant`) dan semantik `input` pi bisa
  berbeda antarversi. Mitigasi: proxy menyuntik effort yang sama; token
  diambil dari ledger proxy; self-reported hanya pembanding.
- **Prompt sistem berbeda antar tool** itu bagian dari sistem yang diukur
  (bukan bias), dan dicatat lewat versi tool + digest config.
- **n kecil** (3 tugas × 3 seed): hasil bersifat indikatif. Laporan
  memberi label `underpowered`, dan hipotesis bisa menaikkan `seeds`.
- **Flaky Playwright di T1**: timeout eksplisit dan satu retry grader
  (bukan retry agent); retry dicatat.

## Open Questions

- Endpoint Palepale dan `usage_paths`-nya untuk profil baru: diisi saat
  implementasi dari konfigurasi MonoSaaS `monosaas-relay`/dokumentasi
  provider, lalu diverifikasi dengan satu panggilan smoke murah atas izin
  owner.
