# Design: Penjadwalan konsolidasi tidur otomatis (`sleep-schedule`)

## Konteks Implementasi Saat Ini (Temuan CodeGraph)

1. **Evaluasi pemicu dan pelanjutan (`core::consolidation`, `core::turn::sleep_and_beliefs`)**:
   - `evaluate_sleep_trigger` menerima `(unconsolidated_count, last_activity_ms, _last_sleep_ms, now_ms, config)` namun saat ini hanya memeriksa `unconsolidated_count >= sleep_min_episodes` dan `idle_elapsed_ms >= sleep_idle_ms`.
   - `PendingSleepRun` dan `maybe_run_sleep_consolidation` sudah menangani pemrosesan per episode dan pelanjutan tanpa duplikasi (`remaining_unconsolidated_episodes`).
   - `EpisodeBook` di `core::consolidation::episodes` sudah mempartisi episode berdasarkan `canonical_audience_hash`.
   - `EventDetail::SleepRun` di `core::event::types` mencatat `covered_event_ids`, `produced_ids`, `tokens_used`, dan `completed`, tetapi belum membawa `cost_usd` maupun jumlah episode terproses untuk log aktivitas.
   - Pengujian terkait: `core` `beliefs_sleep_c6`, `prior_loaded`.

2. **Pemilihan model dan zona waktu (`gateway::provider`, `gateway::runtime`, `gateway::concierge`)**:
   - `gateway::runtime` memiliki `jiff_cron_mapper` dan `soul_default_timezone` untuk resolusi zona waktu IANA per soul.
   - `gateway::provider` merutekan permintaan berdasarkan `ModelPurpose` dan melacak penggunaan biaya harian (`DailyBudgetTracker` / `SoulBudgets`).

## Desain Target

### 1. Pemicu ganda: idle utama + fallback malam 03:00
- `evaluate_sleep_trigger` menggunakan parameter `last_sleep_ms` dan waktu lokal soul (berdasarkan zona waktu IANA soul):
  - **Jalur idle (utama)**: `unconsolidated_count >= 4` dan `idle_elapsed_ms >= 300_000` (5 menit).
  - **Jalur fallback malam**: jika `unconsolidated_count > 0`, waktu sejak `last_sleep_ms` (atau boot awal bila belum pernah tidur) >= 24 jam, dan jam lokal soul memasuki jendela 03:00.
  - Tidak ada episode baru (`unconsolidated_count == 0`) → tidak pernah berjalan.
- Jika pengguna mengirim pesan saat konsolidasi berjalan, `maybe_run_sleep_consolidation` berhenti rapi di batas episode saat ini dan menyimpan progres di `PendingSleepRun` untuk dilanjutkan nanti tanpa duplikasi.

### 2. Model aktif termurah dan batas biaya harian
- Saat mengeksekusi efek `ModelPurpose::Consolidate`, `gateway::provider` memilih model aktif dengan biaya token terendah dari katalog model aktif.
- Sebelum setiap episode diproses, runtime memeriksa batas biaya harian otomatis khusus tidur. Jika biaya harian tidur tercapai, sesi berhenti di batas episode dan sisa episode dibiarkan di `PendingSleepRun` / antrean episode untuk sesi berikutnya.

### 3. Log aktivitas, satu sakelar, dan isolasi audiens
- `EventDetail::SleepRun` menambahkan `episodes_processed` dan `cost_usd`; `web` menampilkannya sebagai satu entri di log aktivitas pengguna.
- Konfigurasi yang diekspos ke pengguna dan WebUI hanya satu boolean `sleep_enabled` (default `true`); ambang idle, jumlah episode minimum, jam fallback 03:00, dan batas biaya harian dikelola otomatis oleh runtime tanpa kenop tambahan.
- Setiap batch konsolidasi dikelompokkan per `Audience` (`canonical_audience_hash`); `emit_consolidate_effects_for_episodes` tidak pernah menggabungkan episode atau gist dari dua audiens berbeda.
