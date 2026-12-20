## REMOVED Requirements

### Requirement: Pemeriksaan anggaran baris kode produksi memblokir kenaikan per crate
**Reason**: Keputusan pemilik (2026-12-21): gerbang jumlah baris mentah jarang dipakai pada proyek besar, memicu kegagalan palsu karena pemformatan otomatis seperti `rustfmt`, dan mendorong pemadatan kode yang menurunkan keterbacaan.
**Migration**: Diganti dengan requirement `Laporan jumlah baris kode produksi bersifat non-blocking` yang menampilkan jumlah baris per crate dan `web/src` beserta delta terhadap merge-base tanpa memblokir CI.

## ADDED Requirements

### Requirement: Laporan jumlah baris kode produksi bersifat non-blocking
Skrip `scripts/check-line-budget.py` SHALL menghitung baris kode produksi Rust per crate (tanpa `tests/` dan `#[cfg(test)]`) serta `web/src` (tanpa berkas tes), menampilkan delta terhadap `git merge-base HEAD origin/main` (fallback ke `main`, lalu tanpa delta) tanpa checkout, dan SHALL keluar `0` kecuali terjadi kesalahan runtime nyata. Laporan ini tetap terpasang di `scripts/ci-local.sh` dan GitHub Actions tanpa berkas baseline `ci/line-budget.json`.

#### Scenario: Penambahan baris produksi di satu crate tetap keluar 0 dan menampilkan delta
- **WHEN** perubahan menambah baris kode produksi di salah satu crate dibanding merge-base `origin/main` (atau `main`)
- **THEN** skrip laporan baris tetap keluar dengan kode `0` dan menampilkan jumlah baris terbaru beserta delta positifnya

#### Scenario: Penambahan baris di berkas tes tidak mengubah hitungan baris produksi
- **WHEN** perubahan hanya menambah baris pada direktori `tests/`, blok `#[cfg(test)]`, atau berkas `*.test.ts` di `web/src`
- **THEN** jumlah baris produksi dan delta yang dilaporkan tidak berubah

## MODIFIED Requirements

### Requirement: Pembaruan baseline bersifat eksplisit dan terdokumentasi
Berkas baseline evaluasi (privasi, recall, speak/silent, biaya di `crates/conformance/fixtures/eval/baselines.json`) SHALL direkam dari `main`, tetap bersifat memblokir di CI, dan tidak pernah ditimpa secara otomatis saat CI berjalan. Pembaruan baseline evaluasi SHALL hanya dilakukan melalui flag atau perintah pembaruan eksplisit dengan panduan tertulis di repositori. Laporan baris produksi tidak lagi memiliki berkas baseline maupun flag `--update-baseline`.

#### Scenario: Eksekusi CI standar tidak mengubah berkas baseline
- **WHEN** gerbang evaluasi dan laporan baris produksi berjalan di `scripts/ci-local.sh --full` atau GitHub Actions
- **THEN** tidak ada berkas baseline evaluasi yang dimodifikasi di working tree
