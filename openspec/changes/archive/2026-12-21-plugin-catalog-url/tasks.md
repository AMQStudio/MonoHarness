# Tasks: plugin-catalog-url

Konvensi verifikasi: `cargo nextest run -p <crate>`; `cargo clippy --workspace --all-targets -- -D warnings`; web `npx tsc --noEmit && TZ=UTC npx vitest run`; gate sebelum commit `bash scripts/ci-local.sh --full` (EXIT=0) dan E2E browser nyata.

## 1. Kernel tanpa daftar plugin

- [x] 1.1 Hapus `official-catalog.json`, `gateway::plugin_presets`, pencarian binary bawaan, dan pendaftaran otomatis preset; perbarui pemanggil (`config_schema`, `provider`, `plugins`, `supervisor`, `owner::plugins`, `web::plugin_ui`). Verifikasi: `cargo nextest run --workspace`.
- [x] 1.2 `plugin.manage` untuk plugin yang belum terpasang mengembalikan `NOT_INSTALLED` dengan petunjuk pasang. Verifikasi: tes concierge `plugin_manage_not_installed_points_to_install`.
- [x] 1.3 `scripts/check-architecture.py` tanpa pengecualian katalog; tambah tes yang gagal bila id plugin resmi muncul di kode produksi. Verifikasi: `python3 scripts/check-architecture.py` dan tes unitnya.

## 2. Katalog dari URL

- [x] 2.1 Setelan `plugin_catalog_url` (config + skema setelan + WebUI). Verifikasi: tes golden config.
- [x] 2.2 Pembaca katalog `schema_version: 2` (validasi ketat, `https` kecuali loopback, timeout, batas ukuran, cache di data dir). Verifikasi: tes unit dengan server HTTP lokal (sukses, gagal dengan cache, gagal tanpa cache, dokumen tidak valid).
- [x] 2.3 `marketplace.catalog`/`marketplace.info`, CLI `plugin catalog`, dan tab Plugin WebUI memakai katalog dari URL; tombol pasang memanggil pemasangan `owner/repo` yang sudah ada. Verifikasi: tes gateway + vitest + satu E2E Playwright.

## 3. Dokumen dan rilis

- [x] 3.1 Contoh `catalog.json` di `docs/`, halaman docs marketplace, README, CHANGELOG `v0.1.0-rc.2 (unreleased)` bagian Breaking changes. Verifikasi: tautan docs.
- [x] 3.2 Anggaran baris turun dan baseline diperbarui (hasil: `crates/gateway` 43.132 → 42.434, total 168.116 → 167.257; target awal 1.500 baris tidak tercapai karena sisa kode marketplace adalah pemasang rilis generik yang tetap dibutuhkan). Verifikasi: `python3 scripts/check-line-budget.py`.
