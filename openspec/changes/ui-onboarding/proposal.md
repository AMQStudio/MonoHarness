# Change: First run reaches a working reply

## Why

Tested on the real binary with an empty home directory:

- The setup wizard lists `GET /api/providers`, which is empty on a fresh install. No provider can be chosen. Pasting a key and pressing **Save & start** shows "Saved", drops the key and restarts the wizard.
- Adding the first provider always answers `500` ("registry saved but provider rebuild failed: no model alias selected") although it was saved. Enabling its first model answers the same `500`.
- `setup/status` and the health check report "configured" and "pass" while no model can answer.
- The account page looks normal without the boot link and only explains the problem after the form is submitted.
- Three steps, one of them an animated product tour, stand before the first message.

## What Changes

- **One connect screen after the account**, no tour and no theme step. Language and theme follow the device.
- **Detection**: `GET /api/setup/detect` lists provider presets whose key is already in the environment (preset id only, never the value) and presets marked local that answer on their loopback address.
- **Test, then save**: `POST /api/setup/connect` takes a preset, an existing provider or a custom endpoint, tests it with a model listing and one short completion, and only on success saves the key, enables one model and selects it. A failure saves nothing and returns a typed reason.
- **Readiness means a usable model**: `provider_configured` is true only when a selected alias resolves to an enabled provider. The health check uses the same rule.
- Adding a provider or enabling a model without a selected alias succeeds. Enabling the first model selects it.
- The account page says up front when the boot link is missing. One password field with a show button replaces the confirm field.
- Hosted apps keep hiding this through `hideSetup` (was `hideSetupWizard`).

**BREAKING**: `POST /api/setup/complete` is removed. Kit export `SetupWizard` is replaced by `ConnectModel`.

## Impact

- Code: `crates/web` (setup routes), `crates/gateway` (owner provider operations, presets gain `local`), `web/src/kit/SetupWizard.tsx` (729 lines, deleted), `AuthGate.tsx`.
- Expected size: about −730 +260 lines in `web/src`, +220 in Rust, about 45 `tour*` strings removed per language.
- MonoSaaS imports `SetupWizard` lazily and must drop that import when it takes the new kit.
