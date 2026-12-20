//! Ensures `../../web/dist` exists before `rust-embed` reads it, so the crate
//! compiles (and tests run) even when the SPA has not been built yet. A real
//! `npm run build` in `web/` replaces the placeholder automatically.

use std::path::PathBuf;

const PLACEHOLDER: &str = "<!doctype html><html><head><title>MonoHarness</title></head><body id=\"root\">MonoHarness WebUI (placeholder: run npm run build in web/)</body></html>\n";
const PLACEHOLDER_MARKER: &str = "MonoHarness WebUI (placeholder:";

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dist = manifest_dir.join("../../web/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    if std::fs::create_dir_all(&dist).is_ok() {
        let index = dist.join("index.html");
        // Never clobber a real SPA build; only seed a missing placeholder.
        let is_placeholder = if !index.exists() {
            let _ = std::fs::write(&index, PLACEHOLDER);
            true
        } else {
            std::fs::read_to_string(&index)
                .map(|s| s.contains(PLACEHOLDER_MARKER))
                .unwrap_or(false)
        };
        if is_placeholder {
            println!(
                "cargo:warning=MonoHarness WebUI SPA not built; embedding placeholder page. Run: cd web && npm ci && npm run build"
            );
        }
    }
}
