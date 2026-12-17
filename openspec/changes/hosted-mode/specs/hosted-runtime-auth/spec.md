# hosted-runtime-auth Delta Spec

## ADDED Requirements

### Requirement: Hosted mode memakai token layanan asimetris berumur pendek
Bila trust config hosted terkonfigurasi, MonoHarness SHALL
mengautentikasi request API dengan JWT Ed25519 berumur maksimum 60
detik yang memuat `iss`, `sub`, `aud`, `tenant_id`, `scope`, `iat`,
`exp`, dan `jti` dengan header `kid`. MH SHALL hanya memegang public
key verifier. Konfigurasi boot hosted yang ada tetapi tidak valid
SHALL menggagalkan startup secara eksplisit.

#### Scenario: Token valid dari control plane pemilik tenant
- **WHEN** request membawa token Ed25519 valid dengan `tenant_id` dan `aud` sama dengan binding boot proses ini
- **THEN** request diproses seperti sesi terautentikasi pada operasi yang tercakup scope-nya

#### Scenario: Trust config hosted rusak
- **WHEN** berkas trust hosted ada tetapi verifier tidak terbaca
- **THEN** proses gagal start dengan error eksplisit dan tidak turun ke auth cookie standalone

### Requirement: Binding tenant ditegakkan di setiap request
MH SHALL menolak token yang `tenant_id`/`aud`-nya berbeda dari
tenant terikat-boot proses ini, dari sumber mana pun.

#### Scenario: Token tenant lain ditolak
- **WHEN** token valid secara kriptografis ditandatangani issuer yang sama tetapi untuk tenant lain
- **THEN** MH menjawab `tenant_mismatch` dan tidak menjalankan handler

### Requirement: Scope dipetakan ke operasi nyata
MH SHALL mengizinkan operasi hosted hanya bila scope token mencakup
operasi tersebut, dengan pemetaan scope↔operasi sesuai kontrak
design. Operasi `runtime:admin` SHALL NOT diberikan kepada token
sesi pengguna akhir.

#### Scenario: Scope kurang untuk mutasi config
- **WHEN** token hanya ber-scope `turn:submit` memanggil PATCH config
- **THEN** MH menjawab `scope_insufficient`

### Requirement: Token berhenti berlaku dan tidak dapat difallback
MH SHALL menolak token kedaluwarsa (`token_expired`), issuer/audience/
kid tak dikenal, dan `iat` di masa depan di luar toleransi skew.
Hosted mode SHALL NOT menerima cookie sesi browser sebagai fallback.

#### Scenario: Cookie sesi valid tanpa token hosted
- **WHEN** mode hosted aktif dan request hanya membawa cookie `mono_session`
- **THEN** MH menolak; tidak ada jalur cookie yang dibuka

### Requirement: Tenant policy berversi monoton dengan high-water mark persisten
MH SHALL menegakkan `tenant_policy.json` yang tervalidasi schema,
tenant, dan integritasnya; menolak versi di bawah high-water mark
persisten lintas restart; dan menolak semua model (deny-by-default)
bila policy absen pada mode hosted.

#### Scenario: Policy lama setelah restart ditolak
- **WHEN** runtime pernah menerima policy v12 lalu restart dan disajikan v10
- **THEN** v10 ditolak, high-water mark tetap 12, entitlement v12 tetap berlaku

#### Scenario: Submit turn dengan model di luar entitlement
- **WHEN** turn disubmit dengan model yang tidak ada di `models.allowed` policy aktif
- **THEN** MH menolak sebelum eksekusi; tidak mengganti model diam-diam

### Requirement: Penegakan policy pada titik tulis
Update config dan souls melalui API SHALL menolak nilai model yang
tidak entitled pada saat tulis, sehingga payload baca tidak perlu
dimutilasi konsumen.

#### Scenario: Tulis souls dengan model non-entitled
- **WHEN** souls update menyertakan model di luar allowlist policy
- **THEN** MH menjawab 422 dengan kode error policy dan tidak menyimpan nilai tersebut

### Requirement: Status memuat handshake kompatibilitas
`GET /api/status` SHALL memuat `api_version`, `kit_version_min`,
`auth_mode`, `tenant_id` (hosted saja), dan `capabilities` termasuk
`artifact_ownership`. Respons status SHALL NOT memuat `csrf_token`
yang dapat dipakai tanpa sesi atau token valid.

#### Scenario: Konsumen mendeteksi pasangan tak cocok
- **WHEN** kit konsumen lebih tua dari `kit_version_min` yang diumumkan harness
- **THEN** konsumen dapat menolak secara fail-closed dengan error khusus sebelum memakai API mutasi

### Requirement: Perilaku standalone tidak berubah
Tanpa trust config hosted, seluruh jalur auth standalone (boot token,
register/login owner, sesi persisten, CSRF terikat sesi, loopback
Host/Origin) SHALL berperilaku identik dengan sebelum change ini.

#### Scenario: Instalasi lokal tanpa trust config
- **WHEN** MH di-start tanpa berkas trust hosted
- **THEN** flow boot-token dan login owner lama bekerja tanpa perubahan perilaku
