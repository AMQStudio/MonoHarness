# Tasks — Hosted Runtime Auth & Tenant Policy

Phase 1 (spec) adalah deliverable saat ini. Implementasi menunggu
persetujuan pemilik atas design.md, terutama: pemilihan library
JWT/Ed25519 yang lolos `deny.toml`, semantik reload policy
(file watch vs per-request), dan toleransi clock skew.

## Phase 1 — OpenSpec (SELESAI sebagai draft)
- [x] `proposal.md` — why, what, out of scope, impact.
- [x] `design.md` — kontrak token (§2), pemetaan scope (§2),
      rotasi kunci, trust config (§4), tenant policy +
      high-water mark (§5), handshake (§6), threat model (§7),
      migrasi (§8), rollback (§9), DoD (§10).
- [x] `specs/hosted-runtime-auth/spec.md` — delta requirements
      dengan skenario.
- [ ] Persetujuan pemilik atas design.md.
- [ ] `openspec validate hosted-mode --strict` hijau.

## Phase 2 — Hosted authenticator + policy loader (SELESAI 2026-12-16)
- [x] Library JWT/Ed25519 dievaluasi terhadap deny.toml MH
      (lisensi, advisories): `jsonwebtoken 9` (EdDSA via ring);
      `cargo deny check licenses advisories bans` OK;
      clippy `-D warnings` bersih.
- [x] Cabang hosted di `require_api_auth` (`crates/web/src/routes.rs`):
      verifikasi klaim lengkap, binding tenant boot, pemetaan
      scope→operasi, kode error terbedakan, fail-closed;
      cookie browser ditolak di hosted mode.
- [x] Trust config loader (`hosted_auth.json`, mode eksplisit):
      absen = standalone; rusak/tanpa mode = gagal-start (panic
      startup dengan pesan eksplisit, bukan downgrade).
- [x] Tenant policy loader (`crates/web/src/hosted.rs`):
      validasi strict `deny_unknown_fields`, schema_version 1,
      tenant binding, high-water mark persisten (versi+digest,
      atomic write), deny-by-default, hot reload polling 1 dtk,
      invalid → pertahankan versi aktif + `degraded`.
- [x] Penegakan titik tulis: config/souls update + chat submit
      menolak model non-entitled (422 `policy_model_not_entitled`);
      providers list difilter ke entitlement.
- [x] `status`: handshake §6 (`api_version`, `kit_version_min`,
      `auth_mode`, `capabilities`, policy ack); sintesis
      csrf_token tanpa sesi valid dihapus (F-22) di kedua mode —
      unauthenticated tidak pernah menerima token yang dapat dipakai.
- [x] L0 contract/security tests (`tests/hosted_tests.rs`, 12 test +
      3 unit): token valid/kedaluwarsa/TTL berlebihan, aud/iss/
      tenant/kid/signature/algoritma salah, scope kurang, cookie
      ditolak, rotasi kid, auth-state native, policy hot reload +
      HWM lintas restart, missing policy deny, providers filter,
      error tanpa material token, standalone tanpa regresi.
      Full `monoharness-web` crate suite hijau (42+13+12+2+18).
- [x] 16-gate acceptance Phase 2 pemilik terpenuhi di level
      kontrak MH (butir "instalasi invalid menggagalkan startup"
      dibuktikan di loader + wiring `AppState::new` panic;
      "tidak ada token sensitif dalam log" dibuktikan test
      error-telemetry; cargo deny/clippy/test suite hijau).
      Leg production-parity + real-model E2E browser adalah
      verifikasi subagent terpisah (Orca browser, Muse Ember 1.1
      non-free effort max, key _TEST) — hasilnya menyusul.

## Tambahan pemilik — Telemetry + feedback A/B (SELESAI backend+UI MH)
- [x] Telemetry MH `web_telemetry.jsonl` (rotasi 1 MiB): event
      auth_rejected, scope_rejected, policy_accepted,
      policy_rejected, feedback_recorded, feedback_store_failed.
      Tidak pernah memuat material token.
- [x] Endpoint `POST /api/turns/feedback` (scope `sessions:write`):
      choice `a` (prefer this) / `b` (prefer different), sinonim
      dinormalisasi, record strict ke `web_feedback.jsonl`
      (subject dari token), kegagalan simpan terlihat sebagai 500.
- [x] Kit MH: `api.submitFeedback` + tombol A/B di MessageToolbar
      (testid feedback-a/feedback-b, i18n en/id).
- [x] Mirror SaaS: allowlist `turn-feedback` + metadata allowlist
      `choice`/`turnId` + event `feedback/answer_preference`.
      Komentar bebas & isi chat TIDAK pernah keluar volume tenant —
      sesuai Kebijakan Privasi Early Access (pelatihan hanya dari
      data benar-benar anonim; agregat hitungan pilihan per model
      adalah sinyal optimasi SaaS). Konsumsi kit vendor SaaS
      mengikuti Phase 6 package sync.

## Phase 3 — Parity (bersama roadmap konsumen)
- [ ] Parity standalone≡hosted di L1 untuk operasi inti.
- [ ] Hostile-token suite + policy rollback suite.

## Phase 4–5 — Konsumen menghapus rewrite
- [ ] MonoSaaS menghapus clamp baca & sintesis (F-04, F-07, F-25),
      lalu rewrite providers/chat/policy-PATCH (F-06, F-08, F-09)
      setelah parity hijau.

## Phase 8 — Cleanup
- [ ] Cabut jalur browser-session konsumen setelah rollback
      hosted→pin lama terbukti; dokumentasikan kontrak final
      di `openspec/specs/hosted-runtime-auth/`.
