# Tasks: reasoning-blocks-per-loop

Konvensi verifikasi:
- Rust: `source "$HOME/.cargo/env" && cargo test -p <crate> <filter>`; `cargo clippy -p <crate> -- -D warnings`.
- Web: `cd web && npx tsc --noEmit && TZ=UTC npx vitest run <file>`; E2E `npx playwright test web/e2e/<spec>`.
- Gate sebelum commit: `bash scripts/ci-local.sh --full` (EXIT=0) + E2E browser nyata terhadap binary rilis.

## 1. Data

- [x] 1.1 Pastikan batas putaran (wake/model_call) tersedia di event bagian giliran yang dikirim ke web. Verifikasi: `Part.step` dan `TurnRecord.step` di `crates/web/src/turn_fold.rs` & `crates/web/src/turn_registry.rs` + `web/src/kit/reasoning-blocks.test.tsx`.

## 2. UI

- [x] 2.1 Satu komponen blok collapse dipakai bersama reasoning dan tool. Verifikasi: vitest.
- [x] 2.2 Timer per blok mulai 0s. Verifikasi: vitest dengan fake timer + E2E.
