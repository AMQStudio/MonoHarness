//! Embeds the release tag (e.g. `v0.1.0-rc.3`) into `MONOHARNESS_BUILD_VERSION` when built
//! from a release tag via `RELEASE_TAG`, falling back to `CARGO_PKG_VERSION`.

fn main() {
    println!("cargo:rerun-if-env-changed=RELEASE_TAG");
    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
    let build_version = std::env::var("RELEASE_TAG")
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .map(|raw| raw.strip_prefix('v').unwrap_or(&raw).to_owned())
        .filter(|v| {
            !v.is_empty()
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
        })
        .unwrap_or(pkg_version);
    println!("cargo:rustc-env=MONOHARNESS_BUILD_VERSION={build_version}");
}
