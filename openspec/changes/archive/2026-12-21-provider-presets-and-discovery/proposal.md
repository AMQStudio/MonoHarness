# Change: Preset provider, toggle provider/model, dan auto-discovery di atas registry

## Why

Cutover registry (`model-alias-provider-registry`) menghapus katalog tertanam 27 provider dan
`discovery.rs`, dengan Non-Goals "auto-discovery" dan "editor registry di UI". Owner menilai ini
regresi: template OpenRouter dkk. hilang, toggle provider dan toggle model per folder hilang,
dan menu effort statis (Off/Low/Medium/High) tidak cocok dengan kemampuan model. Contoh: DeepSeek
hanya punya none/low/high/max (medium → high), sedangkan Palepale `/v1/models` sudah melaporkan
`reasoning_efforts` dan `capabilities` per model. Change ini membuka kembali kedua Non-Goals itu.

## What Changes

- Preset provider sebagai data yang ikut rilis (bukan kode inti): dialect, base_url, nama env
  key, flag perilaku. "Tambah provider" di UI menulis `[providers.<id>]` ke `models.toml`.
- `enabled` per provider; provider mati tidak dirutekan dan tidak muncul di picker.
- Discovery: baca `/models` provider (kemampuan, effort, konteks, output maks). UI
  menampilkannya per provider (folder) dengan toggle per model; menyalakan model menulis alias
  baru (immutable) ke `models.toml` dan `models.lock`.
- Level effort alias diisi dari discovery dan dinormalkan per keluarga model (hanya level yang
  benar-benar berbeda). Default `[model] reasoning_effort` dipakai composer.
- "Thinking depth" dihapus dari Settings → AI Model; effort hanya di composer, per model.
- Penulisan registry dari UI mematuhi aturan alias immutable dan tidak menimpa edit manual.

## Impact

Rust: `crates/gateway` (owner providers/models API, registry writer), `crates/reason` (discovery). Web: halaman AI Providers/AI Model, composer. Data preset. Docs + MonoDocs.
