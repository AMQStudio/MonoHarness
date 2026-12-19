# model-purposes-and-usage Delta Spec

## ADDED Requirements

### Requirement: Setiap panggilan model tercatat tanpa pemutusan paksa
Gateway SHALL mencatat event `model_call` untuk setiap panggilan model, termasuk yang gagal atau dibatalkan, dengan latensi, waktu token pertama, dan token input/output/reasoning, dan SHALL NOT membatalkan panggilan karena reasoning atau stream yang lama; pembatalan hanya oleh pengguna.

#### Scenario: Owner membatalkan panggilan yang sedang reasoning
- **WHEN** owner membatalkan giliran saat model masih streaming reasoning
- **THEN** event `model_call` tercatat dengan `outcome = cancelled` dan jumlah token reasoning sejauh itu
