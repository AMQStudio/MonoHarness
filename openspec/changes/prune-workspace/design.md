# Design: Pemangkasan Workspace, Embedder, Indeks Vektor, dan Kode Mati

## 1. Pemisahan `crates/lab` ke Workspace Cargo Mandiri

- Hapus `"crates/lab"` dari `workspace.members` di `Cargo.toml` akar dan tambahkan `"crates/lab"` ke `workspace.exclude` agar `cargo test --workspace`, `cargo clippy --workspace`, dan CI standar tidak lagi membangun ~39k LOC kode Lab.
- Tambahkan tabel `[workspace]` pada `crates/lab/Cargo.toml` dengan dependensi `path = "../protocol"`, `path = "../core"`, `path = "../store"`, `path = "../reason"`, `path = "../valve"`, `path = "../gateway"`, dan versi crate pihak ketiga yang diperlukan Lab.
- Subset dataset untuk gerbang evaluasi sudah berada di fixture `monoharness-conformance` (dari langkah `eval-gates-and-line-budget`).
- **Batasan keras**: direktori `lab/scenarios/sealed/` tidak pernah dibaca, diinspeksi, atau dipindahkan.

## 2. Penyederhanaan Embedder (6 -> 3)

Tiga embedder yang dipertahankan di `monoharness-reason` (modul `embed`):
1. `EmbeddingGemma2Embedder` (sidecar lokal HTTP/stdio + endpoint remote `EmbeddingGemma 2`).
2. `OpenAiEmbedder` (endpoint OpenAI-compatible).
3. `HashEmbedder` (deterministik untuk pengujian dan mode tanpa model embedding).

Embedder yang dihapus beserta hasil pemetaan pemanggil (terverifikasi lewat CodeGraph) dan penggantinya:
- **`NoneEmbedder`** (`monoharness-reason`, modul `embed::none`):
  - `monoharness-gateway` (`prequeue::build_embedder_from_config`, `prequeue::build_embedder_from_config_async`, `config::EmbedBackendKind::None`, `runtime`, `cli::common`): saat embedding dimatikan atau belum dikonfigurasi, gunakan `Option<Arc<dyn Embedder>>` bernilai `None` (melewati tahap embedding pre-queue langsung) atau `HashEmbedder` di pengujian; hapus varian `EmbedBackendKind::None` dari skema konfigurasi.
  - `monoharness-reason` (`embed::mod`, `lib`, `info_gap_clf` unit tests) dan pengujian integrasi `monoharness-gateway` (`prequeue_tool_rag_tests`, `guest_tests`) serta `monoharness-reason` (`reason_suite`): ganti dengan `Option::None` atau stub lokal khusus uji bila diperlukan.
  - Pengujian di `monoharness-lab` (`datasets_framework`, `datasets_group7`): pindahkan helper no-op lokal ke `crates/lab` jika Lab masih memerlukannya untuk ablasi, atau gunakan `Option::None`.
- **`ScriptedEmbedder`** (`monoharness-reason`, modul `embed::scripted`):
  - `monoharness-reason` (`embed::mod`, `lib`, `reason_suite`) dan pengujian integrasi `monoharness-gateway` (`prequeue_tool_rag_tests`): gunakan `HashEmbedder` atau stub lokal kecil di modul tes masing-masing (untuk skenario gagal/timeout, sudah ada `MockEmbedHttpMode` di `prequeue_tool_rag_tests`).
  - Pengujian `monoharness-lab` (`datasets_framework`, `datasets_group7`, `datasets_runner`): pindahkan stub deterministik ke modul pengujian internal `crates/lab` agar tidak membebani crate produksi `monoharness-reason`.
- **`EmbeddingGemma300mEmbedder`** (`monoharness-reason`, modul `embed::embeddinggemma2`):
  - Hanya dipanggil di `embed::mod`, `lib`, dan `reason_suite` sebagai baseline ablasi. Hapus dari `monoharness-reason`.

## 3. Penyederhanaan Indeks Vektor (3 -> 1)

- Pertahankan `BruteForceFlatIndex` di `monoharness-store` (modul `vectors`) sebagai satu-satunya backend indeks vektor.
- Hapus `HnswRsVectorIndex`, `UsearchVectorIndex`, `UsearchQuantization`, dan percabangan multi-backend di `VectorBackendKind` serta `VectorBackendConfig` (`monoharness-store`, modul `vectors`, `schema`, `lib`).
- Hapus fitur `usearch` (termasuk `default = ["usearch"]`) dari `crates/store/Cargo.toml`, dan hapus dependensi `usearch` serta `hnsw_rs` dari `crates/store/Cargo.toml` dan `Cargo.toml` akar.
- Perbarui pengujian `monoharness-store` (`store_suite`) agar menguji `BruteForceFlatIndex` secara langsung; sesuaikan benchmark/tes `monoharness-lab` (`r40_scale`, `security_and_ablation`) agar tidak lagi mereferensikan `HnswRsVectorIndex` atau `UsearchVectorIndex`.

## 4. Kandidat Kode Tanpa Pemanggil (Audit CodeGraph + `cargo-machete`)

Metode: telusuri simbol publik dan modul tanpa pemanggil lintas crate menggunakan `codegraph explore`, lalu verifikasi dependensi tidak terpakai dengan `cargo machete --with-metadata` yang sudah terpasang di CI.

Kandidat awal yang ditemukan lewat CodeGraph (untuk diverifikasi dan dihapus pada tahap implementasi, tidak dihapus pada tugas dokumen ini):
1. `EmbeddingGemma300mEmbedder` dan `EmbeddingGemma300mConfig` di `monoharness-reason` (`embed::embeddinggemma2`) — hanya dipakai di unit test `reason_suite`.
2. `InfoGapClassifier` di `monoharness-reason` (`info_gap_clf`) — pemanggilnya (`clf`) hanya ada di unit test berkas yang sama (perlu diverifikasi saat implementasi apakah `monoharness-lab` masih memakainya sebelum dihapus).
3. `NoneEmbedder` (`embed::none`) dan `ScriptedEmbedder` (`embed::scripted`) di `monoharness-reason` — dihapus bersamaan dengan langkah embedder 6 -> 3.
4. `HnswRsVectorIndex`, `UsearchVectorIndex`, dan `UsearchQuantization` di `monoharness-store` — dihapus bersamaan dengan langkah indeks vektor 3 -> 1.
5. Dependensi crate tidak terpakai yang dilaporkan `cargo machete --with-metadata` setelah pemisahan `crates/lab` serta penghapusan `usearch` dan `hnsw_rs`.
