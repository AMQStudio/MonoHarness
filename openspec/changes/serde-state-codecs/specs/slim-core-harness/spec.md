# slim-core-harness Delta Spec

## ADDED Requirements

### Requirement: Codec biner event dan snapshot berbasis serde yang deterministik
Persistensi `EventRecord` dan snapshot `CoreState` di `core` MUST menggunakan serialisasi biner berbasis `serde` (`postcard`) dengan pembingkaian header magic, versi format, dan pemeriksaan integritas, tanpa codec biner manual bidang-demi-bidang. Serialisasi state yang sama MUST menghasilkan deretan byte yang identik lintas eksekusi dan replay deterministik MUST tetap stabil byte-per-byte.

#### Scenario: Roundtrip dan stabilitas byte lintas replay
- **WHEN** `core` menserialisasi urutan `EventRecord` dan snapshot `CoreState` menggunakan codec `postcard`, lalu melakukan replay deterministik dari log tersebut
- **THEN** hasil decode identik dengan state asal dan serialisasi ulang state hasil replay menghasilkan deretan byte dan hash BLAKE3 yang persis sama

#### Scenario: Format lama atau korup ditolak secara fail-closed
- **WHEN** decoder menerima payload dengan magic, versi format, atau checksum yang tidak cocok
- **THEN** decoder mengembalikan galat format secara eksplisit tanpa panik dan tanpa mencoba membaca parsial
