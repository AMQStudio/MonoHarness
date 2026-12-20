# Change: Penjadwalan konsolidasi tidur otomatis dengan fallback malam, batas biaya, dan satu sakelar

## Why

Saat ini `core::consolidation::evaluate_sleep_trigger` hanya memicu konsolidasi tidur berdasarkan idle (`sleep_idle_ms` = 5 menit dan `sleep_min_episodes` = 4), mengabaikan parameter `_last_sleep_ms`. Akibatnya:
- Soul yang terus aktif sepanjang hari tidak pernah menjalankan konsolidasi meski episode terus menumpuk.
- Belum ada batas biaya harian khusus tidur atau pemilihan otomatis model aktif termurah, sehingga konsolidasi bisa membebani biaya model utama.
- Belum ada entri log aktivitas yang merangkum jumlah episode, token, dan biaya per sesi tidur bagi pengguna, serta konfigurasi tidur perlu diringkas menjadi satu sakelar hidup/mati tanpa banyak setelan teknis.

## What Changes

- **Pertahankan pemicu idle dan run yang bisa dilanjutkan**: pemicu idle utama (5 menit diam, minimal 4 episode baru) dan penghentian/pelanjutan per batas episode saat pengguna datang (`PendingSleepRun`) tetap dipertahankan tanpa duplikasi.
- **Tambahkan fallback malam**: jika soul belum tidur selama minimal 24 jam dan masih ada episode yang belum dikonsolidasi, jadwalkan dan picu konsolidasi pada pukul 03:00 waktu lokal soul (mengikuti zona waktu IANA soul).
- **Model termurah & batas biaya harian**: alur `ModelPurpose::Consolidate` otomatis memilih model aktif termurah dari registri provider, dan menegakkan batas biaya harian otomatis; episode tersisa ditunda ke sesi tidur berikutnya saat batas tercapai.
- **Transparansi log aktivitas**: setiap sesi tidur mencatat satu entri log aktivitas berisi jumlah episode yang diproses, total token, dan biaya (`cost_usd`).
- **Satu sakelar hidup/mati**: pengguna hanya memiliki satu sakelar untuk mengaktifkan atau mematikan konsolidasi tidur; tidak ada setelan tambahan lain yang diekspos.
- **Isolasi audiens ketat**: konsolidasi tidur tidak pernah menggabungkan episode atau gist lintas audiens.

## Impact

- **Crate & modul terdampak**: `core` (`consolidation`, `consolidation::episodes`, `turn::sleep_and_beliefs`, `event::types`, `config`), `gateway` (`runtime`, `provider`, `config`, `config_schema`), `web` (`routes`, WebUI activity log & settings).
- **Spec terdampak**: `slim-core-harness`.
- **Breaking changes (kebijakan pra-rilis, tanpa migrasi — data lama di-reset)**:
  - Skema event `EventDetail::SleepRun` bertambah field biaya dan ringkasan episode untuk log aktivitas, dan field konfigurasi tidur yang terperinci disederhanakan menjadi satu sakelar `sleep_enabled`. Data snapshot/konfigurasi lama di-reset tanpa migrasi.
  - Seluruh breaking change dicatat di `CHANGELOG.md` pada bagian `Breaking changes`.
