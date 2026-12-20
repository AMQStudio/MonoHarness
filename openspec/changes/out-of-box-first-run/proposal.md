# Change: MonoHarness siap pakai dari instalasi pertama

## Why

Uji langsung dari build source main:
- `cargo build` diam-diam menanamkan WebUI placeholder bila `web/dist` belum dibangun; README,
  MonoDocs, dan `install.sh --from-source` hanya menjalankan `cargo build`.
- Tanpa `[registry] path`, server tetap jalan dengan dropdown provider kosong tanpa penjelasan.
- Pendaftaran owner dengan link boot kedaluwarsa menampilkan "Invalid username or password"
  padahal server mengirim `boot_link_required`; restart mengganti link boot tanpa petunjuk.
- Body bawaan (`builtin-concierge`, `builtin-web`) crash saat registry belum termuat.

## What Changes

- Runtime mencari WebUI: aset tertanam; bila hanya placeholder, cari `MONOHARNESS_WEB_DIR`,
  `web/dist` checkout tempat binary dibangun, lalu folder `web` di samping binary. Bila tidak
  ada, tampilkan halaman cara memperbaiki. Build release mengeluarkan peringatan saat memakai
  placeholder; jalur source `install.sh`/`install.ps1` membangun web dulu.
- First run menulis `models.toml` awal (dan `[registry] path`) hanya bila belum ada; file yang
  sudah ada, termasuk yang diedit pengguna, tidak pernah ditimpa.
- WebUI menampilkan pesan per kode error auth (`boot_link_required` → buka link di terminal).
- Body bawaan tetap hidup tanpa registry dan melaporkan "belum ada model".
- README, `docs/`, MonoDocs EN/ID instalasi disinkronkan.

## Impact

`crates/web` (build.rs, aset), `crates/cli` (first run), `crates/gateway` (config default, body bawaan), web (AuthGate), `scripts/install.{sh,ps1}`, CI (cek placeholder tidak dirilis), README, docs, MonoDocs.
