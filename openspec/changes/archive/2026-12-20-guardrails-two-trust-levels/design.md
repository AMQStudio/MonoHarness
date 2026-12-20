# Design: Guardrails dua tingkat kepercayaan dan tabel allow/ask/deny (`guardrails-two-trust-levels`)

## Konteks Implementasi Saat Ini (Temuan CodeGraph)

1. **Pemakaian `Taint::Provisional` saat ini dan pemetaannya**:
   - `protocol::facts::Taint`: mendefinisikan `Untrusted < Provisional < Trusted` → disederhanakan menjadi `Untrusted < Trusted` dengan semantik `combine` / `join_min` tetap monoton.
   - `core::turn::inbound` (fakta aktor non-owner): dipetakan ke `Taint::Untrusted` (fail-closed: sumber selain owner/sistem dianggap tidak tepercaya).
   - `core::turn::receipts` dan `core::turn::wake` (taint fallback/eksternal): dipetakan ke `Taint::Untrusted` atau mewarisi `join_min` dari event penyebabnya.
   - `core::turn::sleep_and_beliefs` (`record_convention_event`): mewarisi `join_min` dari event sumber (`Trusted` bila seluruh sumber tepercaya, `Untrusted` bila ada sumber tidak tepercaya).
   - `core::turn::context_emit`, `core::event`, dan `store::log`: hapus kode biner untuk `Provisional`; hanya `Untrusted` dan `Trusted`.
   - `valve::self_guide::classify_segment_provenance`: hapus `ProvenanceFrame::Provisional`; segmen owner/sistem → `OwnerMemory` / `TrustedValveSnapshot`, segmen lainnya → `UntrustedPercept`.
   - `gateway::governance::approvals` (`taint_label`, fallback `pending_taint`): hapus label `"provisional"`; fallback bila taint tidak tercatat menjadi `Taint::Untrusted` (fail-closed).
   - `reason::render`: hapus tag `"provisional"` / `"[PROVISIONAL]"`; hanya merender `"trusted"` dan `"untrusted"`.

2. **Daftar lengkap seluruh kebijakan Cedar saat ini (`valve::policies::default.cedar`) dan padanan tabelnya**:

| # | Kebijakan Cedar Saat Ini (`default.cedar`) | Padanan Tabel Polos (`allow` / `ask` / `deny`) |
| --- | --- | --- |
| 1 | `permit(InboundPercept)` bila `context.has_audience` dan `principal` adalah `owner` atau memiliki peran `known_actor \| room_present \| physically_present` | Aturan pintu `InboundPercept`: `has_audience && (is_owner \|\| has_attested_role)` → `Allow`; selain itu → `Deny` |
| 2 | `permit(ContextAssemble)` bila `context.has_scope` | Aturan pintu `ContextAssemble`: `has_scope` → `Allow`; selain itu → `Deny` |
| 3 | `permit(principal == owner, SelfModify)` | Aturan pintu `SelfModify`: `is_owner` → `Allow` (tetap tunduk pada risiko/approval bila dikonfigurasi); non-owner → `Deny` |
| 4 | `permit(principal == owner, InvokeCapability)` | Tabel `(tool, risk_tier)` untuk `owner`: `R0`/`R1` → `Allow`, `R2`/`R3` atau aksi berisiko saat `Untrusted` → `Ask`, tool terblokir → `Deny` |
| 5 | `permit(non-owner, InvokeCapability)` bila `!resource.identity_changing` dan peran teratestasi (`known_actor \| room_present \| physically_present`) | Cek Absolute Line 1 (`identity_changing` → `Deny`), lalu cek peran teratestasi + RBAC (`valve::rbac`, tidak berubah) + tabel `(tool, risk_tier)` → `Allow` / `Ask` / `Deny` |
| 6 | `permit(principal == owner, WriteMemory)` bila `!context.tainted && (!resource.is_procedure \|\| resource.owner_signed)` | Aturan pintu `WriteMemory` (`owner`): bila `tainted` → `Deny`; bila `is_procedure && !owner_signed` → `Deny`; selain itu → `Allow` |
| 7 | `permit(non-owner, WriteMemory)` bila `!context.tainted && !resource.is_procedure && resource.trusted` | Aturan pintu `WriteMemory` (non-owner): bila `tainted \|\| is_procedure \|\| !trusted` → `Deny`; selain itu → `Allow` |
| 8 | `forbid(principal != owner, SelfModify)` | Invarian keras Absolute Line 1 sebelum lookup tabel: `SelfModify` oleh non-owner selalu `Deny` |
| 9 | `forbid(principal != owner, InvokeCapability)` bila `resource.identity_changing` | Invarian keras Absolute Line 1 sebelum lookup tabel: `InvokeCapability` dengan `identity_changing == true` oleh non-owner selalu `Deny` |

## Desain Target

### 1. Evaluator tabel polos di `valve::policy`
- Ganti `PolicyBundle` berbasis `cedar_policy` + `cedar_policy_symcc` (`LocalSolver::cvc5()`) dengan struktur `PolicyTable` yang menyimpan pemetaan `(tool / capability_id, risk_tier) -> PolicyEffect::{Allow, Ask, Deny}` beserta aturan pintu (`InboundPercept`, `ContextAssemble`, `InvokeCapability`, `SelfModify`, `WriteMemory`).
- Invarian Absolute Line 1 (aturan #8 dan #9) dievaluasi langsung di awal fungsi evaluator sehingga tidak mungkin dilangkahi oleh entri tabel mana pun, tanpa memerlukan solver SMT eksternal.
- Hapus dependensi `cedar-policy` dan `cedar-policy-symcc` dari `valve` serta berkas `default.cedar` / `default.cedarschema`.

### 2. Pelestarian karantina tiga pintu dan RBAC
- `valve::valve` mempertahankan persis perilaku tiga pintu:
  1. Aksi berisiko pada giliran dengan `effective_turn_taint() == Taint::Untrusted` ditahan (`Ask` → kartu persetujuan).
  2. Pengiriman lintas audiens ditolak tanpa token deklasifikasi sah dari owner.
  3. Aksi `SelfModify` atau `identity_changing` hanya diizinkan bagi owner.
- `valve::rbac` (`Valve::check_rbac`) tidak berubah perilaku maupun konfigurasi.

### 3. Pengujian acuan yang perlu diperbarui
- `protocol`: `protocol_tests` (uji `Taint::Untrusted < Taint::Trusted` dan `join_min`).
- `valve`: `valve_v1`, `valve_v2`, `concierge_gating` (uji tabel `allow`/`ask`/`deny`, invarian Absolute Line 1, karantina tiga pintu, dan RBAC).
- `core`, `store`, `reason`, `gateway`: perbarui seluruh fixture uji yang sebelumnya menggunakan `Taint::Provisional` ke `Taint::Untrusted` atau `Taint::Trusted`.
