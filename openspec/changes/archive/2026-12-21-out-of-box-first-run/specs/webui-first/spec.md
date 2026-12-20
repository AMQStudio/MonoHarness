# webui-first Delta Spec

## ADDED Requirements

### Requirement: WebUI dan registry tersedia sejak instalasi pertama
MonoHarness SHALL menyajikan WebUI asli dari aset tertanam atau dari lokasi yang terdeteksi otomatis, dan SHALL menulis registry awal pada first run hanya bila belum ada.

#### Scenario: Build dari source tanpa build web
- **WHEN** pengguna menjalankan binary hasil `cargo build` dari checkout yang sudah punya `web/dist`
- **THEN** WebUI asli disajikan tanpa rebuild, bukan halaman placeholder
