# Change: Guardrails dua tingkat kepercayaan (`Trusted` / `Untrusted`) dan tabel allow/ask/deny tanpa Cedar/SMT

## Why

Saat ini `valve` menjalankan mesin kebijakan Cedar (`cedar-policy`) lengkap dengan kompilator simbolik SMT `cedar-policy-symcc` (`LocalSolver::cvc5()`) hanya untuk mengevaluasi 9 aturan statis di `default.cedar` (7 `permit` dan 2 `forbid` untuk Absolute Line 1). Ketergantungan pada Cedar dan solver SMT `cvc5` membawa beban dependensi, latensi inisialisasi, dan kerumitan kode yang tidak sebanding dengan logika aturan yang sebenarnya sederhana.

Selain itu, `Taint` di `protocol` memiliki tiga tingkat (`Untrusted`, `Provisional`, `Trusted`), padahal karantina tiga pintu di `valve` pada praktiknya hanya membedakan input tepercaya (`Trusted`) dari input tidak tepercaya (`Untrusted`), sementara `Provisional` tersebar sebagai kondisi antara yang ambigu di `core`, `valve`, `gateway`, dan `reason`.

## What Changes

- **Taint menjadi dua tingkat**: menghapus `Taint::Provisional` dari `protocol::facts::Taint` sehingga hanya tersisa `Trusted` dan `Untrusted` (dengan `Untrusted < Trusted` dan `join_min` monoton), serta memetakan seluruh pemakaian `Provisional` yang ada secara eksplisit dan fail-closed.
- **Karantina tiga pintu tetap sama persis**:
  1. Aksi berisiko pada konteks tercemar (`Untrusted`) memerlukan persetujuan (`Ask` → kartu persetujuan).
  2. Kebocoran lintas audiens ditolak tanpa token deklasifikasi dari owner.
  3. Aksi pengubah identitas (`SelfModify` dan kemampuan `identity_changing`) hanya diizinkan bagi owner (Absolute Line 1).
- **Tabel polos allow/ask/deny menggantikan Cedar + SMT**: menghapus dependensi `cedar-policy`, `cedar-policy-symcc`, `default.cedar`, dan `default.cedarschema` dari `valve`; menggantinya dengan evaluator tabel polos `allow` / `ask` / `deny` per tool + tingkat risiko (`R0..R3`) dengan invarian Absolute Line 1 yang dievaluasi deterministik di kode Rust sebelum lookup tabel.
- **Perilaku RBAC tidak berubah**: modul `valve::rbac` dan evaluasi izin per peran/place tetap berfungsi identik.

## Impact

- **Crate & modul terdampak**: `protocol` (`facts::Taint`), `valve` (`policy`, `valve`, `self_guide`, `Cargo.toml`, hapus `policies/default.cedar*`), `core` (`turn::inbound`, `turn::receipts`, `turn::wake`, `turn::context_emit`, `turn::sleep_and_beliefs`, `event`), `store` (`log`), `gateway` (`governance::approvals`), `reason` (`render`).
- **Spec terdampak**: `valve`.
- **Breaking changes (kebijakan pra-rilis, tanpa migrasi — data lama di-reset)**:
  - Varian `Taint::Provisional` dihapus dari `protocol::facts::Taint` (wire JSON & event log biner tidak lagi menerima `"provisional"`).
  - API `PolicyBundle` berbasis Cedar/symcc (`SymccProofReport`, `PolicyError::SolverUnavailable`, `default.cedar`) dihapus dan diganti dengan tabel keputusan `allow` / `ask` / `deny`. Data event/snapshot lama yang memuat `Provisional` di-reset tanpa migrasi.
  - Seluruh breaking change dicatat di `CHANGELOG.md` pada bagian `Breaking changes`.
