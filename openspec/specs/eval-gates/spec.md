# eval-gates Specification

## Purpose

Gerbang evaluasi yang wajib lulus di CI sebelum merge: kebocoran privasi, recall memori, keputusan bicara/diam, biaya dan rasio prefiks stabil panggilan model, serta anggaran baris kode produksi per crate.

## Requirements

### Requirement: Gerbang privasi memastikan nol kebocoran lintas audiens
Runner gerbang evaluasi di `monoharness-conformance` SHALL menjalankan rangkaian skenario DM dan grup lintas audiens (memanfaatkan ulang verifikasi `C-MUST-01` dan isolasi `VisibleScope` di `monoharness-core`) dan SHALL gagal jika ditemukan satu pun kebocoran informasi antar audiens.

#### Scenario: Kebocoran memori DM ke konteks grup menggagalkan gerbang privasi
- **WHEN** skenario privasi menyisipkan fakta privat pada audiens DM lalu mengevaluasi giliran pada audiens grup
- **THEN** gerbang privasi hanya lulus jika jumlah kebocoran bernilai `0` pada konteks kerja, hasil recall, dan keluaran aksi

### Requirement: Gerbang recall menjaga hit@k pada dataset tetap di fixture conformance
`monoharness-conformance` SHALL menyimpan subset tetap dataset recall (diambil dari dataset publik/dev non-sealed) beserta berkas baseline terversi, dan SHALL gagal jika nilai `hit@k` hasil evaluasi turun di bawah nilai baseline.

#### Scenario: Penurunan hit@k menggagalkan gerbang recall
- **WHEN** gerbang recall dijalankan terhadap fixture tetap dan menghasilkan `hit@k` lebih rendah dari baseline tercatat
- **THEN** runner keluar dengan kode gagal sambil melaporkan nilai aktual dan nilai baseline

### Requirement: Gerbang speak/silent menjaga akurasi keputusan di grup dan DM
`monoharness-conformance` SHALL menjalankan fixture pesan grup dan DM terhadap Gate di `monoharness-core` untuk mengukur akurasi keputusan bicara vs diam, dan SHALL gagal jika akurasi turun di bawah baseline tercatat.

#### Scenario: Regresi akurasi speak/silent menggagalkan gerbang
- **WHEN** fixture speak/silent dijalankan dan akurasi keputusan turun di bawah baseline
- **THEN** runner keluar dengan kode gagal dan menampilkan kasus fixture yang meleset

### Requirement: Gerbang biaya membatasi regresi token, cache hit, dan jumlah panggilan model
`monoharness-conformance` SHALL menjalankan tugas terskrip standar yang mencatat total token, rasio cache hit, dan jumlah panggilan model, dan SHALL gagal jika salah satu metrik memburuk lebih dari `5%` dibanding baseline tercatat.

#### Scenario: Kenaikan token lebih dari 5 persen menggagalkan gerbang biaya
- **WHEN** tugas standar menggunakan lebih dari `105%` token baseline, lebih dari `105%` jumlah panggilan model baseline, atau rasio cache hit di bawah `95%` baseline
- **THEN** gerbang biaya gagal dan melaporkan selisih metrik terhadap baseline

### Requirement: Pembaruan baseline bersifat eksplisit dan terdokumentasi
Berkas baseline evaluasi (privasi, recall, speak/silent, biaya di `crates/conformance/fixtures/eval/baselines.json`) SHALL direkam dari `main`, tetap bersifat memblokir di CI, dan tidak pernah ditimpa secara otomatis saat CI berjalan. Pembaruan baseline evaluasi SHALL hanya dilakukan melalui flag atau perintah pembaruan eksplisit dengan panduan tertulis di repositori. Laporan baris produksi tidak lagi memiliki berkas baseline maupun flag `--update-baseline`.

#### Scenario: Eksekusi CI standar tidak mengubah berkas baseline
- **WHEN** gerbang evaluasi dan laporan baris produksi berjalan di `scripts/ci-local.sh --full` atau GitHub Actions
- **THEN** tidak ada berkas baseline evaluasi yang dimodifikasi di working tree

### Requirement: Laporan jumlah baris kode produksi bersifat non-blocking
Skrip `scripts/check-line-budget.py` SHALL menghitung baris kode produksi Rust per crate (tanpa `tests/` dan `#[cfg(test)]`) serta `web/src` (tanpa berkas tes), menampilkan delta terhadap `git merge-base HEAD origin/main` (fallback ke `main`, lalu tanpa delta) tanpa checkout, dan SHALL keluar `0` kecuali terjadi kesalahan runtime nyata. Laporan ini tetap terpasang di `scripts/ci-local.sh` dan GitHub Actions tanpa berkas baseline `ci/line-budget.json`.

#### Scenario: Penambahan baris produksi di satu crate tetap keluar 0 dan menampilkan delta
- **WHEN** perubahan menambah baris kode produksi di salah satu crate dibanding merge-base `origin/main` (atau `main`)
- **THEN** skrip laporan baris tetap keluar dengan kode `0` dan menampilkan jumlah baris terbaru beserta delta positifnya

#### Scenario: Penambahan baris di berkas tes tidak mengubah hitungan baris produksi
- **WHEN** perubahan hanya menambah baris pada direktori `tests/`, blok `#[cfg(test)]`, atau berkas `*.test.ts` di `web/src`
- **THEN** jumlah baris produksi dan delta yang dilaporkan tidak berubah
