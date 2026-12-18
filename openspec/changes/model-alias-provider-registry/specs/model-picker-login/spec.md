# model-picker-login Delta Spec

## ADDED Requirements

### Requirement: Picker model menampilkan alias display_name
Picker model web SHALL menampilkan `display_name` alias, menyembunyikan alias retired, menyimpan hanya alias, dan MUST NOT menerima atau menampilkan id upstream.

#### Scenario: Memilih alias
- **WHEN** pengguna memilih "DeepSeek V4.1 Flash" di picker
- **THEN** nilai tersimpan adalah `deepseek-v4.1-flash-1214` dan payload API klien tidak memuat id upstream
