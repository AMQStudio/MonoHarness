# model-purposes-and-usage Delta Spec

## ADDED Requirements

### Requirement: Usage dan purpose memakai alias
Penetapan model per purpose dan catatan usage SHALL menyimpan alias model beserta rute aktual (`provider`, `model upstream`) dan MUST NOT menyimpan id upstream sebagai identitas model.

#### Scenario: Usage setelah failover
- **WHEN** turn dilayani rute fallback
- **THEN** catatan usage berisi alias asli dan rute fallback yang benar-benar dipakai
