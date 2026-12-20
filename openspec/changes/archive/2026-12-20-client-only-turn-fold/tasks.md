# Tasks: client-only-turn-fold

## 1. Hapus mesin fold dan proyeksi trace dari server web

- [x] 1.1 Hapus `TurnView`, `apply`, `fold`, dan `compact` dari `web::turn_fold`, sisakan hanya tipe wire envelope/event yang dikirim lewat SSE dan replay. Verifikasi: `cargo test -p monoharness-web`.
- [x] 1.2 Sederhanakan `web::turn_registry` dan `web::routes` agar hanya menyimpan metadata turn aktif dan melayani streaming serta replay event durable (hapus penyimpanan `web_turn_traces.json` dan proyeksi terlipat server-side), pastikan delta berbagi identitas event final. Verifikasi: `cargo test -p monoharness-web`.

## 2. Arahkan pemuatan riwayat dan resume klien ke fold tunggal TypeScript

- [x] 2.1 Perbarui `web/src/api/client`, `web/src/api/types`, dan `web/src/store` agar riwayat `/messages` dan resume aliran event dilipat langsung oleh `foldTurn` / `applyEnvelope` di `web/src/lib/turnParts`. Verifikasi: `cd web && npx tsc --noEmit && TZ=UTC npx vitest run src/lib/turnParts.test.ts src/kit/ordered-turn.test.tsx`.

## 3. Dokumentasi, eval gate, dan anggaran baris

- [x] 3.1 Catat perubahan bentuk `/messages` dan penghapusan berkas trace terlipat (`web_turn_traces.json`) di `CHANGELOG.md` bagian `Breaking changes`. Verifikasi: tinjau entri `CHANGELOG.md` dan `openspec validate client-only-turn-fold --strict`.
- [x] 3.2 Jalankan seluruh eval gate (`eval-gates-and-line-budget`: privacy, recall, speak/silent, cost, line budget) bersama `bash scripts/ci-local.sh --full`. Verifikasi: semua gate lulus tanpa regresi.
- [x] 3.3 Konfirmasi anggaran baris produksi (`line budget`) turun dibanding baseline sebelum perubahan. Verifikasi: laporan gate `line budget` menunjukkan penurunan bersih baris produksi pada crate `web`.
