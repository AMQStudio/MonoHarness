# Tasks: prune-workspace

Konvensi verifikasi:
- Rust: `source "$HOME/.cargo/env" && cargo test -p <crate> <filter>`
- CI lokal penuh sebelum merge: `bash scripts/ci-local.sh --full`

## 1. Pisahkan `crates/lab` ke Workspace Mandiri

- [ ] 1.1 Hapus `crates/lab` dari `workspace.members` di `Cargo.toml` akar, tambahkan ke `workspace.exclude`, dan buat `[workspace]` mandiri di `crates/lab/Cargo.toml` dengan dependensi path ke crate produk (jangan membaca atau memindahkan `lab/scenarios/sealed/`). Verifikasi: `cargo metadata --no-deps --format-version 1` tidak memuat `monoharness-lab` dan `cargo check --manifest-path crates/lab/Cargo.toml` sukses.
- [ ] 1.2 Pastikan `scripts/ci-local.sh` dan `.github/workflows/ci.yml` berjalan bersih tanpa membangun `monoharness-lab` di job standar, sementara gerbang evaluasi tetap jalan lewat `monoharness-conformance`. Verifikasi: `bash scripts/ci-local.sh --full`.

## 2. Pangkas Embedder (6 -> 3)

- [ ] 2.1 Hapus `NoneEmbedder` (`crates/reason`, modul `embed::none`), `ScriptedEmbedder` (`crates/reason`, modul `embed::scripted`), dan `EmbeddingGemma300mEmbedder` (`crates/reason`, modul `embed::embeddinggemma2`). Pertahankan `EmbeddingGemma2Embedder`, `OpenAiEmbedder`, dan `HashEmbedder`. Verifikasi: `cargo test -p monoharness-reason`.
- [ ] 2.2 Perbarui seluruh pemanggil di `monoharness-gateway` (`config::EmbedBackendKind`, `prequeue::build_embedder_from_config`, `prequeue::build_embedder_from_config_async`, `runtime`) dan `monoharness-cli` (`common`) untuk mengganti `NoneEmbedder` dengan `Option<Arc<dyn Embedder>>` / `HashEmbedder` di pengujian, serta pindahkan stub lokal tes di `monoharness-gateway` dan `monoharness-lab` bila masih dibutuhkan. Verifikasi: `cargo test -p monoharness-gateway prequeue` dan `cargo test -p monoharness-cli`.

## 3. Pangkas Indeks Vektor (3 -> 1)

- [ ] 3.1 Hapus `HnswRsVectorIndex`, `UsearchVectorIndex`, `UsearchQuantization`, dan percabangan multi-backend di `monoharness-store` (`vectors`, `schema`, `lib`), pertahankan hanya `BruteForceFlatIndex`. Verifikasi: `cargo test -p monoharness-store`.
- [ ] 3.2 Hapus fitur `usearch` dari `crates/store/Cargo.toml` serta dependensi `usearch` dan `hnsw_rs` dari `crates/store/Cargo.toml` dan `Cargo.toml` akar; sesuaikan benchmark/tes di `crates/lab` agar tidak mereferensikan backend yang dihapus. Verifikasi: `cargo test -p monoharness-store` dan `cargo check --manifest-path crates/lab/Cargo.toml`.

## 4. Pembersihan Kode Tanpa Pemanggil, Anggaran Baris, dan CHANGELOG

- [ ] 4.1 Audit dan hapus kandidat kode tanpa pemanggil yang teridentifikasi lewat CodeGraph (termasuk verifikasi akhir atas `InfoGapClassifier` di `monoharness-reason`) serta dependensi tidak terpakai dari `cargo machete --with-metadata`. Verifikasi: `cargo machete --with-metadata` dan `cargo clippy --workspace -- -D warnings`.
- [ ] 4.2 Catat seluruh perubahan pemutus kontrak (`embed.backend = "none"`, opsi konfigurasi indeks vektor HNSW/USearch, fitur Cargo `monoharness-store/usearch`) di bagian Breaking Changes pada `CHANGELOG.md`, perbarui baseline anggaran baris turun dengan mode eksplisit, dan jalankan gerbang evaluasi penuh. Verifikasi: `bash scripts/ci-local.sh --full` dan `cargo run -p monoharness-conformance -- eval`.
