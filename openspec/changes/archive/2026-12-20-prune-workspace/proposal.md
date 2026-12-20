# Change: Pangkas workspace produk, embedder, indeks vektor, dan kode tanpa pemanggil

## Why

Workspace produk saat ini masih membangun `monoharness-lab` (~39k LOC eksperimen dan benchmark) di setiap kompilasi dan CI standar, memelihara enam implementasi embedder termasuk backend uji/ablasi (`none`, `scripted`, `EmbeddingGemma-300M`), serta menanggung tiga backend indeks vektor (`usearch`, `hnsw_rs`, `BruteForceFlat`) beserta dependensi C++/HNSW yang berat padahal pencarian flat sudah memadai untuk skala runtime saat ini.

Perubahan ini memangkas permukaan kode dan dependensi sebelum penyederhanaan inti Tahap 1 dilanjutkan, menurunkan waktu kompilasi dan jumlah baris kode produksi sambil menjaga seluruh gerbang evaluasi tetap hijau.

## What Changes

- **Pemisahan `crates/lab`**: memindahkan `crates/lab` keluar dari `members` workspace Cargo akar ke workspace Cargo mandiri (`crates/lab/Cargo.toml`) dengan dependensi path ke crate utama. CI standar tidak lagi membangun `monoharness-lab`; subset dataset untuk gerbang evaluasi sudah tinggal di fixture `monoharness-conformance`. Direktori `lab/scenarios/sealed/` tidak dibaca ataupun dipindahkan.
- **Embedder 6 -> 3**: mempertahankan `EmbeddingGemma2Embedder` (sidecar lokal), `OpenAiEmbedder` (endpoint OpenAI-compatible), dan `HashEmbedder` (untuk pengujian); menghapus `NoneEmbedder`, `ScriptedEmbedder`, dan `EmbeddingGemma300mEmbedder` beserta varian konfigurasi `EmbedBackendKind::None` dan seluruh pemanggilnya.
- **Indeks vektor 3 -> 1**: mempertahankan `BruteForceFlatIndex` di `monoharness-store`; menghapus `HnswRsVectorIndex`, `UsearchVectorIndex`, `UsearchQuantization`, cabang `VectorBackendKind` multi-backend, fitur Cargo `usearch`, serta dependensi `usearch` dan `hnsw_rs` dari workspace akar dan `monoharness-store`.
- **Pembersihan kode tanpa pemanggil**: menghapus simbol dan dependensi tanpa pemanggil yang teridentifikasi lewat CodeGraph dan `cargo-machete`.
- **Catatan `CHANGELOG.md`**: mencatat seluruh perubahan pemutus kontrak (kunci konfigurasi embedder/vektor yang dihapus dan fitur Cargo yang dihapus) di bagian Breaking Changes.

## Impact

- **Crate & berkas terdampak**: `Cargo.toml` akar, `crates/lab` (workspace mandiri), `crates/reason` (modul `embed` dan `info_gap_clf`), `crates/gateway` (modul `config` dan `prequeue`), `crates/store` (modul `vectors`, `schema`, `lib`, dan `Cargo.toml`), `crates/cli`, serta `CHANGELOG.md`.
- **Perubahan kontrak (Breaking Changes)**:
  - Nilai konfigurasi `embed.backend = "none"` dihapus.
  - Pilihan backend indeks vektor HNSW/USearch (`VectorBackendConfig`, `UsearchQuantization`) dan fitur Cargo `monoharness-store/usearch` dihapus.
- **Prasyarat**: `eval-gates-and-line-budget` sudah aktif dan lulus agar setiap pemangkasan terukur.
