# Tasks: out-of-box-first-run

Konvensi verifikasi:
- Rust: `source "$HOME/.cargo/env" && cargo test -p <crate> <filter>`; `cargo clippy -p <crate> -- -D warnings`.
- Web: `cd web && npx tsc --noEmit && TZ=UTC npx vitest run <file>`; E2E `npx playwright test web/e2e/<spec>`.
- Gate sebelum commit: `bash scripts/ci-local.sh --full` (EXIT=0) + E2E browser nyata terhadap binary rilis.

## 1. WebUI

- [x] 1.1 Deteksi WebUI saat runtime + halaman perbaikan. Verifikasi: `cargo test -p monoharness-web webui_dir_detection`.
- [x] 1.2 Peringatan build release + `install.sh`/`install.ps1` membangun web + cek CI rilis tanpa placeholder. Verifikasi: job Install & CLI E2E.

## 2. First run

- [x] 2.1 Tulis `models.toml` awal + `[registry] path` bila belum ada; tidak menimpa. Verifikasi: `cargo test -p monoharness-cli first_run_writes_registry_once`.
- [x] 2.2 Body bawaan tanpa registry tidak crash. Verifikasi: `cargo test -p monoharness-gateway builtin_bodies_without_registry`.

## 3. Auth

- [x] 3.1 AuthGate memetakan kode error (`boot_link_required`, kredensial salah) ke pesan berbeda. Verifikasi: vitest + E2E.

## 4. Dokumen

- [ ] 4.1 README, `docs/`, MonoDocs EN/ID instalasi, `llms.txt`; CHANGELOG rc.2. (In-repo README, `docs/install.md`, `docs/README.md`, and `CHANGELOG.md` updated; MonoDocs lives in another repo and was not edited.)
