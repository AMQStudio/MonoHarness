# workspace-pruning Specification

## Purpose

Batas isi workspace Cargo MonoHarness: Lab sebagai workspace terpisah, jumlah embedder dan indeks vektor minimal, dan tanpa kode yang tidak dipanggil.

## Requirements

### Requirement: Crate lab berada di workspace Cargo mandiri di luar workspace produk
`crates/lab` SHALL dikeluarkan dari `workspace.members` di `Cargo.toml` akar dan SHALL memiliki workspace Cargo sendiri yang bergantung pada crate produk melalui dependensi path. Build dan CI standar pada workspace akar SHALL tidak mengompilasi `monoharness-lab`, sementara fixture evaluasi tetap berada di `monoharness-conformance` dan direktori `lab/scenarios/sealed/` SHALL tidak pernah dibaca atau dipindahkan.

#### Scenario: Build workspace akar tidak membangun monoharness-lab
- **WHEN** `cargo metadata --no-deps` atau `cargo test --workspace` dijalankan dari direktori akar repositori
- **THEN** `monoharness-lab` tidak termasuk dalam daftar anggota workspace akar dan seluruh gerbang evaluasi di `monoharness-conformance` tetap lulus

#### Scenario: Workspace lab tetap dapat dikompilasi secara terpisah
- **WHEN** `cargo check --manifest-path crates/lab/Cargo.toml` dijalankan secara terpisah
- **THEN** `monoharness-lab` terkompilasi dengan baik menggunakan dependensi path ke crate produk

### Requirement: Permukaan embedder dibatasi pada tiga backend aktif
`monoharness-reason` dan `monoharness-gateway` SHALL hanya menyediakan tiga jenis embedder: `EmbeddingGemma 2` (sidecar lokal / remote), endpoint OpenAI-compatible, dan `HashEmbedder` untuk pengujian. Implementasi `NoneEmbedder`, `ScriptedEmbedder`, dan `EmbeddingGemma300mEmbedder` beserta nilai konfigurasi `embed.backend = "none"` SHALL dihapus.

#### Scenario: Konfigurasi embed.backend bernilai none ditolak secara eksplisit
- **WHEN** konfigurasi `monoharness.toml` menyetel `embed.backend = "none"`
- **THEN** parser konfigurasi di `monoharness-gateway` mengembalikan kesalahan validasi yang menyebutkan backend yang didukung

#### Scenario: Ketiga embedder yang dipertahankan tetap berfungsi penuh
- **WHEN** sistem menginisialisasi `EmbeddingGemma2Embedder`, `OpenAiEmbedder`, atau `HashEmbedder`
- **THEN** masing-masing menghasilkan `TaggedEmbedding` sesuai spesifikasi tanpa memerlukan backend yang dihapus

### Requirement: Indeks vektor memakai satu backend flat tanpa dependensi HNSW atau USearch
`monoharness-store` SHALL menggunakan satu backend indeks vektor flat (`BruteForceFlatIndex`) dan SHALL tidak lagi menyertakan `HnswRsVectorIndex`, `UsearchVectorIndex`, fitur Cargo `usearch`, maupun dependensi `hnsw_rs` dan `usearch`.

#### Scenario: Store membuka dan mencari vektor hanya dengan backend flat
- **WHEN** `SegmentedStore` dibuka dan menjalankan `insert_vector` serta `candidates_by_vector`
- **THEN** seluruh operasi vektor berjalan pada `BruteForceFlatIndex` dengan hasil recall yang lolos gerbang evaluasi dan tanpa dependensi `hnsw_rs` atau `usearch` di `Cargo.lock` workspace akar

### Requirement: Kode tanpa pemanggil dibersihkan dan perubahan kontrak dicatat di CHANGELOG
Simbol dan dependensi tanpa pemanggil yang teridentifikasi lewat CodeGraph dan `cargo-machete` SHALL dihapus, anggaran baris kode produksi SHALL diperbarui turun, dan seluruh kunci konfigurasi serta fitur Cargo yang dihapus SHALL dicatat pada bagian Breaking Changes di `CHANGELOG.md`.

#### Scenario: Breaking changes tercatat dan anggaran baris menurun
- **WHEN** seluruh langkah pemangkasan selesai diterapkan
- **THEN** `CHANGELOG.md` mencantumkan kunci konfigurasi dan fitur Cargo yang dihapus di bawah Breaking Changes, `cargo machete --with-metadata` bersih, dan pemeriksaan anggaran baris lulus dengan angka yang lebih rendah dari baseline awal
