# official-plugin-marketplace Delta Spec

## ADDED Requirements

### Requirement: Katalog plugin dibaca dari URL yang dapat diatur
Sistem SHALL membaca katalog plugin hanya dari dokumen JSON di `plugin_catalog_url` bila setelan itu diisi, dan SHALL NOT menanam daftar plugin apa pun di dalam binary. Hasil terakhir yang valid SHALL disimpan di data dir dan dipakai bila pengambilan gagal.

#### Scenario: Katalog ditampilkan dari URL
- **WHEN** `plugin_catalog_url` menunjuk dokumen katalog yang valid dan pemilik membuka daftar katalog lewat CLI, WebUI, atau `marketplace.catalog`
- **THEN** semua entri dokumen itu ditampilkan dengan nama, ringkasan sesuai bahasa, ikon, dan repo, tanpa entri lain dari dalam binary

#### Scenario: Jaringan gagal memakai cache terakhir
- **WHEN** pengambilan katalog gagal setelah sebelumnya pernah berhasil
- **THEN** katalog dari cache terakhir ditampilkan bersama keterangan bahwa data mungkin usang

#### Scenario: Tanpa URL katalog
- **WHEN** `plugin_catalog_url` kosong
- **THEN** daftar katalog kosong dengan pesan cara mengisi URL, dan pemasangan dari `owner/repo` atau path lokal tetap tersedia

### Requirement: Dokumen katalog divalidasi dan diambil dengan aman
Dokumen katalog (`schema_version: 2`) MUST divalidasi ketat: entri unik dengan `id`, `repo` berbentuk `owner/repo`, `display_name` dan `summary` per bahasa, `kind`, dan `icon_svg` opsional. Dokumen MUST diambil hanya lewat `https://` kecuali alamat loopback, dengan timeout dan batas ukuran.

#### Scenario: Dokumen katalog tidak valid
- **WHEN** dokumen di `plugin_catalog_url` memiliki id ganda atau `repo` yang bukan `owner/repo`
- **THEN** dokumen ditolak, cache terakhir yang valid tetap dipakai, dan pesan galatnya menyebut entri yang salah

#### Scenario: URL bukan https
- **WHEN** `plugin_catalog_url` memakai `http://` ke alamat non-loopback
- **THEN** pengambilan ditolak tanpa permintaan jaringan

### Requirement: Pemasangan plugin generik dan eksplisit
Sistem SHALL memasang plugin hanya lewat langkah eksplisit dari `owner/repo` (aset GitHub Release untuk target platform yang diverifikasi dengan `SHA256SUMS` rilis) atau dari path binary lokal, dan SHALL NOT mendaftarkan plugin secara otomatis dari daftar bawaan. Setelah dipasang, metadata plugin (nama, ikon, kontribusi, rahasia yang dibutuhkan, pairing, `config_schema`) MUST berasal dari manifest dan `status --json` plugin itu sendiri.

#### Scenario: Enable plugin yang belum terpasang
- **WHEN** concierge diminta `plugin.manage` `enable` untuk id yang belum terpasang
- **THEN** permintaan ditolak dengan kode `NOT_INSTALLED` beserta petunjuk memasang (dan repo dari katalog bila id ada di katalog), tanpa membuat entri `[plugins.<id>]`

#### Scenario: Checksum rilis tidak cocok
- **WHEN** aset rilis yang diunduh tidak cocok dengan `SHA256SUMS`
- **THEN** pemasangan gagal tanpa menulis binary apa pun

## REMOVED Requirements

### Requirement: Versioned Official Catalog In Repository
**Reason**: Daftar plugin resmi di dalam binary membuat plugin resmi istimewa dan butuh rilis MonoHarness untuk tiap perubahan plugin.
**Migration**: Katalog dipindah ke dokumen JSON yang di-host (MonoSaaS untuk katalog kurasi) dan dibaca lewat `plugin_catalog_url`.

### Requirement: Beginner-Friendly Multilingual Public Copy
**Reason**: Salinan per bahasa kini bagian dari dokumen katalog eksternal, bukan aturan validasi di kernel.
**Migration**: `display_name` dan `summary` per bahasa ditulis di `catalog.json`; kernel hanya memilih bahasa dengan fallback ke `en`.

### Requirement: Waist-2 Compatibility Is Declared And Checked
**Reason**: Kompatibilitas diperiksa saat handshake Waist-2 terhadap plugin yang terpasang, bukan dari metadata katalog.
**Migration**: Plugin yang tidak kompatibel gagal handshake dan berstatus `failed` dengan alasan yang jelas.

### Requirement: Artifact Verification Metadata Is Honest And Fail-Closed
**Reason**: Integritas binary berasal dari `SHA256SUMS` rilis saat pemasangan, bukan dari klaim di katalog.
**Migration**: Lihat requirement "Pemasangan plugin generik dan eksplisit".

### Requirement: Shared Gateway Query Surface
**Reason**: Permukaan query tetap ada tetapi kini membaca katalog dari URL; requirement lama mengikat isi katalog bawaan.
**Migration**: `marketplace.catalog` dan `marketplace.info` mengikuti requirement "Katalog plugin dibaca dari URL yang dapat diatur".
