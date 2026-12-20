# model-provider-catalog Delta Spec

## ADDED Requirements

### Requirement: Provider dapat ditambah dari preset dan model ditemukan otomatis
Gateway SHALL menyediakan preset provider sebagai data, SHALL dapat menemukan model provider lewat endpoint daftar model, dan SHALL menulis provider dan alias yang dipilih ke `models.toml` tanpa mengubah alias yang sudah ada.

#### Scenario: Owner menambah OpenRouter dari preset
- **WHEN** owner memilih preset OpenRouter, memasukkan key, lalu menyalakan satu model hasil discovery
- **THEN** `models.toml` memuat `[providers.openrouter]` dan alias baru, `models.lock` diperbarui, dan picker menampilkan model itu dengan level effort hasil discovery
