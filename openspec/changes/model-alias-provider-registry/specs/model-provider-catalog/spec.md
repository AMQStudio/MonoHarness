# model-provider-catalog Delta Spec

## ADDED Requirements

### Requirement: Registry TOML tunggal untuk provider dan model
MonoHarness SHALL memuat satu file registry TOML (`models.toml`) yang mendaftarkan provider (`[providers.<id>]`) dan model (`[models."<alias>"]`). Setiap provider MUST menyatakan `dialect`, `base_url`, `api_key_env`, flag perilaku (`nested_reasoning`, `response_format`, `named_tool_choice`, `parallel_tool_calls`), dan kebijakan retry. File SHALL NOT memuat nilai kunci API.

#### Scenario: Registry valid dimuat
- **WHEN** `models.toml` berisi provider `palepale` dan `openrouter` lengkap serta alias `deepseek-v4.1-flash-1214` dengan dua rute
- **THEN** registry termuat dan `resolve_route` mengembalikan rute palepale dengan `nested_reasoning=false` dan rute openrouter dengan `nested_reasoning=true`

#### Scenario: Kunci literal ditolak
- **WHEN** sebuah provider memuat field `api_key` berisi nilai
- **THEN** load gagal dengan `RegistryError` yang menyebut path kunci tersebut

### Requirement: Alias model immutable sebagai satu-satunya identitas tersimpan
Soul, sesi, kebijakan admin, allowlist, catatan usage, dan picker UI SHALL menyimpan hanya alias model. Arti sebuah alias MUST NOT berubah dan alias MUST NOT dipakai ulang; alias dipensiunkan lewat `retired = true` dengan `retired_message`. Alias floating MUST dideklarasikan eksplisit (`floating = true`).

#### Scenario: Alias dihapus atau didefinisikan ulang ditolak
- **WHEN** alias yang ada di `models.lock` hilang dari file atau identitasnya berubah
- **THEN** load gagal dengan `renamed_or_redefined_alias` dan registry lama tetap aktif

#### Scenario: CI gagal saat identitas alias berubah
- **WHEN** sidik jari identitas sebuah alias berbeda dari `models.lock` yang di-commit
- **THEN** pemeriksaan CI gagal

#### Scenario: Alias retired
- **WHEN** request memakai alias `retired = true`
- **THEN** request ditolak dengan `retired_message` dan histori yang memuat alias itu tetap terbaca

### Requirement: Presedensi resolusi rute atas model atas provider
Nilai efektif setiap setting yang dapat di-override SHALL ditentukan dengan presedensi override rute, lalu override model, lalu default provider. `dialect`, `base_url`, dan `api_key_env` MUST hanya berasal dari provider.

#### Scenario: Override rute menang
- **WHEN** provider openrouter memakai `nested_reasoning=true` dan sebuah rute menimpa `nested_reasoning=false`
- **THEN** request pada rute itu tidak mengirim `reasoning` nested

#### Scenario: Override terlarang
- **WHEN** sebuah rute menimpa `base_url`
- **THEN** load gagal dengan `override_not_allowed`

### Requirement: Validasi registry fail-closed saat load
Load registry SHALL gagal dengan `RegistryError` bertipe untuk: provider tak dikenal pada rute, env kunci hilang untuk provider non-keyless yang dirujuk, alias duplikat, alias berganti arti, rute kosong, alias retired tanpa pesan, dan alias bernama `-latest` tanpa `floating = true`.

#### Scenario: Provider tak dikenal
- **WHEN** sebuah rute menyebut provider `ghost` yang tidak terdaftar
- **THEN** load gagal dengan `unknown_provider` menyebut alias dan indeks rute

#### Scenario: Env kunci hilang
- **WHEN** `api_key_env = "PALEPALE_API_KEY"` dan env tidak diset serta `secrets.toml` tidak memuat kunci
- **THEN** load gagal dengan `missing_key_env` menyebut nama env (bukan nilai)

### Requirement: Resolusi tepat sekali per deployment
Pada MonoHarness self-hosted, resolusi alias ke endpoint, auth, dan model upstream SHALL dilakukan oleh `ServiceTargetResolver` genai. Pada MonoSaaS, MonoHarness tenant MUST mengirim alias apa adanya ke `monosaas-relay` dan relay SHALL me-resolve memakai file dan skema yang sama; kunci operator MUST NOT memasuki kontainer tenant. Core dan relay MUST NOT memuat percabangan khusus nama provider.

#### Scenario: Tenant tidak memegang rute upstream
- **WHEN** config tenant ditulis
- **THEN** ia memuat alias dan provider `monosaas-relay` tanpa `base_url` upstream maupun kunci operator

### Requirement: Flag perilaku menggantikan eskalasi compat_level
Bentuk payload SHALL ditentukan oleh flag perilaku provider/model/rute. Sistem MUST NOT membuang atau mengubah field payload sebagai respons terhadap HTTP 400/422; tidak ada eskalasi kompatibilitas.

#### Scenario: 400 tidak membuang tools
- **WHEN** provider menjawab 400 pada request yang membawa `tools` dan `reasoning_effort`
- **THEN** kegagalan dilaporkan sebagai `InvalidRequest` yang menyebut provider, field yang ditolak, dan flag registry yang perlu diset, dan tidak ada retry yang memodifikasi payload

## REMOVED Requirements

### Requirement: Legacy Configuration Keeps Working
**Reason**: Kebijakan pra-rilis tanpa kompatibilitas mundur; konfigurasi `model_endpoint`/`model_api_key`/`[providers.custom.*]` diganti registry TOML.
**Migration**: Tidak ada migrasi; buat `models.toml` dan reset data. Dicatat di `CHANGELOG.md` v0.1.0-rc.2 "Breaking changes".
