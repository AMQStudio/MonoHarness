# context-chronological-recall-and-hygiene Delta Spec

## ADDED Requirements

### Requirement: Pengambilan dan injeksi memori otomatis tanpa tool model
Runtime MUST mengambil dan menyuntikkan memori secara otomatis hanya pada awal giliran head (pesan masuk), awal tugas thread (brief tugas), dan saat pesan baru masuk ke sebuah thread, dan SHALL NOT menjalankan pengambilan memori ulang pada setiap langkah tool dalam giliran yang sama. Daftar tool yang diberikan kepada model SHALL NOT memuat `memory.recall` maupun tool baca memori lainnya.

#### Scenario: Langkah tool dalam giliran tidak memicu recall ulang
- **WHEN** sebuah giliran menjalankan beberapa pemanggilan tool secara berurutan setelah pesan masuk awal
- **THEN** recall memori hanya dijalankan sekali pada awal giliran dan tidak dipanggil ulang saat memproses hasil tool

#### Scenario: Daftar tool model bebas dari tool baca memori
- **WHEN** `reason` merender definisi tool untuk panggilan model
- **THEN** tidak ada tool `memory.recall` atau tool baca memori lain yang diekspos kepada model

### Requirement: Kueri, filter audiens pra-ranking, ambang relevansi, deduplikasi, dan append cache-safe
Kueri recall otomatis MUST dibentuk dari pesan terbaru atau task brief ditambah judul tugas (bila ada), dan filter audiens `VisibleScope` MUST diterapkan sebelum pemeringkatan. Hanya item di atas ambang relevansi yang belum hadir di konteks kerja aktif yang SHALL disuntikkan, dengan jumlah maksimum diskalakan menurut jendela konteks model aktif, dan disisipkan sebagai pesan baru di akhir konteks kerja tanpa mengubah prefix prompt statis.

#### Scenario: Item lintas audiens dan duplikat tidak pernah disuntikkan
- **WHEN** pesan masuk di grup memicu recall otomatis sementara terdapat memori relevan dari DM privat dan sebuah memori grup yang sudah ada di tail konteks kerja
- **THEN** memori DM privat disaring sebelum pemeringkatan, memori grup yang sudah ada dilewati oleh deduplikasi, dan hanya memori grup baru di atas ambang relevansi yang ditambahkan sebagai pesan baru di akhir konteks kerja
