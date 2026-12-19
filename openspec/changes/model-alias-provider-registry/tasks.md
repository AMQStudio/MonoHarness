# Tasks: model-alias-provider-registry

Konvensi verifikasi:
- Rust: `source "$HOME/.cargo/env" && cargo test -p <crate> <filter>`; `cargo clippy -p <crate> -- -D warnings`.
- Web: `cd web && npx tsc --noEmit && TZ=UTC npx vitest run <file>`; E2E `npx playwright test web/e2e/<spec>`.
- MonoSaaS: `cd ../MonoSaaS && TZ=UTC npm test -- <file>` dan `npx tsc --noEmit`.
- Gate fase: `bash scripts/ci-local.sh --fast`; sebelum commit `--full` + Production-Parity E2E (aturan repo). Nama test = test BARU kecuali disebut ada.

## 0. Sinkron dengan perbaikan Palepale paralel

- [x] 0.1 Samakan nama flag dengan perbaikan sempit (nested reasoning, response_format, `X-Should-Retry`, `run-parity.sh` + `PALEPALE_API_TEST`); catat pemetaan di `design.md` D7. Verifikasi: diff review, tanpa kode.

## 1. Skema dan loader registry (Rust)

- [x] 1.1 Fixture kontrak `crates/gateway/tests/fixtures/model-registry/{valid,unknown-provider,missing-key,dup-alias,redefined-alias,override-forbidden}.toml` + `expected.json`. Verifikasi: `cargo test -p monoharness-gateway model_registry_fixtures_parse`.
- [x] 1.2 Tipe `Registry`, `ProviderDef`, `ModelDef`, `RouteDef`, `RegistryError` + parser strict (`deny_unknown_fields`, tolak `api_key` literal). Verifikasi: `cargo test -p monoharness-gateway registry_rejects_literal_key`.
- [x] 1.3 `resolve_route` murni (rute > model > provider). Verifikasi: `cargo test -p monoharness-gateway resolve_route_precedence_table`.
- [x] 1.4 Validasi load D8 + `models.lock` yang di-commit (immutabilitas alias, retired, floating) dan perintah/CI check `registry-lock-check` yang gagal bila sidik jari berubah. Verifikasi: `cargo test -p monoharness-gateway registry_validation_ lock_fingerprint_change_fails`. Perintah CI: `monoharness registry check <models.toml>` (`--write-lock` hanya menambah alias baru).
- [x] 1.5 Daftarkan kunci di `config_keys.rs` / `config_schema.rs`; hapus `[providers.custom.*]`, `[model.fallback].targets`, `ModelPreference` per `<provider>/<model>`. Verifikasi: `cargo test -p monoharness-gateway config_schema`.

## 2. Wiring runtime (Rust)

- [x] 2.1 `ServiceTargetResolver` genai di `genai_adapter.rs` (ganti `build_service_target`), registry via `ArcSwap`. Verifikasi: `cargo test -p monoharness-reason resolver_maps_alias_to_target`.
- [x] 2.2 `ModelRoutes`/`LiveRoutes` (`provider.rs`) berbasis alias + rute berurutan; breaker per `(provider, upstream_model)`. Verifikasi: `cargo test -p monoharness-gateway route_failover_same_alias_only`.
- [x] 2.3 Honor `X-Should-Retry`/`Retry-After` via flag retry. Verifikasi: `cargo test -p monoharness-reason should_retry_header_honored`.
- [x] 2.4 Hapus `apply_compat_level`/`MAX_COMPAT_LEVEL`; bentuk payload dari flag; tanpa eskalasi 400/422, galat `InvalidRequest` menyebut provider, field ditolak, dan flag. Verifikasi: `cargo test -p monoharness-reason bad_request_never_drops_tools`.
- [x] 2.5 `config.reload` swap atomik + `ReloadReport`. Verifikasi: `cargo test -p monoharness-gateway reload_registry_atomic`.
- [ ] 2.6 Usage/purpose/soul/sesi menyimpan alias + rute aktual. Verifikasi: `cargo test -p monoharness-gateway usage_records_alias_and_route`.

## 3. Web

- [x] 3.1 `AliasModel` di `web/src/api/types.ts`; picker menampilkan `display_name`, sembunyikan retired. Verifikasi: `TZ=UTC npx vitest run src/kit/model-picker.test.tsx`.
- [x] 3.2 E2E: pilih alias, reload halaman, alias tetap; payload tanpa id upstream. Verifikasi: `npx playwright test web/e2e/model-alias.spec.ts`.

## 4. MonoSaaS (companion change di repo MonoSaaS)

- [ ] 4.1 Pembaca TS `server/model-registry.ts` lulus fixture kontrak yang sama. Verifikasi: `TZ=UTC npm test -- model-registry`.
- [ ] 4.2 `server/relay.ts` + `app/api/relay/chat/completions/route.ts` me-resolve alias, fallback, `X-Should-Retry`; hapus ketergantungan `OPENROUTER_API_URL`. Verifikasi: `TZ=UTC npm test -- relay`.
- [ ] 4.3 `server/runtime.ts` menulis config tenant alias-only (tanpa `send_reasoning_body`). Verifikasi: `TZ=UTC npm test -- runtime-lifecycle`.
- [ ] 4.0 `MonoSaaS/deploy/models.toml` + `models.lock` di-commit; relay membacanya dari `deploy/`.
- [ ] 4.4 `server/platform.ts` allowlist/default berisi alias tetap, validasi terhadap registry dan tolak alias floating/retired. Verifikasi: `TZ=UTC npm test -- platform`.

## 5. Docs, changelog, parity

- [ ] 5.1 `docs/model-registry.md`, `models.example.toml`, `README.md`, `MonoDocs`. Verifikasi: tautan/skema cocok fixture.
- [ ] 5.2 Buat `CHANGELOG.md` (belum ada) di MonoHarness dan MonoSaaS dengan `## v0.1.0-rc.2 (unreleased)` -> "Breaking changes". Verifikasi: review.
- [ ] 5.3 Parity: `run-parity.sh` dengan `PALEPALE_API_TEST`; update `MonoSaaS/deploy/runtime-manifest.json` + rebuild image tenant. Verifikasi: `bash scripts/ci-local.sh --full` di kedua repo.
