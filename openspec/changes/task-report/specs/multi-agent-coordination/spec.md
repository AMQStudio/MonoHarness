# multi-agent-coordination Delta Spec

## ADDED Requirements

### Requirement: Setiap tugas delegasi dan pekerjaan latar ditutup dengan TaskReport terstruktur
Setiap tugas delegasi antar-soul dan pekerjaan latar MUST diakhiri dengan satu `TaskReport` terstruktur yang memuat `status`, `result`, `artifacts`, `decisions`, `remaining_work_or_risks`, `lessons`, dan `event_refs`. `TaskReport` normal SHALL ditulis di dalam konteks kerja tugas yang sama tanpa panggilan model ringkasan terpisah, dan peminta tugas MUST hanya menerima `TaskReport` tersebut tanpa transkrip penuh.

#### Scenario: Delegasi antar-soul selesai dan hanya mengirim TaskReport ke peminta
- **WHEN** sebuah soul penerima menyelesaikan tugas delegasi yang melibatkan beberapa pemanggilan tool dan menghasilkan artefak
- **THEN** soul penerima menulis `TaskReport` terstruktur di konteks yang sama, dan soul pengirim hanya menerima `TaskReport` beserta `event_refs` tanpa transkrip penuh langkah internal

### Requirement: Fallback TaskReport deterministik dari log tanpa panggilan model
Ketika tugas delegasi atau pekerjaan latar tidak dapat selesai secara normal karena konteks penuh, anggaran habis, timeout, atau crash, runtime MUST menyusun fallback `TaskReport` secara deterministik dari log event tanpa memanggil model, dengan `status = "incomplete"`, daftar pemanggilan tool terakhir, artefak yang sudah tercatat, dan `event_refs`.

#### Scenario: Tugas berhenti karena anggaran habis menghasilkan fallback TaskReport
- **WHEN** sebuah pekerjaan latar atau delegasi terhenti di tengah jalan karena batas anggaran atau crash sebelum model menulis laporan
- **THEN** runtime membangun fallback `TaskReport` dari log event tanpa memanggil model dengan `status = "incomplete"`, artefak yang sudah tercatat, pemanggilan tool terakhir, dan `event_refs` yang valid
