# valve Delta Spec

## ADDED Requirements

### Requirement: Dua tingkat kepercayaan taint dengan karantina tiga pintu yang identik
`Taint` di `protocol` dan `valve` MUST hanya memiliki dua tingkat kepercayaan (`Trusted` dan `Untrusted`, tanpa `Provisional`) dengan penggabungan monoton `min(trust)`. Karantina tiga pintu di `valve` SHALL mempertahankan perilaku yang sama: aksi berisiko pada konteks `Untrusted` memerlukan persetujuan (`Ask`), pengiriman lintas audiens ditolak tanpa deklasifikasi owner, dan aksi pengubah identitas hanya diizinkan oleh owner.

#### Scenario: Input tidak tepercaya memicu persetujuan pada aksi berisiko dan menolak ubah identitas
- **WHEN** sebuah giliran memuat input `Taint::Untrusted` lalu mencoba memanggil tool berisiko tinggi dan sebuah kemampuan `identity_changing`
- **THEN** `valve` menahan tool berisiko tinggi dengan keputusan `Ask` (kartu persetujuan) dan menolak kemampuan `identity_changing` bila bukan dari owner terverifikasi

### Requirement: Tabel keputusan polos allow/ask/deny per tool dan tingkat risiko tanpa Cedar/SMT
`valve::policy` MUST mengevaluasi izin pintu dan pemanggilan tool menggunakan tabel polos `allow` / `ask` / `deny` per tool dan tingkat risiko (`R0..R3`) dengan invarian keras Absolute Line 1 di kode Rust, tanpa `cedar-policy` maupun solver SMT `cedar-policy-symcc`. Evaluasi RBAC di `valve::rbac` SHALL tetap berperilaku sama.

#### Scenario: Non-owner tidak pernah dapat memanggil aksi pengubah identitas melalui tabel
- **WHEN** aktor non-owner dengan peran teratestasi mencoba memanggil `SelfModify` atau kemampuan dengan flag `identity_changing = true`
- **THEN** evaluator tabel `valve::policy` langsung mengembalikan `Deny` oleh invarian Absolute Line 1 tanpa bergantung pada solver eksternal, sementara panggilan non-identity-changing tetap mengikuti RBAC dan tabel `allow` / `ask` / `deny`
