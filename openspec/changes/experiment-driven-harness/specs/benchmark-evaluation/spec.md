# benchmark-evaluation Delta Spec

## ADDED Requirements

### Requirement: Tugas produk dengan grader deterministik
Lab SHALL menyediakan suite tugas produk di `lab/product-tasks/` yang masing-masing memiliki prompt, fixture workspace, solusi referensi, dan grader tersembunyi. Grader MUST deterministik dan tidak memakai LLM. `product check` SHALL memastikan setiap grader lulus pada solusi referensi dan gagal pada fixture mentah.

#### Scenario: Grader kalkulator HTML
- **WHEN** agent menghasilkan `calculator.html` lalu grader T1 dijalankan
- **THEN** grader lulus hanya bila file ada, HTML valid, dan klik Playwright `7 × 8 =` menampilkan `56`

#### Scenario: Perbaikan bug tanpa perubahan lain
- **WHEN** agent memperbaiki bug T3 tetapi juga mengubah file lain
- **THEN** grader gagal walaupun test tersembunyi hijau

### Requirement: Registry hipotesis dan log keputusan
Setiap eksperimen SHALL dideklarasikan di `lab/hypotheses/*.toml` dengan id, klaim, metrik, varian A/B berupa override config, kriteria sukses, ukuran sampel, dan status. Override MUST memakai key config yang terdaftar. Setiap run hipotesis SHALL menambahkan satu entri ke `lab/hypotheses/DECISIONS.md` yang append-only, dan runner MUST NOT mengubah status hipotesis.

#### Scenario: Key override tidak dikenal
- **WHEN** hipotesis memakai override dengan key yang tidak ada di config schema
- **THEN** runner menolak hipotesis sebelum menjalankan model apa pun

### Requirement: Runner A/B berpasangan dan laporan
`monoharness-lab product run` SHALL menjalankan varian atau sistem dalam pasangan (tugas, seed) yang sama dan menulis `runs.jsonl`, `summary.json`, dan `report.md` berisi tingkat sukses, token input/cached/output/reasoning, rasio cache hit, jumlah panggilan model, latensi p50/p95, biaya, dan delta berpasangan dengan CI95 serta koreksi Holm. Hasil dengan pasangan kurang dari tiga per tugas MUST diberi label `underpowered`.

#### Scenario: H-001 effort medium vs max
- **WHEN** H-001 dijalankan pada T1–T3 dengan lima seed
- **THEN** laporan memuat delta sukses dengan batas CI dan reduksi latensi p50, serta verdict usulan `accepted`, `rejected`, atau `inconclusive` yang tercatat di DECISIONS.md

### Requirement: Adapter kompetitor coding agent yang adil
Perbandingan MonoHarness dengan OpenCode dan pi SHALL memakai adapter yang dikonfigurasi sesuai dokumentasi resmi, dengan model, effort, prompt, fixture workspace segar, timeout, budget, dan permukaan tool (baca/tulis file + shell) yang identik. Adapter MUST gagal tertutup bila binary atau versinya tidak sesuai, dan MUST NOT memberi skor pada run yang tidak berjalan.

#### Scenario: Binary kompetitor tidak terpasang
- **WHEN** binary `pi` tidak ditemukan saat perbandingan sistem
- **THEN** run pi ditandai `unavailable` dengan alasan dan tidak muncul sebagai kegagalan tugas

### Requirement: Sumber metrik seragam tanpa estimasi diam-diam
Token, panggilan model, dan biaya setiap sistem SHALL diambil dari ledger `MeteringProxy` yang sama. Usage yang dilaporkan sendiri oleh tool SHALL dicatat terpisah sebagai pembanding. Metrik yang tidak tersedia MUST ditandai `unknown` dengan alasan, bukan diestimasi.

#### Scenario: Tool tidak melaporkan waktu tunggu
- **WHEN** laporan membandingkan waktu tunggu user antara MonoHarness dan OpenCode
- **THEN** nilai OpenCode tercatat `unknown` dan tidak ikut perhitungan delta

### Requirement: Run berbayar hanya atas permintaan eksplisit
`product run --live` MUST mensyaratkan `--profile` dan `--max-cost-usd`, dan SHALL berhenti ketika total ledger melampaui budget. Tanpa `--live`, perintah product SHALL hanya menjalankan validasi offline yang gratis.

#### Scenario: Budget terlampaui
- **WHEN** total biaya ledger melampaui `--max-cost-usd` di tengah perbandingan sistem
- **THEN** runner berhenti memulai run baru dan menandai sisa run `budget_exceeded`
