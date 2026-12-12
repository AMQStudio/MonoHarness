#![no_main]

use std::path::Path;

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use monoharness_gateway::config::parse_config_str;
use monoharness_gateway::identity::{canonical_kappa, derive_per_actor_id};
use monoharness_protocol::BodyId;

#[derive(Debug, Arbitrary)]
struct IdentityPair {
    body_a: String,
    acct_a: String,
    body_b: String,
    acct_b: String,
    raw_toml: String,
}

fuzz_target!(|input: IdentityPair| {
    // 1. Canonical kappa(b, a) MUST be injective across all distinct (body, account) pairs.
    if (input.body_a != input.body_b) || (input.acct_a != input.acct_b) {
        let ka = canonical_kappa(&input.body_a, &input.acct_a);
        let kb = canonical_kappa(&input.body_b, &input.acct_b);
        assert_ne!(ka, kb, "canonical_kappa collision for distinct pairs");
    }

    // 2. Deterministic actor ID derivation must always produce valid `per_` prefix.
    let id = derive_per_actor_id(&BodyId::new(input.body_a), &input.acct_a);
    assert!(id.as_str().starts_with("per_"));

    // 3. Arbitrary TOML passed to `parse_config_str` must never panic.
    let _ = parse_config_str(
        &input.raw_toml,
        Path::new("monoharness.toml"),
        Path::new("secrets.toml"),
    );
});
