# config-schema-registry Delta Spec

## ADDED Requirements

### Requirement: Skema registry model terdaftar dan terdokumentasi
`ConfigSchema` dan `CONFIG_KEYS` SHALL mengekspos kunci registry (path file registry, kebijakan fallback) dan skema `models.toml` SHALL didokumentasikan di `docs/model-registry.md` beserta fixture kontrak bersama untuk pembaca Rust dan TypeScript.

#### Scenario: Fixture kontrak dibaca dua pembaca
- **WHEN** fixture `models.toml` yang sama dibaca pembaca Rust dan pembaca TypeScript
- **THEN** keduanya menghasilkan hasil resolusi yang identik dengan `expected.json`
