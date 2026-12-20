## Context

Kondisi saat ini (hasil investigasi CodeGraph):

- Provider = `CatalogEntry` (`catalog.rs`, katalog tertanam 27 provider +
  `register_custom` dari `[providers.custom.*]` di `config/model.rs`).
  Flag perilaku sudah ada sebagian: `send_reasoning_body`,
  `omit_output_limit_for_reasoning`, `omit_response_format`,
  `output_limit_param`, `extra_headers`, `key_header`.
- Routing: `ModelRoutes{main, purposes, fallback_targets, fallback_policy}`
  dibangun `build_model_routes` dan diganti hidup ke `LiveRoutes`
  (`provider.rs`); `[model.fallback].targets` berformat `"provider:model"`;
  circuit breaker per `(provider_id, model_id)`.
- Wire: `genai_adapter.rs::build_service_target` menyusun `ServiceTarget`
  per request dari `ExecutionContext`; `openai.rs` punya jalur HTTP
  sendiri dengan `RetryBudget`, `parse_retry_after_ms`, dan
  `apply_compat_level` (level 1 membuang `store`, `reasoning_effort`,
  `reasoning`, `stream_options`, `tools`, `tool_choice`).
- Web: `ProviderModel {id, name, supported_efforts, ...}` di
  `web/src/api/types.ts`; preferensi per model di `ModelPreference`.
- MonoSaaS: tenant config ditulis `server/runtime.ts` (provider kustom
  `monosaas-relay`, `send_reasoning_body = true`); relay
  `buildRelayForwardBody` memvalidasi `model` terhadap `ModelPolicy.allowlist`
  lalu meneruskan ke OpenRouter; route `X-Should-Retry` sudah
  diteruskan. Tidak ada kunci operator di tenant.
- Tidak ada `CHANGELOG.md` di MonoHarness maupun MonoSaaS; task 8 membuatnya.

## Goals / Non-Goals

**Goals:** identitas model tunggal & stabil (alias); satu skema TOML untuk
provider+model; perilaku provider deklaratif; ganti provider tanpa migrasi;
resolusi sekali per deployment; tidak ada pembuangan diam-diam
`tools`/`effort`.

**Non-Goals:** kompatibilitas mundur/migrasi id lama; harga/billing; plugin-spesifik di core.
(Catatan: auto-discovery ke registry dan editor registry di UI sebelumnya berada di Non-Goals,
dan dibuka kembali di change `provider-presets-and-discovery`.)

## Decisions

### D1. Alias immutable

- Alias = string `[a-z0-9][a-z0-9._-]*` (tanpa `/` dan `:`), mis.
  `deepseek-v4.1-flash-1214`. Makna tetap selamanya: identitas model
  tertentu. Pengubahan arti = alias baru.
- Alias floating (mis. `deepseek-flash-latest`) HANYA bila `floating = true`;
  alias floating tetap disimpan apa adanya (bukan di-resolve ke tetap) dan
  catatan usage mencatat alias + rute aktual.
- Pensiun: `retired = true` + `retired_message`. Alias retired tetap
  ada di file selamanya (tidak dihapus, tidak dipakai ulang); request baru
  ditolak dengan pesan; histori tetap terbaca.
- Penjaga immutabilitas: file `models.lock` (di-commit di samping registry)
  menyimpan sidik jari `{alias -> fingerprint(identity)}` di mana
  `identity` = field identitas (`family`, bukan rute). Load menolak:
  alias hilang dari file tetapi ada di lock (dihapus = dipakai ulang
  berpotensi), dan alias yang `identity`-nya berubah (renamed/redefined).
  Rute (provider/model upstream) BUKAN identitas dan bebas diubah.

### D2. Skema TOML (`models.toml`)

Lokasi: `[registry] path` di `monoharness.toml` (default `models.toml`
sebelah config). Kunci HANYA berupa nama env var; `secrets.toml
[providers.<id>]` tetap boleh sebagai sumber nilai (bukan di registry).

```toml
schema = 1

# ---------- Provider: pengaturan SELALU ada ----------
[providers.palepale]
dialect            = "openai_chat"            # wajib: openai_chat | messages | gemini | ...
base_url           = "https://api.palepale.tech/v1"   # wajib
api_key_env        = "PALEPALE_API_KEY"       # wajib (nama env, bukan nilai)
nested_reasoning   = false   # kirim reasoning.effort nested (ganti send_reasoning_body)
response_format    = false   # false => skema output via prompt (ganti omit_response_format)
named_tool_choice  = false   # false => tool_choice hanya "auto"/"required"
parallel_tool_calls = false
output_limit_param = "max_tokens"             # opsional di level provider
omit_output_limit_for_reasoning = false
[providers.palepale.retry]
max_retries     = 2
backoff_base_ms = 500
honor_x_should_retry = true  # X-Should-Retry: false => jangan retry/failover transient
honor_retry_after    = true

[providers.openrouter]
dialect            = "openai_chat"
base_url           = "https://openrouter.ai/api/v1"
api_key_env        = "OPENROUTER_API_KEY"
nested_reasoning   = true
response_format    = true
named_tool_choice  = true
parallel_tool_calls = true
[providers.openrouter.retry]
max_retries = 2
backoff_base_ms = 500
honor_x_should_retry = true
honor_retry_after    = true

# ---------- Model: override OPSIONAL ----------
[models."deepseek-v4.1-flash-1214"]
display_name = "DeepSeek V4.1 Flash"
efforts      = ["off", "low", "medium", "high"]   # opsional
max_output   = 16384                              # opsional
capabilities = { reasoning = true, tools = true, vision = false }  # opsional override
routes = [
  { provider = "palepale",   model = "deepseek-v4.1-flash-1214" },
  { provider = "openrouter", model = "deepseek/deepseek-v4.1-flash-1214",
    nested_reasoning = true, max_output = 8192 },   # override rute (opsional)
]

[models."deepseek-flash-latest"]          # floating: eksplisit
floating     = true
display_name = "DeepSeek Flash (terbaru)"
routes = [{ provider = "palepale", model = "deepseek-flash-latest" }]

[models."legacy-model-0901"]
retired         = true
retired_message = "Dipensiunkan; gunakan deepseek-v4.1-flash-1214."
routes = [{ provider = "palepale", model = "legacy-model-0901" }]
```

Field provider wajib: `dialect`, `base_url`, `api_key_env`, `nested_reasoning`,
`response_format`, `named_tool_choice`, `parallel_tool_calls`, `retry.*`
(boleh default tersurat dari satu tabel `[defaults.provider]` hanya bila
ditulis eksplisit; tidak ada default diam-diam di kode). Provider keyless
lokal memakai `api_key_env = ""` + `keyless = true`.

### D3. Presedensi

`rute > model > provider`, per-field. Override rute/model hanya boleh
untuk: `display_name` (model), `efforts`, `capabilities`, `max_output`,
`nested_reasoning`, `response_format`, `named_tool_choice`,
`parallel_tool_calls`, `output_limit_param`. `dialect`, `base_url`,
`api_key_env` hanya di provider. Fungsi murni
`resolve_route(registry, alias, route_idx) -> ResolvedRoute` diuji tabel.

### D4. Rute & fallback

`routes` berurutan = prioritas. Fallback antar rute dalam satu alias
menggantikan `[model.fallback].targets` (kebijakan breaker
`failure_threshold`, `cooldown_secs`, `backoff_base_ms`, `max_retries`
tetap, kini di `[registry.fallback]`). Circuit breaker dikunci
`(provider_id, upstream_model)` seperti sekarang. Kegagalan non-transient
(auth, invalid output) tetap fail-closed tanpa fallback. Alias yang
berbeda TIDAK pernah saling fallback (itu pergantian identitas); fallback
hanya antar rute alias yang sama.

Retry/`X-Should-Retry`: respons dengan `X-Should-Retry: false` dan
`honor_x_should_retry = true` tidak di-retry pada rute yang sama dan
diklasifikasi non-retryable untuk rute itu (boleh lanjut ke rute
berikutnya hanya bila statusnya 5xx/429; 4xx klien fail-closed).
`X-Should-Retry: true` memaksa retry sesuai budget. `Retry-After`
dihormati bila `honor_retry_after`. Memakai `RetryBudget`/`parse_retry_after_ms`
yang ada di `openai.rs`.

### D5. Resolusi sekali per deployment

**Self-hosted MonoHarness.** `ServiceTargetResolver` genai 0.7
(`ServiceTargetResolver::from_resolver_fn(Fn(ServiceTarget) -> Result<ServiceTarget>)`;
`ServiceTarget { endpoint: Endpoint, auth: AuthData::from_env(..), model: ModelIden::new(AdapterKind, id) }`)
dipasang pada `Client::builder().with_service_target_resolver(..)`
(`genai_adapter.rs`). Resolver berjalan terakhir (setelah `ModelMapper`
memetakan `ModelIden`, sebelum auth) sehingga: input `ServiceTarget.model`
berisi alias; resolver memilih rute aktif dari `Arc<ArcSwap<Registry>>`,
mengganti `endpoint` (`base_url`), `auth` (`AuthData::from_env(api_key_env)`)
dan `model` (`AdapterKind` dari `dialect`, id upstream rute). Ini
menggantikan `build_service_target` per-request yang kini menyusun target
dari `ExecutionContext`. Jalur HTTP `openai.rs` memakai fungsi
`resolve_route` yang sama (satu sumber kebenaran), flag perilaku
menentukan bentuk payload.

**MonoSaaS.** Kunci operator tidak boleh masuk kontainer tenant.
Tenant MonoHarness memakai satu provider terkelola `monosaas-relay`
dengan model = alias apa adanya (opaque); registry tenant (ditulis
`runtime.ts`) hanya memuat provider relay + daftar alias (tanpa rute
upstream dan tanpa kunci). Relay MonoSaaS membaca `models.toml` operator
yang sama (pembaca TS di `MonoSaaS/server/model-registry.ts`) dan
me-resolve alias -> rute berurutan -> `base_url`, kunci dari env operator,
model upstream, flag perilaku, lalu menjalankan fallback/retry. Skema
didokumentasikan sekali di MonoHarness (`docs/model-registry.md`);
pembaca TS diuji terhadap fixture kontrak bersama
(`crates/gateway/tests/fixtures/model-registry/*.toml` + `expected.json`
yang dipakai test Rust dan test TS).

Tidak ada kondisi `if provider == "palepale"|"openrouter"` di core atau
relay; semua perbedaan = nilai flag.

### D6. Pergantian provider

Edit urutan `routes` (atau ganti `provider` rute) + `config.reload`.
Alias, soul, sesi, allowlist, usage tidak berubah. Usage mencatat alias
dan rute aktual (`provider`, `upstream_model`).

### D7. Flag perilaku menggantikan `compat_level`

Pemetaan: `send_reasoning_body` -> `nested_reasoning`;
`omit_response_format` -> `!response_format` (skema lewat prompt
`[OUTPUT_SCHEMA]`, sebelumnya level 2); `named_tool_choice=false` ->
`tool_choice` objek bernama diturunkan ke `"required"`; `parallel_tool_calls`
-> kirim/tidak `parallel_tool_calls`. Payload dibentuk DI AWAL dari flag,
bukan dilonggarkan setelah galat 400.

Pemetaan nama (task 0.1): registry `nested_reasoning` = `GenAiModelConfig::send_reasoning_body`,
`response_format` = `!omit_response_format`, `parallel_tool_calls` = `parallel_tool_calls`,
`retry.honor_x_should_retry` / `retry.honor_retry_after` = field config bernama sama,
`retry.backoff_base_ms` = basis `RetryBudget`. Flag `CatalogEntry` lama tetap sampai cutover gateway.
Implementasi D5: `GenAiModelProvider::with_registry` memasang `ServiceTargetResolver` genai
pada klien; `request.model` membawa nama rute (`alias` atau `alias#N`); resolusi per attempt
(reload di tengah satu panggilan paling jauh memengaruhi attempt berikutnya). Penyimpan snapshot
memakai `RwLock<Arc<Registry>>` (`RegistryHandle`), bukan `arc-swap`, agar tanpa dependensi baru.

`apply_compat_level` level 1 (membuang `tools`, `tool_choice`,
`reasoning_effort`) DIHAPUS. Eskalasi 400/422 DIHAPUS total (tanpa flag `adaptive`). Saat provider
menolak request (400/422), sistem gagal dengan galat `InvalidRequest`
yang bisa ditindaklanjuti: menyebut provider, field yang ditolak, dan
flag registry yang perlu diset (mis. `response_format = false`).
Konstanta `MAX_COMPAT_LEVEL` dan opsi `compat_level` dihapus.

### D8. Validasi saat load & hot reload

Galat tipe `RegistryError` (mengutip path kunci), fail-closed (registry
lama tetap aktif saat reload gagal):
- `unknown_provider`: rute merujuk provider yang tidak terdaftar.
- `missing_key_env`: `api_key_env` kosong/env tidak diset/`secrets.toml`
  tanpa kunci, untuk provider yang dirujuk rute aktif dan bukan keyless.
- `duplicate_alias`: alias ganda (TOML sudah menolak tabel ganda; juga
  alias beda huruf besar/kecil, atau `display_name` bentrok bila dipakai
  sebagai picker key).
- `renamed_or_redefined_alias`: lawan `models.lock` (D1).
- `retired_without_message`, `floating_unmarked` (nama berakhiran `-latest`
  tanpa `floating = true`), `empty_routes`, `bad_alias_charset`,
  `override_not_allowed` (override rute/model pada `dialect|base_url|api_key_env`),
  `missing_required_provider_field`.
Reload memakai `config.reload` (`config-reload` spec): registry dibangun
penuh, divalidasi, lalu `ArcSwap` atomik; request berjalan memegang
snapshot lama. `ReloadReport` memuat alias ditambah/dipensiunkan.

### D9. UI picker

`ProviderModel` menjadi `AliasModel { alias, display_name, efforts,
supports_reasoning, retired, floating }`; picker (`ProviderBrand.tsx`
tetap untuk ikon provider rute utama) menampilkan `display_name`,
menyembunyikan alias retired, dan menyimpan HANYA `alias`. Id upstream
tidak pernah dikirim ke klien web.

### D10. Allowlist/kebijakan admin MonoSaaS

`PlatformSettings.defaultModel/allowlist` berisi alias; `buildRelayForwardBody`
memvalidasi alias terhadap allowlist lalu me-resolve ke rute. Validasi
simpan Admin Settings menolak alias yang tidak ada/retired di registry.

## Risks / Trade-offs

- **Dua pembaca** (Rust+TS) dapat divergen -> fixture kontrak bersama +
  test lintas-bahasa di CI kedua repo.
- **`models.lock`** di-commit -> hanya sidik jari identitas; CI gagal bila berubah; dokumentasikan prosedur bump disengaja (alias baru).
- **Menghapus eskalasi compat** dapat memunculkan 400 yang dulu "ditutupi"
  -> sengaja; diagnostik menyebut flag yang harus diubah; uji parity
  Palepale (`run-parity.sh` dengan `PALEPALE_API_TEST`) sebelum rilis.
- **Flag provider wajib** membuat file panjang -> sediakan seed
  `models.example.toml` dan satu tabel `[defaults.provider]` eksplisit.
- **Konflik dengan perbaikan Palepale paralel** -> task 0 menyelaraskan
  nama flag; bila perbaikan itu mendarat dulu, tasks 4/5 menyerapnya.
- **Failover lintas provider** dapat mengubah perilaku model (efek
  tokenizer/harga) -> usage mencatat rute aktual; fallback bisa
  dimatikan per alias (`fallback = false`).
- **Reload saat turn berjalan** -> snapshot per request; tidak ada
  perubahan di tengah turn.

## Migration Plan

Tanpa migrasi (pra-rilis): hapus data, buat `models.toml`, jalankan
ulang. Config lama ditolak dengan pesan yang menunjuk
`docs/model-registry.md`. Rollback = revert change + reset data.

## Decisions log (keputusan owner)

1. `models.toml` operator MonoSaaS berada di `MonoSaaS/deploy/` (di-commit dan di-review; kunci hanya lewat env).
2. `models.lock` di-commit di samping registry; CI GAGAL bila sidik jari identitas sebuah alias berubah (cek `registry-lock-check` di kedua repo).
3. Alias floating TIDAK boleh ada di allowlist MonoSaaS (hanya alias tetap); floating tetap opsi self-host.
4. Eskalasi 400/422 dihapus total; tidak ada flag `adaptive`.
