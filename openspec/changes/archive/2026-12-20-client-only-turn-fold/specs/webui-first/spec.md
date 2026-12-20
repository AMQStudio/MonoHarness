# webui-first Delta Spec

## ADDED Requirements

### Requirement: Server web hanya mengalirkan event turn tanpa melipat state
Server `web` SHALL hanya menerbitkan, menyimpan, dan mengalirkan event turn (termasuk delta streaming yang berbagi identitas event finalnya) serta melayani replay berdasarkan urutan `seq`, dan SHALL NOT menjalankan fungsi fold turn maupun menyimpan snapshot `TurnView` terlipat di server.

#### Scenario: Delta streaming berbagi identitas event final dan dilipat di klien
- **WHEN** server mengirim beberapa frame `part.delta` diikuti event final untuk sebuah teks atau reasoning pada satu turn
- **THEN** seluruh frame delta membawa identitas event/part yang sama dengan event finalnya dan server tidak memelihara proyeksi `TurnView` terlipat

#### Scenario: Reload riwayat dilipat oleh klien dari aliran event durable
- **WHEN** klien web memuat ulang halaman dan mengambil riwayat percakapan dari server
- **THEN** server mengembalikan aliran event durable turn tanpa hasil fold server-side, dan klien membangun tampilan pesan menggunakan satu fungsi fold di klien
