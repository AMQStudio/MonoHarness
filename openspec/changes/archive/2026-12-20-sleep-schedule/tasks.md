# Tasks: sleep-schedule

## 1. Fallback malam dan batas biaya di core

- [x] 1.1 Perbarui `core::consolidation::evaluate_sleep_trigger` agar memakai `last_sleep_ms` dan waktu lokal soul (IANA timezone) untuk fallback malam pukul 03:00 bila >= 24 jam tanpa tidur dan ada episode baru, sambil mempertahankan pemicu idle dan `PendingSleepRun` resumable. Verifikasi: `cargo test -p monoharness-core beliefs_sleep_c6`.
- [x] 1.2 Tegakkan batas biaya harian tidur di `core::turn::sleep_and_beliefs` dengan penundaan sisa episode di batas episode, serta tambahkan field `episodes_processed` dan `cost_usd` pada `EventDetail::SleepRun` sambil menjaga isolasi audiens per `canonical_audience_hash`. Verifikasi: `cargo test -p monoharness-core beliefs_sleep_c6`.

## 2. Pemilihan model termurah, satu sakelar, dan log aktivitas

- [x] 2.1 Pastikan `gateway::provider` memilih model aktif termurah untuk `ModelPurpose::Consolidate` dan sederhanakan konfigurasi tidur di `gateway::config` / `config_schema` serta WebUI menjadi satu sakelar `sleep_enabled` tanpa setelan tidur tambahan. Verifikasi: `cargo test -p monoharness-gateway`.
- [x] 2.2 Tampilkan entri log aktivitas per sesi tidur (episode, token, biaya) di `web` dan verifikasi lewat pengujian unit. Verifikasi: `cargo test -p monoharness-web`.

## 3. Dokumentasi, eval gate, dan anggaran baris

- [x] 3.1 Catat perubahan skema `EventDetail::SleepRun` dan penyederhanaan konfigurasi tidur ke satu sakelar di `CHANGELOG.md` bagian `Breaking changes`. Verifikasi: tinjau entri `CHANGELOG.md` dan `openspec validate sleep-schedule --strict`.
- [x] 3.2 Jalankan seluruh eval gate (`eval-gates-and-line-budget`: privacy, recall, speak/silent, cost, line budget) bersama `bash scripts/ci-local.sh --full`. Verifikasi: semua gate lulus tanpa kebocoran lintas audiens.
- [x] 3.3 Konfirmasi anggaran baris produksi (`line budget`) turun atau tetap di bawah batas setelah pemangkasan setelan tidur berlebih. Verifikasi: laporan gate `line budget` lulus.
