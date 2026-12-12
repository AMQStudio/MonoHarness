#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use monoharness_protocol::{ActorId, Audience, PlaceId, Taint, Time, VisibleScope};
use monoharness_valve::RbacConfig;

#[derive(Debug, Arbitrary)]
struct RbacInput {
    rbac_json: String,
    actor: String,
    owner: String,
    place: Option<String>,
    permission: String,
    taint_a: u8,
    taint_b: u8,
}

fn map_taint(v: u8) -> Taint {
    match v % 3 {
        0 => Taint::Trusted,
        1 => Taint::Provisional,
        _ => Taint::Untrusted,
    }
}

fuzz_target!(|input: RbacInput| {
    // 1. Taint lattice join MUST be commutative, associative, and never upgrade trust.
    let a = map_taint(input.taint_a);
    let b = map_taint(input.taint_b);
    let ab = a.combine(b);
    let ba = b.combine(a);
    assert_eq!(ab, ba, "Taint::combine must be commutative");
    assert!(ab <= a && ab <= b, "Taint::combine must never increase trust");

    // 2. VisibleScope zero-interference: an item whose audience is NOT a subset of scope
    //    must NEVER be allowed without a matching DeclassToken.
    let actor = ActorId::new(input.actor.clone());
    let owner = ActorId::new(input.owner.clone());
    let place = input.place.map(PlaceId::new);

    let scope = VisibleScope::new(Audience::new([actor.clone()]), place.clone());
    if actor != owner {
        let private_owner_aud = Audience::new([owner.clone()]);
        assert!(
            !scope.allows(&private_owner_aud, None, Time::from_millis(1_000)),
            "VisibleScope leaked private owner item to non-owner"
        );
    }

    // 3. Arbitrary RbacConfig JSON decode + evaluation must never panic.
    if let Ok(cfg) = serde_json::from_str::<RbacConfig>(&input.rbac_json) {
        let _ = cfg.evaluate(&actor, &owner, place.as_ref(), &input.permission);
    }
});
