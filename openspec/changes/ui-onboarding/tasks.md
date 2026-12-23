# Tasks

## 1. Server
- [x] 1.1 Test: fresh registry, add first provider, enable first model; neither may fail
- [x] 1.2 Allow a registry with no selected alias; select the first enabled model
- [x] 1.3 `provider_configured` and the health check require a resolvable alias
- [x] 1.4 `GET /api/setup/detect` with `local` presets; the response never contains key material
- [x] 1.7 Preset data (`local`, `recommended_models`) and `list_models` in `crates/reason` serve 1.4 and 1.5
- [x] 1.5 `POST /api/setup/connect` with typed reasons; nothing is written on failure
- [x] 1.6 Remove `POST /api/setup/complete`

## 2. Web
- [x] 2.5 Provider logos from `ProviderBrand`
- [x] 2.1 `ConnectModel` screen; delete `SetupWizard` and its strings
- [x] 2.2 Account page: missing-link notice before the form, one password field with show button
- [x] 2.3 Connect card in an empty chat after Skip
- [x] 2.4 EN and ID strings

## 3. Proof
- [x] 3.1 Browser test on the real binary: empty home to first reply with a scripted provider, with and without a detected key
- [x] 3.2 Rejected key: message next to the field, field focused, nothing saved
- [x] 3.3 axe, keyboard only, 390 px, light and dark
- [x] 3.4 `CHANGELOG.md` and `docs/`
- [ ] 3.5 Apply the MonoDocs EN and ID patch
- [ ] 3.6 MonoSaaS: drop the `SetupWizard` import, rename `hideSetupWizard` to `hideSetup`
