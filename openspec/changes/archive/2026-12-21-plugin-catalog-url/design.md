# Design: plugin-catalog-url

## Context

Setelah `extension-api`, plugin sudah membawa UI, kontribusi, dan metadatanya sendiri. Yang tersisa di kernel adalah daftar plugin resmi yang ditanam di binary. Daftar itu hanya dipakai untuk (1) menampilkan plugin yang bisa dipasang, (2) tahu repo rilisnya, dan (3) mengisi metadata sebelum plugin dipasang.

## Decisions

1. **Katalog = data di luar binary.** Kernel hanya tahu cara membaca dokumen katalog dari URL (`plugin_catalog_url`) dan memasang dari `owner/repo`. Siapa pun boleh membuat katalog; MonoSaaS meng-host katalog kurasi.
2. **Metadata dari plugin sendiri setelah dipasang.** Sebelum dipasang, yang tampil hanya isi katalog (nama, ringkasan, ikon, repo). Setelah dipasang, sumber kebenaran adalah manifest plugin dan `status --json`. Tidak ada validasi "katalog cocok dengan preset" lagi karena preset tidak ada.
3. **Keamanan tidak bergantung pada katalog.** Integritas binary dari `SHA256SUMS` rilis (sudah ada di `install_from_github_release`), izin dari Guardrails dan persetujuan pemilik. Katalog hanya membantu menemukan plugin.
4. **Ambil katalog saat diminta, dengan cache singkat.** `marketplace.catalog` mengambil URL (timeout pendek, ukuran maksimal, hanya `https://` kecuali loopback), menyimpan hasil terakhir di data dir, dan menampilkan cache bila jaringan gagal. Bila URL kosong atau gagal tanpa cache, daftar katalog kosong dengan pesan yang jelas.
5. **Tidak ada pendaftaran otomatis.** Memasang adalah satu langkah eksplisit (CLI, WebUI, atau concierge dengan persetujuan); `enable` hanya untuk plugin yang sudah terpasang.

## Alternatives

- **Tetap ditanam di binary, hanya dirapikan**: ditolak; tetap butuh rilis MonoHarness untuk tiap plugin dan tetap membuat plugin resmi istimewa.
- **Server marketplace sendiri**: ditolak pemilik; GitHub Releases + satu file JSON sudah cukup.

6. **Tanpa URL bawaan (keputusan pemilik 2026-12-21).** `plugin_catalog_url` kosong secara bawaan, termasuk saat first run. Pengguna mandiri dan komunitas mengisi URL sendiri dan boleh meng-host katalog sendiri; MonoSaaS mengisinya untuk tenant dengan katalog kurasinya. MonoHarness tidak menyebut URL katalog mana pun di kode maupun config bawaan.

## Risks

- Pengguna yang sudah memakai preset bawaan: tidak ada migrasi (kebijakan pra-rilis); entri `[plugins.<id>]` yang sudah ada tetap jalan karena memakai path binary eksplisit.
- Tes yang memakai preset `whatsapp`/`telegram` diganti dengan plugin tes generik (`examples/cleanroom-body`).
