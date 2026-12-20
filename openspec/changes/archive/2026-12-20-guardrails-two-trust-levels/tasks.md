# Tasks: guardrails-two-trust-levels

## 1. Sederhanakan Taint menjadi dua tingkat (Trusted / Untrusted)

- [x] 1.1 Hapus `Taint::Provisional` dari `protocol::facts::Taint` dan perbarui pemakaiannya di `core` (`turn::inbound`, `turn::receipts`, `turn::wake`, `turn::context_emit`, `turn::sleep_and_beliefs`, `event`), `store::log`, `valve::self_guide`, `gateway::governance::approvals`, dan `reason::render` sesuai pemetaan fail-closed di `design.md`. Verifikasi: `cargo test -p monoharness-protocol && cargo test -p monoharness-core && cargo test -p monoharness-reason render_tests`.

## 2. Ganti Cedar dan symcc dengan tabel allow/ask/deny di valve

- [x] 2.1 Implementasikan evaluator tabel polos `allow` / `ask` / `deny` per tool + tingkat risiko beserta invarian keras Absolute Line 1 di `valve::policy` yang mencakup seluruh 9 aturan sebelumnya, lalu hapus `cedar-policy`, `cedar-policy-symcc`, `default.cedar`, dan `default.cedarschema` dari crate `valve`. Verifikasi: `cargo test -p monoharness-valve`.
- [x] 2.2 Verifikasi bahwa karantina tiga pintu (persetujuan aksi berisiko, blokir lintas audiens tanpa deklasifikasi, owner-only untuk ubah identitas) dan perilaku RBAC (`valve::rbac`) tetap lulus penuh pada seluruh pengujian integrasi `valve` dan `gateway`. Verifikasi: `cargo test -p monoharness-valve && cargo test -p monoharness-gateway`.

## 3. Dokumentasi, eval gate, dan anggaran baris

- [x] 3.1 Catat penghapusan `Taint::Provisional`, penghapusan Cedar/symcc, dan reset data lama di `CHANGELOG.md` bagian `Breaking changes`. Verifikasi: tinjau entri `CHANGELOG.md` dan `openspec validate guardrails-two-trust-levels --strict`.
- [x] 3.2 Jalankan seluruh eval gate (`eval-gates-and-line-budget`: privacy, recall, speak/silent, cost, line budget) bersama `bash scripts/ci-local.sh --full`. Verifikasi: semua gate lulus dengan 0 kebocoran lintas audiens.
- [x] 3.3 Konfirmasi anggaran baris produksi (`line budget`) turun di crate `valve`, `core`, `gateway`, dan `reason`. Verifikasi: laporan gate `line budget` menunjukkan penurunan bersih baris produksi.
