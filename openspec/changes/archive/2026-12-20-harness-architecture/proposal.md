# Change: Arsitektur target harness yang ramping dan terukur

## Why

Harness saat ini sudah memiliki algoritma inti yang matang (segmentasi episode, gist, fade, credence, SkillBook, isolasi audiens, karantina tiga pintu, replay deterministik), tetapi menumpuk jalur duplikat di luar `monoharness-core`: jadwal dan catatan persetujuan tersebar di beberapa store, pelipatan giliran dilakukan dua kali di server dan klien, backend embedder dan indeks vektor berlebih, serta codec biner manual yang mahal dirawat.

Perubahan ini menyederhanakan arsitektur secara terukur: mempertahankan algoritma yang sudah terbukti, memangkas jalur duplikat, dan menjaga kualitas setiap langkah lewat gerbang evaluasi otomatis serta anggaran baris kode per crate. **Ini bukan penulisan ulang (not a rewrite)** — seluruh penyederhanaan dilakukan bertahap di atas kode Rust yang ada melalui perubahan kecil yang selalu lulus CI penuh dan E2E paritas produksi.

## What Changes

Menetapkan sepuluh komponen inti arsitektur target beserta kontrak lintas-komponennya:

- **Event Log**: log append-only (`stream`, `seq`, `kind`, `time`, `audience`, `data`) sebagai sumber kebenaran tunggal untuk konteks, UI, biaya, audit, dan pemulihan.
- **Runner**: satu giliran aktif per stream; event yang masuk di tengah giliran dibaca pada langkah berikutnya; bangun yang menumpuk digabung.
- **Gate**: aturan kode murni sebelum panggilan model (tanpa panggilan model); setiap penolakan tetap dicatat lengkap dengan alasannya.
- **Commitment**: satu buku tunggu tunggal di `monoharness-core` untuk jadwal, pemicu event, janji, kartu persetujuan, pertanyaan ke pengguna, thread yang menunggu, dan siklus tidur.
- **AgentLoop**: satu mesin loop (`Context -> Reasoning -> Guardrails -> Tools -> State -> Loop Control`) untuk koordinator (head) dan thread (hands) dengan profil berbeda.
- **Guardrails**: tabel `allow` / `ask` / `deny` per tool dan tingkat risiko, ditambah karantina tiga pintu dengan dua tingkat kepercayaan (`Untrusted`, `Trusted`).
- **Plugin**: paket fleksibel dalam proses terpisah terawasi (Waist-2) dengan manifest UI, hook berbatas waktu, sumber event, tool, konfigurasi, dan deklarasi izin.
- **MCP**: klien standar MCP terpisah dari plugin; server MCP tidak dibungkus sebagai plugin.
- **Soul**: isolasi namespace log, memori, playbook, dan plugin per soul; head dan hands berbagi Identity dan Memory.
- **Audience**: setiap event membawa audiens; konteks kerja, memori, pembelajaran, dan `speak` terisolasi ketat per audiens.

## Impact

- **Crate yang terdampak sepanjang Tahap 1**: `monoharness-core`, `monoharness-gateway`, `monoharness-valve`, `monoharness-reason`, `monoharness-store`, `monoharness-web`, `monoharness-cli`, `monoharness-conformance`, dan frontend `web`. `monoharness-lab` dipisah ke workspace Cargo tersendiri.
- **Perubahan kontrak (Breaking Changes, kebijakan pra-rilis)**:
  - Format persistensi event dan snapshot direset saat codec biner manual diganti codec `serde` (tanpa migrasi data lama).
  - Bentuk API persetujuan, jadwal, dan daftar tunggu menyatu ke buku `Commitment`.
  - Kunci konfigurasi dan fitur Cargo untuk backend embedder dan indeks vektor yang dihapus akan dihilangkan dan dicatat di `CHANGELOG.md`.
- **Risiko terkendali**: setiap langkah dipecah menjadi perubahan OpenSpec tersendiri dengan gerbang evaluasi (privasi, recall, speak/silent, biaya, anggaran baris) aktif sejak langkah pertama.
