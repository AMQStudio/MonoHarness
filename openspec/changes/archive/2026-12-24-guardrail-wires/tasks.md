# Tasks

Each numbered group can be merged alone.

## 1. Destination audience
- [x] 1.1 Gateway test with the production-built Guardrails: a private turn with untrusted taint speaks to a
      known room and to an unknown room; a reply in the same place still works. Must fail before 1.2.
      `cargo test -p monoharness-gateway cross_audience_speak`
- [x] 1.2 Tell Guardrails who reads the destination of each action and compare with the audience of the context.
- [x] 1.3 Trusted owner turn to another room produces one approval card, and sends after approval.
      `cargo test -p monoharness-gateway cross_audience_owner_approval`

## 2. Plugin hooks
- [x] 2.1 Protocol: `hook/decide` request and response, `on_failure` in the manifest; other hook events refused.
      `cargo test -p monoharness-protocol hook_decide`
- [x] 2.2 Run hooks before dispatch: deny, allow after a Guardrails refusal (ignored), timeout with both
      `on_failure` values, two hooks at once. `cargo test -p monoharness-gateway before_action_hook`
- [x] 2.3 Conformance case for plugins that declare a hook. `cargo test -p monoharness-conformance hook`

## 3. Account links
- [x] 3.1 Boundary test: link an account, ask from it, and check that the rendered prompt has no private item
      from before the link; with `retroactive_merge = true` it does. `cargo test -p monoharness-gateway link_hides_earlier_private_items`
- [x] 3.2 Add `VisibleScope.history_start` and use it in every caller of `VisibleScope::allows`.

## 4. Risk
- [x] 4.1 Risk from flags; delete the word search. Table test over all flag combinations.
      `cargo test -p monoharness-valve risk_from_declared_flags`
- [x] 4.2 Declare flags on every built-in capability; a test fails if one has no `kind`.

## 5. Finish
- [x] 5.1 `CHANGELOG.md`, `docs/extension-api.md`, `docs/valve.md`, MonoDocs EN/ID.
- [x] 5.2 `openspec validate guardrail-wires --strict` and `bash scripts/ci-local.sh --full`.
