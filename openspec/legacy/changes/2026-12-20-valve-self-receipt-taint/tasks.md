# Tasks: valve-self-receipt-taint

Konvensi verifikasi:
- Rust: `source "$HOME/.cargo/env" && cargo test -p <crate> <filter>`; `cargo clippy -p <crate> -- -D warnings`.
- Web: `cd web && npx tsc --noEmit && TZ=UTC npx vitest run <file>`; E2E `npx playwright test web/e2e/<spec>`.
- Gate sebelum commit: `bash scripts/ci-local.sh --full` (EXIT=0) + E2E browser nyata terhadap binary rilis.

## 1. Taint

- [x] 1.1 Petakan asal taint receipt `system.*` (CodeGraph: `valve.taint.quarantine`, receipt `system.config_inspect`). Tandai receipt baca-state gateway sebagai tidak tercemar. Verifikasi: tes baru `cargo test -p monoharness-gateway self_receipt_does_not_taint`.
- [x] 1.2 Tes regresi alur "buat bot baru" dengan valve enforcing: list → inspect → create diizinkan. Verifikasi: `cargo test -p monoharness-gateway owner_creates_soul_after_inspect`.

## 2. Umpan balik penolakan

- [x] 2.1 Receipt penolakan ke model memuat `rule`, alasan, dan instruksi berhenti/jelaskan. Verifikasi: `cargo test -p monoharness-reason refusal_receipt_is_explained`.
- [x] 2.2 Penolakan identik kedua dalam satu giliran mengakhiri loop dengan penjelasan. Verifikasi: `cargo test -p monoharness-gateway repeated_refusal_stops_turn`.
- [x] 2.3 CHANGELOG rc.2 + `docs/` valve.
