# Install & First Run

## Install

On Linux or macOS:

```bash
curl -fsSL https://mono.amqs.net/install.sh | bash
```

Pass `--from-source` to build from the current `main` branch. The installer builds the WebUI SPA
before running `cargo build --release` when Node.js is available.

On Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/AMQStudio/MonoHarness/main/scripts/install.ps1 | iex
```

## Build from source

Build the WebUI first so `monoharness` embeds the real SPA instead of the placeholder page:

```bash
cd web && npm ci --ignore-scripts && npm run build
cd ..
cargo build --release -p monoharness-cli
```

If the binary was compiled before building the WebUI, it emits a build warning. At runtime, when
only the placeholder is embedded, `monoharness web` checks:

1. `MONOHARNESS_WEB_DIR` (if set and containing `index.html`),
2. the `web/dist` directory of the checkout the binary was built from,
3. a `web` folder next to the executable.

If none contains a built SPA, the server serves a page explaining how to build the frontend or set
`MONOHARNESS_WEB_DIR`.

## First run

When `monoharness.toml` does not exist yet, MonoHarness creates:

- an initial `models.toml` (only if absent), and
- `monoharness.toml` with `[registry] path = "models.toml"`.

Existing `models.toml` and `monoharness.toml` files are never overwritten. See
[`model-registry.md`](model-registry.md) to configure providers and model aliases.

Open the WebUI URL printed in the terminal to register the owner account. Restarting the server
generates a new boot link. If you try to register from an expired or different session, the server
returns `boot_link_required` and the WebUI directs you back to the terminal link.
