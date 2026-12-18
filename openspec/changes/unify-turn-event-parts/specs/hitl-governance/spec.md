# hitl-governance Delta Spec

## ADDED Requirements

### Requirement: Approval dan pertanyaan web adalah part durable
Setiap approval dan pertanyaan yang memarkir turn web SHALL direpresentasikan sebagai part durable di turn asalnya (`approval.decision`: `pending | approved | denied | expired`; `question.state`: `pending | answered | dismissed | expired | cancelled`), dan setiap resolusi SHALL diterapkan tepat sekali sebagai upsert part yang sama. Validasi `approval/resolve` yang ada MUST tetap berlaku tanpa perubahan Waist-2.

#### Scenario: Approval diselesaikan dari chat lain
- **WHEN** approval pending diselesaikan lewat banner global dari chat lain
- **THEN** part approval di turn asal berubah menjadi `approved` tepat sekali dan turn melanjutkan di stream yang sama

### Requirement: Tidak ada kartu HITL yatim
Saat turn dibatalkan, sesi dihapus, atau turn berakhir terminal, setiap part approval atau pertanyaan yang masih pending MUST di-settle menjadi `expired` atau `cancelled`.

#### Scenario: Turn dibatalkan saat pertanyaan pending
- **WHEN** owner membatalkan turn yang sedang menunggu jawaban pertanyaan
- **THEN** part pertanyaan menjadi `cancelled`, kartu tidak lagi menerima jawaban, dan tampilan identik live maupun setelah reload
