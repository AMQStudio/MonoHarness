# Tasks: model-call-guardrails

Konvensi verifikasi:
- Rust: `source "$HOME/.cargo/env" && cargo test -p <crate> <filter>`; `cargo clippy -p <crate> -- -D warnings`.
- Web: `cd web && npx tsc --noEmit && TZ=UTC npx vitest run <file>`; E2E `npx playwright test web/e2e/<spec>`.
- Gate sebelum commit: `bash scripts/ci-local.sh --full` (EXIT=0) + E2E browser nyata terhadap binary rilis.

## 1. Telemetri

- [x] 1.1 `model_call` dicatat saat selesai, gagal, dan dibatalkan; field latensi, TTFT, token reasoning, alasan selesai. Verifikasi: `cargo test -p monoharness-gateway model_call_recorded_on_cancel`. `monoharness log --json` menampilkan record sebagai `detail`.

## 2. Adapter

- [x] 2.1 (sebagian) Bentuk parameter reasoning per keluarga model lewat tabel kecil (DeepSeek: none/low/high/max + `thinking`). Level per model dari discovery menyusul di `provider-presets-and-discovery` (kait: tabel di `reasoning_families.json`); parameter lain yang tidak didukung (mis. `temperature`) belum dipangkas. Verifikasi: `cargo test -p monoharness-reason reasoning_params_match_provider` (fake HTTP, cek body request).
- [x] 2.2 Batas output dari nilai provider (`default_max_output_tokens`/`max_output_tokens`) lewat hasil discovery yang di-cache sebelum fallback ke `model.output_limits`. Verifikasi: `cargo test -p monoharness-reason discovery_reads_output_limits_and_caches_sync_lookup`.
- [x] 2.3 Retry hanya untuk putus transport; tidak ada pembatalan otomatis karena durasi. Verifikasi: `cargo test -p monoharness-reason long_reasoning_not_cancelled` + `transport_drop_retried`.
- [x] 2.4 Web: status "menunggu provider" sebelum token pertama + durasi berjalan; Stop hanya oleh pengguna. Verifikasi: vitest `turnParts.test.ts` (E2E browser nyata menyusul sebelum merge).

## 3. Prompt

- [x] 3.1 Ukur komposisi prompt sistem per bagian (tes ukuran). Verifikasi: `cargo test -p monoharness-reason system_prompt_budget -- --nocapture`. Konteks sapaan ~2.7k token (anchor+kontrak ~2.0k); definisi satu tool generik ~313 token, sehingga ~13k token di live berasal terutama dari definisi tool.
  - Ditunda: pemadatan skema tool generik (deskripsi `payload`/`places`/`people`/`human_prompt`; properti `motivation`, `confidence_0_20`, `used_ids`) atau pemuatan tool sesuai kebutuhan membutuhkan pengujian perilaku model tersendiri, jadi tidak dikerjakan di change ini.
- [x] 3.2 Instruksi "kode di tool, bukan di reasoning". Verifikasi: `cargo test -p monoharness-reason reason_prompt_keeps_code_out_of_reasoning`.
- [x] 3.3 CHANGELOG rc.2 + `docs/model-registry.md`.
