# Spec Delta

## ADDED Requirements

### Requirement: Core Modules Maintain Bounded Function Size and Format Compatibility
`crates/core` state projection (`apply_event`), event binary serialization (`MGEV`), snapshot serialization, and turn execution SHALL be organized into domain submodules with no runtime regression in binary format compatibility, replay determinism, or crate dependency boundaries (`core` depends only on `protocol`).

#### Scenario: Modularized `apply_event` and event codecs preserve golden replay equivalence
- **WHEN** `Core::open` replays an existing `hot.db` and snapshot produced before modularization
- **THEN** all decoded `EventRecord`s, replayed `CoreState` projections, and decision traces match bit-for-bit with zero divergence
