//! Ensures `../../web/dist` exists before `rust-embed` reads it, so the crate
//! compiles (and tests run) even when the SPA has not been built yet. A real
//! `npm run build` in `web/` replaces the placeholder automatically.

use std::path::PathBuf;

const PLACEHOLDER: &str = "<!doctype html><html><head><title>MonoHarness</title></head><body id=\"root\">MonoHarness WebUI (placeholder: run npm run build in web/)</body></html>\n";

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dist = manifest_dir.join("../../web/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    if std::fs::create_dir_all(&dist).is_ok() {
        let index = dist.join("index.html");
        // Never clobber a real SPA build; only seed a missing placeholder.
        if !index.exists() {
            let _ = std::fs::write(&index, PLACEHOLDER);
        }
    }
}
