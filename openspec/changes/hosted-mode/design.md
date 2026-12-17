# Design: Hosted Runtime Auth & Tenant Policy

Status: DRAFT Phase 1 — untuk persetujuan pemilik sebelum implementasi.
Prinsip: build capabilities into MonoHarness, not workarounds into
MonoSaaS. Keberhasilan migrasi diukur dari tanggung jawab yang hilang
di integration layer konsumen, bukan kode baru di sini.

## 1. Mode auth

Keputusan pemilik (2026-12-16): mode auth dipilih **eksplisit** lewat
konfigurasi — bukan dideteksi dari keberadaan secret. Bentuk yang
diimplementasikan: berkas trust `hosted_auth.json` di data-dir wajib
memuat `"mode": "hosted"`; berkas yang ada tanpa mode itu, atau tanpa
public key/tenant yang valid, menggagalkan startup (anti-downgrade).
Berkas absen total = standalone, perilaku existing utuh.

MonoHarness web punya dua mode yang dipilih saat konfigurasi boot:

| | Standalone (existing) | Hosted (baru) |
| --- | --- | --- |
| Identitas | Sesi browser owner (`mono_session` + CSRF terikat sesi) | Token layanan Ed25519 dari control plane |
| CSRF | Wajib untuk mutasi (`x-mono-csrf`) | Tidak ada cookie ambient di MH → CSRF di edge konsumen; token layanan bukan ambient credential |
| Loopback Host | Wajib | Wajib (tetap) |
| Origin check mutasi | Loopback origin terikat port | Mahar token; `Origin` browser tidak pernah sampai (dihapus proxy) |
| Fail-closed | Tanpa sesi valid → 401 | Verifier terkonfigurasi tetapi token absen/invalid → 401/403; **tidak ada** fallback senyap ke jalur cookie |

Pemilihan mode: keberadaan berkas trust hosted yang ditulis
provisioning control plane (`hosted_auth.toml` di data-dir, schema
di §4). Bila berkas ada tetapi rusak/tidak terbaca → MH gagal-start
dengan error eksplisit (fail-closed), bukan turun ke standalone.
Bila berkas tidak ada → standalone murni, perilaku lama utuh.

## 2. Kontrak token layanan

Format: JWT ringkas, algoritma `EdDSA` (Ed25519). Verifier hanya
memegang public key (`kid` → PEM/hex Ed25519) — MH secara struktural
tidak bisa me-mint token. Header wajib: `alg`, `kid`, `typ=JWT`.

Klaim wajib dan divalidasi setiap request:

| Klaim | Makna | Validasi MH |
| --- | --- | --- |
| `iss` | Issuer control plane (mis. `monosaas-control`) | Persis nilai dari trust config |
| `sub` | Identitas pemanggil (`user:<id>` atau `service:…`) | Non-kosong; untuk audit/telemetry, bukan penentu otorisasi tenant |
| `aud` | Runtime tenant tujuan (`tenant:<id>` binding boot) | Persis binding tenant proses ini |
| `tenant_id` | Tenant pemilik entitlement | `== aud` dan `==` binding boot |
| `scope` | Daftar operasi yang diizinkan (§3) | Operasi request harus tercakup |
| `iat` | Waktu terbit | Tidak di masa depan melampaui skew toleransi |
| `exp` | Kedaluwarsa | TTL maksimum 60 detik dari `iat`; `exp-iat > 60` ditolak; toleransi clock skew **5 detik** (keputusan pemilik, lebih ketat dari RFC 7519) |
| `jti` | Unik per token | Wajib hadir (semantik replay dibatasi binding tenant + TTL pendek; pencatat jti persisten bukan syarat v1) |

Penolakan selalu eksplisit dan terbedakan untuk telemetri:
`token_expired`, `token_bad_aud`, `token_bad_iss`, `token_bad_kid`,
`tenant_mismatch`, `scope_insufficient`, `bad_host`, `unauthorized`.
Tidak ada pesan generik yang menelan penyebab pada jalur hosted.

### Scope → operasi

Scope bukan label dekoratif; pemetaannya adalah kontrak hurufiah:

| Scope | Operasi yang diizinkan |
| --- | --- |
| `turn:submit` | Chat SSE submit/cancel/regenerate, stream turns |
| `sessions:read/write` | List/create/patch/delete sesi, messages, souls read |
| `souls:write` | Create/update/delete souls |
| `config:write` | PATCH config ter-scope (tunduk tenant policy §5) |
| `providers:read` | List providers/models (read-only; tulis provider managed tetap ditolak oleh `reject_if_provider_managed` existing) |
| `workspace:read/write` | Files/artifacts plugin workspace, attachments |
| `approvals:act` | Keputusan approval HITL |
| `runtime:admin` | Setup-complete, plugin/provider management, restart — default TIDAK diberikan ke sesi pengguna akhir |

Token pengguna akhir yang di-mint SaaS membawa subset kecuali
`runtime:admin`. Konsumen yang butuh operasi di luar daftar ini
mengajukan perluasan kontrak — bukan menerjemahkan diam-diam.

Token hanya divalidasi saat request dimulai. Kedaluwarsa di tengah
SSE/eksekusi turn yang sudah berjalan **tidak** menghentikannya;
cancel, approval, dan reconnect memakai token baru (keputusan pemilik).

### Rotasi kunci

Trust config memuat banyak `kid` aktif. Rotasi = tambah `kid` baru
(verifier menerima yang lama selama jendela transisi), pindahkan
minting, cabut `kid` lama di provisioning berikutnya. Boot MH dengan
`kid` aktif yang isinya tidak valid → gagal-start eksplisit.
Private key tidak pernah ada di image/data-dir tenant.

## 3. Siapa mengklaim apa (identitas)

SaaS-user ≠ MH-soul. Satu proses MH = satu tenant SaaS + banyak soul
internal MH. Token `tenant_id`/`aud` mengikat proses; `sub` hanya
atribusi audit. MH **menolak lintas tenant** walau token valid
untuk tenant lain dan walau request datang dari loopback oleh
pengirim tepercaya mana pun — binding adalah konfigurasi boot
proses ini, bukan klaim yang bisa dipilih pemanggil.

## 4. Trust config & provisioning

Provisioning menulis ke data-dir tenant (0600, atomic):
`hosted_auth.toml` berisi `tenant_id`, `iss`, daftar verifier
(`kid` + public key), dan path policy (§5). Ini menggantikan
langkah registrasi owner browser untuk tenant hosted (temuan F-03):
tidak ada `web_auth.json` yang dibuat, tidak ada boot token yang
di-scrape dari log.

## 5. Tenant policy

`tenant_policy.json` di data-dir, ditulis control plane:
atomic write (tmp+rename+fsync), mount read-only dari sisi runtime
bila platform mendukung, validasi sebelum diterima:

Skema minimal strict (keputusan pemilik; tanpa secret apa pun —
billing/subscription tetap urusan SaaS):

```json
{
  "schema_version": 1,
  "policy_version": 12,
  "tenant_id": "tenant_001",
  "issued_at": "2026-12-16T12:00:00Z",
  "models": {
    "allowed": ["z-ai/glm-5.3:free"],
    "default": "z-ai/glm-5.3:free",
    "byok_allowed": false
  }
}
```

`schema_version` menentukan kompatibilitas format (≠1 ditolak),
`policy_version` menentukan urutan, `tenant_id` wajib cocok dengan
binding runtime. Integritas = SHA-256 atas isi berkas yang dicatat
HWM saat penerimaan: versi sama dengan digest berbeda ditolak.
Catatan residual: rollback **seluruh volume** ikut me-rollback HWM
di dalamnya; mitigasinya bukan di berkas ini — relay SaaS tetap
menegakkan entitlement terkini secara independen (kunci provider
hanya di SaaS), sehingga volume rollback tidak memberi akses model
di luar entitlement relay.

- **High-water mark persisten**: versi tertinggi yang pernah diterima
  disimpan di berkas state terpisah; policy versi lebih rendah
  ditolak setelah restart maupun rollback software. Rollback policy
  yang sah = control plane menerbitkan versi baru berisi konfigurasi
  lama.
- **Semantik penegakan**:
  - Submit turn (`turn:submit`): model di luar `allowed` ditolak
    sebelum eksekusi; `enforce_one` mengunci ke `default`.
  - Tulis config/souls: nilai model non-entitled ditolak pada titik
    tulis (4xx native), sehingga payload baca tidak perlu di-clamp
    konsumen (temuan F-07 hilang).
  - Providers list: model provider `managed` dibatasi ke `allowed`
    di sumbernya; metadata reasoning/efforts dari discovery MH
    existing, bukan sintesis konsumen (F-06/F-25 hilang).
- Tanpa berkas policy pada mode hosted: semua model ditolak
  (deny-by-default) selain pesan konfigurasi eksplisit — tenant
  hosted tidak pernah jatuh ke allowlist bawaan kode.
- Perubahan policy: **hot reload tanpa restart** (keputusan pemilik)
  — watcher polling ringan atas direktori (mount direktori, bukan
  bind-mount satu berkas, agar atomic replacement terlihat); policy
  invalid tidak diaktifkan: versi aktif terakhir dipertahankan dan
  status melaporkan `degraded` secara eksplisit. Untuk pencabutan
  entitlement, relay menolak tanpa menunggu reload runtime.
  Acknowledgment lewat `/api/status` (`policy_state`,
  `active_version`, digest). Tidak ada Redis/broker/config-service.

## 6. Handshake kompatibilitas

`GET /api/status` (kedua mode) menambah:

```json
{
  "api_version": 1,
  "kit_version_min": "0.1.0",
  "auth_mode": "standalone" | "hosted",
  "tenant_id": "… (hanya hosted)",
  "capabilities": { "artifact_ownership": true }
}
```

Konsumen yang melihat pasangan kit↔harness tak cocok SHALL menolak
dengan error khusus tertelemetri — menggantikan pengetahuan pin
tiap produk (F-20, F-24). `version` existing dipertahankan.
Mode hosted menambah acknowledgment policy: `policy_state`
(`ok|missing|degraded`), `policy_active_version`, dan digest policy
aktif — inilah bukti runtime sudah me-reload entitlement terkini.

## 7. Threat model (ringkas)

| Ancaman | Mitigasi kontrak |
| --- | --- |
| Pemalsuan identitas dari browser | Proxy menghapus header identitas/CSRF browser; MH hanya percaya token terverifikasi + binding boot |
| Replay token antar-tenant | `aud`/`tenant_id` == binding proses; tenant lain otomatis `tenant_mismatch` |
| Replay token dalam tenant | TTL 60 dtk + `jti`; paparan dibatasi ke channel loopback/socket tenant itu sendiri |
| Eksposur endpoint hosted ke jaringan | Loopback `Host` tetap wajib; bind tetap loopback container |
| MH dikompromikan menjadi minter | Asimetris Ed25519: MH hanya public key |
| Rollback entitlement diam-diam | High-water mark persisten; versi lebih rendah ditolak |
| Policy JSON setengah tertulis | Atomic write + validasi integritas sebelum pakai; gagal valid = pertahankan versi terakhir yang sah, laporkan |
| Clock skew container | `iat` masa depan ditolak di luar ±30 dtk; TTL pendek menekan jendela |
| Kebocoran minting material ke tenant | Private key hanya di environment server control plane; tidak masuk image/env tenant |
| Downgrade ke cookie auth | Mode dipilih trust config; rusak → gagal-start, tidak turun mode |

Residual yang diterima sadar: siapa pun yang sudah memegang
loopback/socket proses tenant berada di dalam trust boundary tenant
itu — hosted mode tidak mengklaim melindungi dari host yang sudah
dikompromikan; ia melindungi antar-tenant dan dari browser.

## 8. Strategi migrasi (per fase roadmap)

1. **Phase 1** — spec ini + delta konsumen disetujui.
2. **Phase 2** — cabang hosted di `require_api_auth` existing
   (`crates/web/src/routes.rs`) + policy loader + handshake.
   L0 contract test wajib: kedaluwarsa, `aud`/`iss`/`kid` salah,
   lintas tenant, scope kurang, status tanpa csrf_token,
   policy high-water lintas restart. Standalone test existing
   (`web_tests.rs`, audit regression) harus tetap hijau utuh.
3. **Phase 3** — parity standalone≡hosted (L1) + live-provider
   L3/L2 dari roadmap konsumen; hostile-token suite.
4. **Phase 4** — konsumen menghapus rewrite (F-04, F-07 pembacaan,
   F-25) setelah parity; jalur lama tetap di belakang flag.
5. **Phase 5** — penegakan policy penuh (F-06, F-08, F-09 di
   konsumen pensiun).
6. **Phase 8** — jalur browser-session konsumen dihapus; rollback
   hosted→pin lama teruji sebelum penghapusan.

## 9. Rollback

- Software: trust config per tenant dapat dicabut provisioning
  (mode kembali standalone) atau pin manifest konsumen dikembalikan
  ke digest sebelumnya — tenant data persisten di volume tidak
  disentuh kedua jalur.
- Policy: tidak pernah rollback dengan menurunkan versi (§5).
- Kegagalan start karena trust config rusak adalah perilaku yang
  diinginkan (fail-closed); runbook provisioning menulis ulang
  berkas, bukan MH menebak.

## 10. Definition of Done (sisi MH)

- [ ] Hosted dan standalone berbagi seluruh handler runtime; diff
      mode terbatas pada middleware auth + loader policy + status.
- [ ] Semua skenario penolakan §2 teruji L0 dengan kode error
      terbedakan; tidak ada fallback senyap antar-mode.
- [ ] Policy high-water mark terbukti lintas restart (test).
- [ ] `status` tidak memuat csrf_token yang dapat dipakai tanpa
      sesi/token valid di mode mana pun (F-22).
- [ ] Standalone behavior byte-identical untuk test existing.
- [ ] Parity standalone≡hosted untuk operasi: submit turn, cancel,
      sesi CRUD, souls, config write, providers list, attachments,
      artifacts, approvals (L1 + L3 konsumen).

## 11. Keputusan pemilik yang mengunci Phase 2 (2026-12-16)

- Skema `tenant_policy.json` minimal strict berversi (§5), tanpa
  credential; HWM menyimpan versi + digest.
- Package kit: `@monoharness/mono-kit` (bukan `@monoagens/…`) —
  source of truth repo MonoHarness, publisher CI MH; perbedaan
  `prefixApiUrl` diselesaikan sebagai konfigurasi client yang
  diinjeksikan konsumen, bukan conditional SaaS dalam komponen.
- Origin operator SaaS dipertahankan terpisah selama Phase 2
  (host-only cookie, origin tervalidasi eksplisit); evaluasi
  penyederhanaan F-15 kembali di Phase 8.
- Reload policy: atomic write + hot reload + acknowledgment (§5).
- Token: TTL 60 dtk, skew 5 dtk, Ed25519, issuance per request,
  `aud` = identitas runtime instance, keyring `kid`, tanpa
  algorithm fallback, tanpa cookie fallback (tabel §1–2).
- Gate penerimaan Phase 2 (16 butir) ada di tasks.md change ini.

## 12. Telemetry & feedback A/B (tambahan pemilik, Phase 2)

Dua kanal pembelajaran, dipisah mengikuti batas data:

- **Di dalam runtime tenant (MH)**: `web_telemetry.jsonl` (event
  auth/policy/feedback, tanpa material token, rotasi 1 MiB) dan
  `web_feedback.jsonl` — preferensi A/B per pesan (`a` = suka
  jawaban ini, `b` = lebih suka jawaban lain) lengkap dengan
  subject token, turn/message id, model, komentar opsional.
  Inilah bahan Mono (soul) belajar dalam tenant-nya sendiri.
- **Di control plane (SaaS)**: hanya sinyal agregat
  (`feedback/answer_preference` {choice, turnId, model}) untuk
  optimasi lintas tenant. Komentar bebas dan isi percakapan tidak
  pernah diteruskan — selaras Kebijakan Privasi Early Access
  MonoSaaS (training hanya dari data benar-benar anonim;
  pseudonim/didentifikasi tetap data pribadi). Agregasi hitungan
  per model tidak mengandung isi percakapan.
- Endpoint: `POST /api/turns/feedback`, scope `sessions:write`.
  Pilihan dinormalisasi (`a|prefer_a|up|positive|good` →
  `a`; `b|prefer_b|down|negative|bad` → `b`); selain itu 400.
  Kegagalan penyimpanan adalah 500 yang terlihat, bukan sukses
  palsu. UI kit: tombol A/B di toolbar pesan dengan revert visual
  bila request gagal.
