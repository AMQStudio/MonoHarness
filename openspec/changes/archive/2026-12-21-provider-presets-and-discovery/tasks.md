# Tasks: provider-presets-and-discovery

Konvensi verifikasi:
- Rust: `source "$HOME/.cargo/env" && cargo test -p <crate> <filter>`; `cargo clippy -p <crate> -- -D warnings`.
- Web: `cd web && npx tsc --noEmit && TZ=UTC npx vitest run <file>`; E2E `npx playwright test web/e2e/<spec>`.
- Gate sebelum commit: `bash scripts/ci-local.sh --full` (EXIT=0) + E2E browser nyata terhadap binary rilis.

## 1. Preset

- [x] 1.1 File data preset + loader; tes semua preset lolos `registry check`. Verifikasi: `cargo test -p monoharness-gateway provider_presets_valid`.
- [x] 1.2 API tambah provider dari preset (tulis `models.toml`, key ke `secrets.toml`). Verifikasi: `cargo test -p monoharness-gateway add_provider_from_preset`.

## 2. Toggle

- [x] 2.1 `enabled` provider di registry + API + UI. Verifikasi: `cargo test -p monoharness-gateway disabled_provider_not_routed` + vitest.

## 3. Discovery

- [x] 3.1 Discovery `/models` (OpenAI-compatible + `reasoning_efforts`/`capabilities` bila ada, `supported_parameters` OpenRouter) dengan cache. Verifikasi: `cargo test -p monoharness-reason discovery_reads_efforts` (fake HTTP).
- [x] 3.2 Normalisasi effort per keluarga (DeepSeek: none/low/high/max). Verifikasi: tes tabel.
- [x] 3.3 UI folder per provider + toggle model → alias baru + lock. Verifikasi: vitest + E2E (`web/e2e/provider-folder-toggles.spec.ts`).
- [x] 3.4 Composer memakai default effort config dan efforts alias. Verifikasi: vitest.

## 4. Bersih-bersih

- [x] 4.1 Hapus "Thinking depth" dari Settings → AI Model. Verifikasi: vitest + E2E.
- [x] 4.2 Perbarui `openspec/changes/model-alias-provider-registry` Non-Goals, CHANGELOG rc.2, `docs/model-registry.md` (MonoDocs EN/ID dicatat di laporan untuk repo terpisah).
