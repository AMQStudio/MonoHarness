# Tasks

- [x] Paired decision analysis (neural vs neutral by turn) recorded in proposal
- [x] Archive `training/` outside the repo; drop `training/.venv` sidecar fallback
- [x] Remove `crates/core/src/neural/` and neural snapshot state/codec fields
- [x] Remove neural hooks from core context/event/gate/turn/recall/state paths
- [x] Remove `CoreConfig::model_path` / `expected_blake3`
- [x] Remove lab neural wiring (runner, driver, compare, scenario schema, defaults)
- [x] Remove dead neural/`model_path` references in gateway/cli/tui
- [x] Update `ARCHITECTURE.md` and spec INDEX for the retired capability
- [x] Verify: lowres tests (core, lab, reason, gateway touched areas) + clippy clean
- [x] Symbol sweep: no live neural references in `crates/`
- [x] Commit + push; archive this change
