# slim-core-harness Delta Spec

## ADDED Requirements

### Requirement: Pemicu konsolidasi tidur idle dan fallback malam 03:00 lokal
Konsolidasi tidur SHALL mempertahankan pemicu idle utama (diam minimal 5 menit dengan minimal 4 episode baru) serta kemampuan berhenti di batas episode saat pengguna tiba dan melanjutkan tanpa duplikasi. Jika soul tidak sempat tidur selama 24 jam dan masih terdapat episode yang belum dikonsolidasi, sistem MUST memicu fallback tidur pada pukul 03:00 waktu lokal soul. Bila tidak ada episode baru, konsolidasi SHALL NOT berjalan.

#### Scenario: Soul sibuk memicu fallback tidur pukul 03:00 waktu lokal
- **WHEN** sebuah soul terus aktif sehingga pemicu idle tidak terpenuhi selama 24 jam, terdapat episode yang belum dikonsolidasi, dan jam lokal soul mencapai 03:00
- **THEN** sistem memicu sesi konsolidasi tidur secara otomatis dan dapat berhenti di batas episode bila pengguna mengirim pesan

### Requirement: Konsolidasi tidur hemat biaya, transparan, satu sakelar, dan terisolasi per audiens
Konsolidasi tidur MUST memilih model aktif termurah, menegakkan batas biaya harian otomatis dengan menunda episode tersisa ke sesi berikutnya, mencatat satu entri log aktivitas per sesi (jumlah episode, token, biaya), dan hanya mengekspos satu sakelar hidup/mati tanpa setelan konfigurasi tambahan lainnya. Konsolidasi SHALL NOT menggabungkan episode atau gist lintas audiens.

#### Scenario: Batas biaya harian tercapai menunda sisa episode dan mencatat log aktivitas
- **WHEN** sesi konsolidasi tidur mencapai batas biaya harian setelah memproses sebagian episode
- **THEN** sesi berhenti di batas episode, episode tersisa ditunda ke sesi berikutnya tanpa duplikasi, dan satu entri log aktivitas tercatat dengan jumlah episode, token, dan biaya sesi tersebut

#### Scenario: Episode lintas audiens tidak pernah digabungkan saat tidur
- **WHEN** konsolidasi tidur memproses episode dari DM privat dan episode dari grup pada sesi yang sama
- **THEN** setiap episode dan gist hanya dikonsolidasikan di dalam audiens asalnya dan tidak pernah digabung lintas audiens
