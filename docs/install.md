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

1. **Open the link printed in the terminal.** Only a browser that came through this link can create
   the owner account. Other browsers show where to find it. Restarting the server prints a new link.
2. **Create the owner account**: a username and a password of at least 8 characters. Both stay on
   this computer.
3. **Connect a model.** The page lists what already works on this computer: a key in the server
   environment, an account saved earlier, or a local model server such as Ollama. Click one, or
   choose a provider and paste its key. For any other OpenAI-compatible server choose
   **More… → Other server** and enter its address.

Connecting sends one very short message to the provider, limited to 16 output tokens. The account is
saved only when that works, and the model that answered becomes the selected model. If it fails, the
page says why (for example a rejected key or an empty balance) and nothing is saved.

**Skip for now** opens the app without a model. The chat then shows a card to connect one.

## Several installations on one computer

Every installation loads the model for the search in memory, EmbeddingGemma 2, by itself: about
330 MB of memory each. One process can hold it for all of them:

```bash
monoharness embed-server --port 3850
```

It fetches the model once (220 MB) and answers on this computer only, without sign-in. Each
installation then asks it instead of loading its own copy:

```toml
[embed]
backend = "embeddinggemma2_remote"
endpoint_url = "http://127.0.0.1:3850/v1/embeddings"
```

While it does not answer, assistants search their memory by words.
