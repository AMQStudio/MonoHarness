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

### Requirement: Pemeriksaan anggaran baris kode produksi memblokir kenaikan per crate
Skrip pemeriksaan anggaran baris SHALL menghitung baris kode produksi Rust per crate (mengecualikan `tests/` dan modul `#[cfg(test)]`) serta baris kode produksi TypeScript di `web/src` (mengecualikan berkas tes), membandingkannya dengan berkas anggaran terversi di repositori, dan SHALL gagal jika angka pada crate mana pun atau `web/src` meningkat. Pemeriksaan ini SHALL terpasang pada `scripts/ci-local.sh --full` dan workflow CI GitHub Actions.

#### Scenario: Penambahan baris produksi di satu crate menggagalkan CI
- **WHEN** perubahan menambah baris kode produksi di salah satu crate melebihi batas pada berkas anggaran
- **THEN** skrip anggaran baris keluar dengan status bukan nol dan menampilkan crate beserta selisih barisnya

#### Scenario: Penambahan baris di berkas tes tidak memicu kegagalan anggaran baris
- **WHEN** perubahan hanya menambah baris pada direktori `tests/`, blok `#[cfg(test)]`, atau berkas `*.test.ts` di `web/src`
- **THEN** jumlah baris produksi tidak berubah dan pemeriksaan anggaran baris lulus

### Requirement: Pembaruan baseline bersifat eksplisit dan terdokumentasi
Berkas baseline evaluasi dan anggaran baris SHALL direkam dari `main` dan tidak pernah ditimpa secara otomatis saat CI berjalan. Pembaruan baseline SHALL hanya dilakukan melalui flag atau perintah pembaruan eksplisit dengan panduan tertulis di repositori.

#### Scenario: Eksekusi CI standar tidak mengubah berkas baseline
- **WHEN** gerbang evaluasi dan pemeriksaan anggaran baris berjalan di `scripts/ci-local.sh --full` atau GitHub Actions
- **THEN** tidak ada berkas baseline yang dimodifikasi di working tree
