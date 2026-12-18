# Change: Model Alias Immutable + Satu Registry Provider TOML

## Why

Identitas model hari ini tersebar dan rapuh. Yang disimpan di soul,
sesi, kebijakan admin, allowlist, catatan usage, dan picker UI adalah
string `"<provider>/<model-id-upstream>"` (mis. `[models.preferences."<provider>/<model>"]`
di `crates/gateway/src/config/mod.rs`, `ModelPreference`) atau id mentah
upstream. Akibatnya:

- **Ganti provider = migrasi data.** Id upstream berbeda per provider
  (`deepseek-v4.1-flash-1214` di Palepale vs `deepseek/deepseek-v4.1-flash-1214`
  di OpenRouter), jadi memindahkan model antar provider memutus soul,
  sesi, allowlist, dan histori usage.
- **Perilaku provider ditebak, bukan dideklarasikan.** Quirk per provider
  tersebar di `CatalogEntry` (`crates/reason/src/model/catalog.rs`:
  `send_reasoning_body`, `omit_output_limit_for_reasoning`,
  `omit_response_format`), di blok `[providers.custom.*]`
  (`crates/gateway/src/config/model.rs`), di penulis config tenant
  (`MonoSaaS/server/runtime.ts`, `send_reasoning_body = true`), dan di
  heuristik `compat_level` (`apply_compat_level`,
  `crates/reason/src/model/openai.rs`) yang saat HTTP 400/422 **diam-diam
  membuang `reasoning_effort`, `tools`, dan `tool_choice`** (level 1).
  Model tetap "berhasil" tetapi kehilangan kemampuan tanpa jejak.
- **Dua pembaca, dua kebenaran.** Relay MonoSaaS
  (`server/relay.ts`, `app/api/relay/chat/completions/route.ts`) meneruskan
  hanya ke OpenRouter (`OPENROUTER_API_URL`), allowlist
  (`PlatformSettings.allowlist` di `server/platform.ts`) berisi id
  upstream OpenRouter, dan flag Palepale/OpenRouter hidup sebagai
  special-case terpisah dari MonoHarness.
- **Fallback hanya `provider:model` string** (`[model.fallback].targets`
  di `ModelRoutes`/`LiveRoutes`, `crates/gateway/src/provider.rs`), tanpa
  konsep "satu model, banyak rute berurutan".

## What Changes

- **Alias model immutable** adalah satu-satunya identitas model yang
  disimpan di mana pun: soul, sesi, kebijakan admin, allowlist, catatan
  usage, dan picker UI. Arti sebuah alias tidak pernah berubah dan tidak
  pernah dipakai ulang; alias dipensiunkan via `retired = true` + pesan.
  Alias = identitas model tetap (mis. `deepseek-v4.1-flash-1214`); alias
  "floating" (mis. `deepseek-flash-latest`) hanya boleh bila dideklarasikan
  eksplisit (`floating = true`). (D1)
- **Satu file registry TOML** (`models.toml`, lokasi dapat dikonfigurasi,
  skema didokumentasikan di MonoHarness) mendaftarkan provider dan model.
  Setting provider **selalu ada** (wajib: `dialect`, `base_url`,
  `api_key_env`, plus flag perilaku `nested_reasoning`, `response_format`,
  `named_tool_choice`, `parallel_tool_calls`, kebijakan retry termasuk
  honor `X-Should-Retry`); setting model **opsional** (override
  `display_name`, `efforts`, kapabilitas, `max_output`); override per-rute
  juga opsional. Presedensi: **rute > model > provider**. (D2, D3)
- **`[models."<alias>"] routes = [{ provider, model }, ...]`** berurutan =
  prioritas + fallback. Ganti provider = edit urutan rute + reload, tanpa
  migrasi data. (D4, D6)
- **Kunci tidak pernah di file**: hanya nama env var (`api_key_env`) atau
  `secrets.toml`. (D2)
- **Resolusi tepat sekali per deployment**: MonoHarness self-hosted
  me-resolve lewat `genai` 0.7 `ServiceTargetResolver`; di MonoSaaS,
  kunci operator tidak boleh masuk kontainer tenant, sehingga relay
  MonoSaaS membaca **format file yang sama** (pembaca TypeScript) dan
  me-resolve, sementara MonoHarness tenant mengirim alias apa adanya
  (opaque) ke `monosaas-relay`. Satu skema, dua pembaca, nol
  special-casing Palepale/OpenRouter di core (perbedaan hidup di flag
  provider). (D5)
- **Heuristik `compat_level` dihapus total** (tanpa eskalasi 400/422) dan diganti flag
  perilaku deklaratif; penolakan provider menghasilkan galat yang menyebut provider, field, dan flag; tidak ada jalur yang dapat diam-diam membuang
  `tools`/`reasoning_effort`. (D7)
- **Hot reload** registry lewat `config.reload` yang ada; validasi
  fail-closed saat load (provider tak dikenal, env key hilang, alias
  duplikat/berganti arti/dipakai ulang). (D8)
- Picker UI menampilkan `display_name` alias, bukan id upstream. (D9)
- Menyerap flag dari perbaikan sempit Palepale yang sedang berjalan
  (flag nested reasoning / response_format, `X-Should-Retry`,
  `run-parity.sh` dengan `PALEPALE_API_TEST`) ke registry; perbaikan
  sempit itu menjadi contoh/seed registry, bukan jalur kode terpisah.

### Breaking changes (pra-rilis, tanpa kompatibilitas mundur)

Kebijakan pra-rilis: **tidak ada migrasi id model lama dan data di-reset**.
Dicatat di `CHANGELOG.md` bagian `## v0.1.0-rc.2 (unreleased)` →
"Breaking changes" (MonoHarness dan MonoSaaS; file dibuat bila belum ada):

- `[providers.custom.*]`, `[model] provider/name`, `[model.fallback].targets`,
  dan `[models.preferences."<provider>/<model>"]` diganti registry TOML
  + alias. Config lama ditolak dengan galat jelas.
- `compat_level` dan flag `CatalogEntry` perilaku (`send_reasoning_body`,
  `omit_response_format`, `omit_output_limit_for_reasoning`) diganti
  flag provider registry.
- Soul/sesi/usage/allowlist yang menyimpan id lama harus di-reset.
- MonoSaaS: `model_allowlist`, `defaultModel`, catatan usage, dan config
  tenant (`providers.custom.monosaas-relay`) beralih ke alias; data di-reset.

## Capabilities

### New Capabilities
- (tidak ada capability baru; skema registry ditambahkan ke capability katalog yang ada)

### Modified Capabilities
- `model-provider-catalog`: registry provider/model + alias immutable + presedensi + flag perilaku menggantikan katalog tertanam sebagai sumber kebenaran runtime; hapus persyaratan konfigurasi legacy.
- `provider-fallback-and-lab-sim`: fallback berbasis rute berurutan per alias, honor `X-Should-Retry`.
- `config-reload`: reload registry atomik dan fail-closed.
- `config-schema-registry`: kunci/skema `models.toml` terdaftar dan terdokumentasi.
- `model-purposes-and-usage`: usage mencatat alias + rute aktual.
- `model-picker-login`: picker menampilkan alias `display_name`.

## Impact

- Rust: `crates/gateway/src/config/{mod.rs,model.rs}`, `config_keys.rs`,
  `config_schema.rs`, `crates/gateway/src/provider.rs` (`ModelRoutes`,
  `LiveRoutes`, `build_model_routes`), `crates/reason/src/model/{catalog.rs,
  genai_adapter.rs (build_service_target), openai.rs (apply_compat_level),
  discovery.rs}`.
- Web: `web/src/api/types.ts` (`ProviderModel`), `web/src/kit/ProviderBrand.tsx`,
  picker model.
- MonoSaaS (perubahan pendamping `model-alias-provider-registry` di
  `MonoSaaS/openspec/changes/`): `server/relay.ts`, `app/api/relay/chat/completions/route.ts`,
  `server/runtime.ts`, `server/platform.ts` (allowlist/default), catatan usage.
- Dokumen: `README.md`, `docs/`, `MonoDocs`, `CHANGELOG.md` (sinkron
  dokumen wajib sebelum tag).
- Di luar cakupan: auto-discovery model baru ke registry, billing/harga
  per alias, edit registry dari UI.
