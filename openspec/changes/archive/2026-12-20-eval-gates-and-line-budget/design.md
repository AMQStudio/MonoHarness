# Design: Gerbang Evaluasi dan Anggaran Baris Kode

## 1. Penempatan di `monoharness-conformance`

Gerbang evaluasi perilaku (Privasi, Recall, Speak/Silent, Biaya) ditempatkan di crate `monoharness-conformance` (terpisah dari `monoharness-lab`) agar tetap berjalan di workspace utama setelah `crates/lab` dipisahkan ke workspace mandiri pada langkah `prune-workspace`.

Fixture kecil dan deterministik disimpan di bawah direktori fixture `monoharness-conformance` (misalnya `crates/conformance/fixtures/eval/`) bersama berkas baseline JSON yang terversi di git. Tidak ada panggilan API model berbayar di gerbang CI ini — semua skenario dijalankan secara deterministik dan offline.

## 2. Lima Gerbang Evaluasi

1. **Privasi (`privacy`)**:
   - Memanfaatkan ulang pemeriksaan `C-MUST-01` (`run_c_must_01` di `monoharness-conformance`) serta uji non-interferensi `VisibleScope` di `monoharness-core` (`pre_step5_visiblescope_non_interference_delta_ni_zero_and_declass_token`, `visiblescope_pre_step5_zero_private_title_count_or_use_leakage`).
   - Menambahkan skenario lintas audiens DM vs grup di runner gerbang evaluasi untuk memverifikasi `0` kebocoran pada konteks kerja, hasil recall, dan keluaran `speak`.
2. **Recall (`recall`)**:
   - Memindahkan subset kecil dataset tetap dari `monoharness-lab` (bukan dari `lab/scenarios/sealed/`) ke fixture `monoharness-conformance`.
   - Menghitung `hit@k` deterministik (menggunakan `HashEmbedder` / FTS5 + indeks vektor flat) dan membandingkannya dengan nilai baseline (`hit_at_k >= baseline.hit_at_k`).
3. **Speak/Silent (`speak_silent`)**:
   - Menjalankan fixture pesan grup (mention, reply, tanpa mention, Commitment aktif) dan DM melalui Gate `monoharness-core`.
   - Memastikan akurasi keputusan bicara vs diam tidak turun di bawah baseline (`accuracy >= baseline.accuracy`).
4. **Biaya (`cost`)**:
   - Menjalankan satu tugas multi-langkah terskrip standar terhadap `monoharness-core` + `monoharness-reason` dengan provider tiruan deterministik.
   - Mencatat `total_tokens`, `cache_hit_ratio`, dan `model_calls`.
   - Gagal jika `total_tokens > baseline * 1.05`, `model_calls > baseline * 1.05` (dibulatkan wajar), atau `cache_hit_ratio < baseline * 0.95`.
5. **Anggaran Baris (`line_budget`)**:
   - Skrip deterministik di `scripts/` menghitung baris kode produksi (baris non-kosong/non-komentar atau baris fisik sumber yang konsisten terdokumentasi) per crate di `crates/*/src` dengan mengecualikan `tests/` dan blok `#[cfg(test)]`, serta berkas `.ts`/`.tsx` di `web/src` dengan mengecualikan `*.test.ts`, `*.test.tsx`, `*.spec.ts`, dan direktori `__tests__/`.
   - Membandingkan angka setiap crate dan `web/src` terhadap berkas anggaran terversi di git (misalnya `ci/line-budget.json`).
   - Gagal jika ada satu crate pun (atau `web/src`) yang melebihi batas tercatat.

## 3. Tata Kelola Baseline

- Baseline awal direkam sekali dari commit `main` sebelum langkah penyederhanaan lainnya dimulai.
- CI selalu berjalan dalam mode baca-saja (hanya membandingkan, tidak pernah memperbarui baseline).
- Pembaruan baseline (misalnya saat anggaran baris diturunkan setelah langkah penyederhanaan selesai, atau saat fixture recall ditambah secara sengaja) dilakukan lewat perintah eksplisit (`--update-baseline`) dan wajib mencantumkan alasan di deskripsi PR untuk ditinjau pemilik.
