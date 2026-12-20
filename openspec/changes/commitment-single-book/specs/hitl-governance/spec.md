# hitl-governance Delta Spec

## ADDED Requirements

### Requirement: Satu rekaman persetujuan terpadu untuk pending approval
Setiap aksi yang ditahan menunggu persetujuan owner MUST direpresentasikan oleh satu rekaman `ExpectKind::PendingApproval` di `ExpectationBook` milik `core`. `valve::approvals` SHALL memverifikasi otentikasi grant kriptografi dan batas kuota tanpa menyimpan peta pending approval duplikat, dan kartu persetujuan di WebUI SHALL mempertahankan pola tampilan serta alur penyelesaian yang sama.

#### Scenario: Aksi ditahan dan diselesaikan melalui satu rekaman
- **WHEN** sebuah aksi memerlukan persetujuan dan owner menyetujuinya lewat kartu persetujuan di WebUI
- **THEN** `ExpectationBook` menandai satu rekaman `PendingApproval` tersebut sebagai selesai, daftar `/api/approvals` langsung mencerminkan perubahan tanpa sinkronisasi dua peta, dan grant tetap diverifikasi oleh `valve::approvals`
