# Change: Hosted Runtime Auth & Tenant Policy

## Why

MonoHarness web hari ini hanya mengenal auth browser single-owner
(boot token → sesi persisten `web_auth_sessions.json` → cookie +
CSRF bound session, `crates/web/src/auth.rs`). Konsumen hosted
(MonoSaaS) karenanya terpaksa berpura-pura menjadi browser: login
upstream dengan kredensial env, menyimpan sesi browser downstream,
menukar `csrf_token` pada payload `/api/status`, dan me-rewrite
payload bisnis agar kebijakan model SaaS terlihat seperti jawaban MH.
Setiap lapisan terjemahan itu adalah kelas bug yang bisa lahir ulang
(inventaris lengkap: MonoSaaS
`openspec/changes/hosted-mode-migration/phase-0-seam-inventory.md`,
temuan F-01..F-27).

## What Changes

- **Hosted mode** sebagai mode auth tambahan yang resmi dan generik:
  MonoHarness menerima token layanan bertanda tangan Ed25519 berumur
  pendek dari control plane, terikat ke satu tenant runtime dan scope
  operasi. Perbedaan dari standalone hanya adapter autentikasi +
  konfigurasi deployment; seluruh runtime core, handler, dan perilaku
  turn/tool/sesi identik.
- **Tenant policy** sebagai representasi berversi monoton yang
  ditegakkan MH saat pemilihan model dan saat tulis config/souls —
  menggantikan kebutuhan konsumen men-clamp payload baca.
- **Handshake kompatibilitas** pada `/api/status`: `api_version`,
  `kit_version` minimum, dan `capabilities` (termasuk kepemilikan
  artifact) agar konsumen dapat fail-closed pada pasangan tak cocok
  secara eksplisit, menggantikan pengetahuan pin yang di-hardcode.
- **`status` hosted tidak pernah memuat `csrf_token`**; fallback
  mensintesis token dari boot token (F-22) dihapus untuk kedua mode
  bila sesi tidak valid.

## Out of Scope

- Mengubah jalur standalone (CLI lokal, boot token, register/login
  owner) — tetap persis seperti sekarang.
- Menggabungkan MonoSaaS ke repo ini; MonoSaaS adalah satu konsumen
  resmi, bukan satu-satunya jalur hosted yang mungkin.
- Multi-tenant di dalam satu proses MH: satu proses tetap satu
  tenant (satu data-dir); isolasi lintas tenant adalah penolakan
  token yang binding-nya tidak cocok, bukan fitur routing baru.
- UI kit menjadi bagian change ini selain field handshake; packaging
  kit adalah track Phase 6 roadmap MonoSaaS.

## Impact

- Affected specs: capability baru `hosted-runtime-auth`; rujukan
  konsumen di MonoSaaS `auth-and-proxy`.
- Affected crates: `crates/web` (middleware auth, status, config/
  souls write path, provider model list), kemungkinan kecil
  `crates/gateway` hanya bila penegakan policy model perlu titik
  yang sama dengan pemilihan model existing — dibuktikan audit
  Phase 2, bukan diasumsikan.
- Backward compatibility: hosted aktif hanya bila verifier
  terkonfigurasi eksplisit (berkas provisioning); tanpa itu perilaku
  standalone tidak berubah satu bit pun. Konsumen lama (jalur
  browser-session) tetap bekerja sampai migrasi Phase 4/8 selesai.
