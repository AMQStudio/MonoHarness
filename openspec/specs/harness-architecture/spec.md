# harness-architecture Specification

## Purpose

Arsitektur MonoHarness sebagai kernel ramping: event log, Runner dan buku Commitment, Gate, Guardrails, Audience/privasi, dan plugin host; semua fitur lain adalah ekstensi.

## Requirements

### Requirement: Gate memakai aturan kode murni dan mencatat alasan penolakan
Komponen Gate di head SHALL memutuskan apakah input masuk memicu giliran model murni menggunakan aturan kode (DM, mention, reply, kecocokan Commitment aktif, duplikasi, jam tenang, kuota proaktif) tanpa memanggil model. Setiap input yang ditolak SHALL tetap dicatat ke Event Log lengkap dengan alasan penolakannya pada biaya model nol. Di grup, Gate SHALL tidak menebak sapaan implisit.

#### Scenario: Pesan grup tanpa mention dan tanpa Commitment ditolak tanpa panggilan model
- **WHEN** pesan grup masuk tanpa mention ke soul, bukan reply ke soul, dan tidak cocok dengan Commitment aktif
- **THEN** Gate menolak pesan tersebut tanpa memanggil model dan mencatat event penolakan beserta alasannya di Event Log

#### Scenario: Pesan yang cocok dengan Commitment aktif membuka giliran
- **WHEN** pesan atau event masuk yang cocok dengan entri aktif di buku Commitment
- **THEN** Gate mengizinkan giliran berjalan dan meneruskannya ke Runner

### Requirement: Satu buku Commitment tunggal untuk semua status tunggu
`monoharness-core` SHALL memelihara satu buku Commitment tunggal yang menampung seluruh item yang menunggu: jadwal, pemicu event beserta kondisinya, janji, kartu persetujuan, pertanyaan ke pengguna, thread yang menunggu, dan siklus tidur. Tidak boleh ada store tunggu atau catatan persetujuan duplikat di crate lain.

#### Scenario: Permintaan persetujuan dan jadwal tersimpan pada buku yang sama
- **WHEN** sebuah aksi memerlukan persetujuan pengguna dan sebuah jadwal dibuat pada soul yang sama
- **THEN** keduanya tercatat sebagai entri di buku Commitment tunggal di `monoharness-core` dan dapat dibangun ulang deterministik dari Event Log

### Requirement: Memori tidak diekspos sebagai tool dan diinjeksi otomatis di akhir konteks kerja
Sistem SHALL tidak mengekspos memori sebagai tool yang dipanggil model. Pencarian memori SHALL berjalan otomatis pada awal giliran head, awal tugas thread, dan setiap pesan baru ke thread (bukan pada setiap langkah tool), memfilter berdasarkan audiens sebelum pemeringkatan, dan menambahkan hasil di atas ambang relevansi sebagai pesan baru di akhir konteks kerja lengkap dengan ID tanpa menduplikasi item yang sudah ada di konteks.

#### Scenario: Memori relevan ditambahkan di akhir konteks tanpa duplikasi
- **WHEN** pesan baru masuk pada giliran head dan pencarian memori mengembalikan dua item di atas ambang relevansi yang salah satunya sudah ada di konteks kerja
- **THEN** hanya satu item baru yang ditambahkan sebagai pesan baru di akhir konteks kerja dengan ID-nya, dan tidak ada tool memori yang didaftarkan ke model

### Requirement: Prefiks prompt stabil tidak ditulis ulang dalam satu tugas
Dalam satu konteks kerja tugas, bagian stabil (definisi tool, Identity, aturan profil) dan pesan-pesan lama SHALL tidak dimodifikasi agar cache prompt tetap mengenai sasaran. Keluaran tool yang besar SHALL dipangkas saat masuk (kepala, ekor, dan penunjuk ke isi penuh di log), dan kompakasi SHALL hanya dijalankan saat mendekati batas jendela konteks.

#### Scenario: Injeksi memori dan hasil tool tidak mengubah prefiks prompt
- **WHEN** giliran berjalan melintasi beberapa langkah tool dan menerima injeksi memori baru
- **THEN** byte prefiks stabil dan pesan-pesan sebelumnya tetap identik dan keluaran tool besar tersimpan terpisah dengan ringkasan serta penunjuk di konteks

### Requirement: Setiap tugas berakhir dengan Report terstruktur dan memiliki fallback deterministik
Setiap tugas thread SHALL ditutup dengan Report terstruktur (hasil, artefak, keputusan, risiko, pelajaran, referensi event-id) di konteks yang sama. Jika model gagal menulis Report, sistem SHALL membangun fallback Report deterministik dari Event Log tanpa model (status `incomplete`, panggilan tool terakhir, artefak). Koordinator SHALL hanya menerima Report.

#### Scenario: Tugas selesai normal menghasilkan Report di konteks yang sama
- **WHEN** thread menyelesaikan tugasnya dalam batas anggaran dan konteks
- **THEN** thread menulis Report terstruktur pada konteks yang sama tanpa panggilan ringkasan tambahan dan mengirimkannya ke koordinator

#### Scenario: Tugas yang terhenti karena crash menghasilkan fallback Report tanpa model
- **WHEN** thread berhenti sebelum sempat menulis Report akibat batas konteks atau crash
- **THEN** sistem membangun fallback Report berstatus `incomplete` dari Event Log tanpa memanggil model dan menyerahkannya ke koordinator

### Requirement: Isolasi audiens ketat dan penghapusan menyeluruh pada hard forget
Setiap event SHALL mencatat tempat dan audiens. Perakitan konteks kerja, pencarian memori, segmentasi episode, konsolidasi gist, dan aksi `speak` SHALL hanya menggunakan data yang terlihat oleh audiens saat ini tanpa kebocoran lintas audiens. Mengutip percakapan dari tempat lain SHALL ditolak kecuali diizinkan pemilik. Aksi hard forget SHALL menghapus event, vektor embedding-nya, dan seluruh ringkasan turunannya.

#### Scenario: Informasi dari DM tidak pernah muncul di grup
- **WHEN** pengguna menyampaikan informasi di DM lalu percakapan berlangsung di grup yang berisi pihak lain
- **THEN** konteks kerja, hasil recall memori, gist hasil tidur, dan keluaran `speak` di grup tidak memuat informasi dari DM tersebut

#### Scenario: Hard forget menghapus event beserta vektor dan ringkasan turunannya
- **WHEN** pemilik menjalankan hard forget terhadap sebuah event
- **THEN** event, vektor embedding terkait, dan seluruh gist atau ringkasan turunan yang mereferensikannya tidak lagi dapat ditemukan

### Requirement: Guardrails tiga pintu dengan dua tingkat kepercayaan
Guardrails SHALL menerapkan aturan `allow`, `ask`, dan `deny` per tool beserta tingkat risiko, serta karantina tiga pintu dengan dua tingkat kepercayaan (`Untrusted` dan `Trusted`). Aksi dengan aturan `ask` SHALL menghasilkan kartu persetujuan. Thread SHALL hanya menerima subset izin milik head.

#### Scenario: Input tidak tepercaya memicu karantina sebelum aksi berisiko
- **WHEN** konteks kerja memuat input bertingkat kepercayaan `Untrusted` dan model mengajukan aksi berisiko
- **THEN** Guardrails menahan eksekusi sesuai karantina tiga pintu hingga ada persetujuan pemilik atau menolaknya sesuai kebijakan

### Requirement: Plugin dan server MCP adalah jenis entitas terpisah
Manifest, konfigurasi, UI, dan runtime SHALL memisahkan Plugin (proses terpisah terawasi Waist-2 dengan UI aplikasi, hook berbatas waktu, sumber event, tool, dan deklarasi izin) dari server MCP (klien MCP standar untuk tool, resource, dan MCP Apps inline). Server MCP SHALL tidak pernah dibungkus sebagai plugin.

#### Scenario: Pendaftaran server MCP tidak memerlukan manifest plugin Waist-2
- **WHEN** pengguna mengonfigurasi sebuah server MCP
- **THEN** runtime menghubungkannya lewat klien MCP terpisah tanpa membuat proses atau manifest plugin Waist-2

### Requirement: Jadwal tidur otomatis dengan fallback malam dan batas biaya harian
Konsolidasi tidur SHALL berjalan otomatis saat soul idle sesuai ambang episode baru, dan SHALL memiliki fallback malam pada pukul 03:00 waktu lokal soul bila soul belum tidur selama 24 jam dan memiliki episode baru. Eksekusi SHALL berjalan per episode sehingga berhenti rapi saat pengguna tiba dan berlanjut tanpa duplikasi, tunduk pada batas biaya harian otomatis menggunakan model aktif termurah, mencatat setiap siklus ke log aktivitas, dan dapat dimatikan lewat satu sakelar.

#### Scenario: Soul yang sibuk sepanjang hari tetap berkonsolidasi pada fallback malam
- **WHEN** sebuah soul tidak pernah mencapai kondisi idle selama 24 jam dan memiliki episode baru yang belum dikonsolidasi
- **THEN** konsolidasi tidur dijalankan pada pukul 03:00 waktu lokal soul hingga selesai atau mencapai batas biaya harian dan dicatat di log aktivitas

#### Scenario: Kedatangan pengguna menghentikan tidur di batas episode tanpa duplikasi
- **WHEN** pesan pengguna masuk saat konsolidasi tidur sedang memproses episode ke-2 dari 5
- **THEN** konsolidasi berhenti setelah episode ke-2 selesai, giliran pengguna dilayani, dan siklus tidur berikutnya melanjutkan dari episode ke-3 tanpa menduplikasi episode 1 dan 2

### Requirement: Identity dan Guardrails tidak berubah otomatis tanpa izin pemilik
Mekanisme pembelajaran SHALL hanya memperbarui konteks yang dapat dibalikkan (memori, playbook heuristik, prosedur berversi dengan siklus `trial -> active -> retired`). Identity dan aturan Guardrails SHALL tidak pernah diubah secara otomatis oleh pembelajaran tanpa persetujuan eksplisit pemilik.

#### Scenario: Pembelajaran tidak dapat memodifikasi Identity atau aturan Guardrails
- **WHEN** refleksi akhir tugas atau konsolidasi tidur mengusulkan perubahan yang menyentuh Identity atau aturan Guardrails
- **THEN** sistem menolak perubahan otomatis tersebut dan menahannya hingga pemilik memberi persetujuan eksplisit

### Requirement: Batas konkurensi thread dan serialisasi penulisan resource
Pada cakupan v0.1, setiap soul SHALL menjalankan maksimal 3 thread aktif secara bersamaan dan mengantrekan thread tambahan. Eksekutor tool SHALL menserialkan operasi tulis yang mendeklarasikan resource yang sama sambil membiarkan operasi baca berjalan paralel.

#### Scenario: Thread keempat masuk antrean saat tiga thread sudah aktif
- **WHEN** tiga thread sedang aktif pada satu soul dan koordinator memulai tugas thread keempat
- **THEN** tugas keempat masuk antrean hingga salah satu dari tiga thread aktif selesai

#### Scenario: Dua thread menulis ke resource workspace yang sama diserialkan
- **WHEN** dua thread aktif memanggil tool tulis yang mendeklarasikan path resource yang sama
- **THEN** eksekutor menjalankan panggilan tulis kedua setelah panggilan tulis pertama selesai

### Requirement: Preview langsung tanpa spam dengan pelipatan khusus klien
Server SHALL mengalirkan delta pesan menggunakan ID yang sama dengan event akhir tanpa melakukan pelipatan giliran di sisi server; pelipatan giliran SHALL dilakukan sepenuhnya di sisi klien. Adapter pengiriman SHALL menghormati interval edit minimum sehingga pembaruan preview mengedit pesan yang sama tanpa memicu notifikasi berulang.

#### Scenario: Delta beruntun mengedit pesan yang sama sesuai interval minimum
- **WHEN** model menghasilkan aliran delta teks cepat pada adapter yang mendukung edit pesan
- **THEN** delta digabung dan dikirim sebagai edit pada ID pesan yang sama dengan jarak minimal sesuai interval adapter tanpa mengirim pesan terpisah

### Requirement: Gerbang evaluasi memblokir penggabungan perubahan Tahap 1
Setiap perubahan pada Tahap 1 SHALL melewati lima gerbang evaluasi (privasi lintas audiens 0 kebocoran, recall tidak turun dari baseline, akurasi speak/silent tidak turun dari baseline, biaya tugas standar tidak lebih buruk dari 5% terhadap baseline, dan baris kode produksi per crate tidak naik) di samping CI penuh dan E2E paritas produksi sebelum dapat digabungkan.

#### Scenario: Kenaikan baris kode produksi menggagalkan gerbang CI
- **WHEN** sebuah perubahan menambah jumlah baris kode produksi pada salah satu crate di atas anggaran yang tercatat
- **THEN** pemeriksaan anggaran baris gagal dan memblokir penggabungan perubahan
