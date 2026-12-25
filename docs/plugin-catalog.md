# Plugin Catalog

MonoHarness does not embed a list of plugins in its binary. All plugins are installed explicitly
from a GitHub release (`owner/repo`, verified against the release `SHA256SUMS.txt`) or registered
from a local binary path. Building plugins from source is not supported.

## Configuring `plugin_catalog_url`

Operators and communities can optionally host a static JSON catalog and point MonoHarness at it
in `monoharness.toml`:

```toml
plugin_catalog_url = "https://example.com/catalog.json"
```

- Default: empty (`""`). No catalog URL is built into MonoHarness.
- Transport rules: only `https://` URLs are allowed, except `http://` on loopback addresses
  (`localhost`, `127.0.0.1`, `[::1]`).
- Safety limits: fetched with a 10-second timeout and a 1 MiB response limit.
- Offline fallback: the last valid catalog is cached as `plugin-catalog-cache.json` inside the
  gateway data directory. If a later refresh fails or returns an invalid document, the cached
  catalog is returned marked stale (`stale: true`).

## Catalog Format (`schema_version: 2`)

See [`catalog.example.json`](catalog.example.json) for a minimal example.

| Field | Type | Required | Description |
|---|---|---|---|
| `schema_version` | integer | yes | Must be `2`. |
| `entries` | array | yes | List of unique plugin entries. |
| `entries[].id` | string | yes | Unique plugin slug (ASCII letters, digits, `-`, `_`, max 64 chars). |
| `entries[].repo` | string | yes | Strict `owner/repo` GitHub repository slug. |
| `entries[].display_name` | object | yes | Map of locale tag to display name (at least one non-empty entry). |
| `entries[].summary` | object | yes | Map of locale tag to short description (at least one non-empty entry). |
| `entries[].icon_svg` | string | no | Optional self-contained inline `<svg>` icon. |
| `entries[].kind` | string | yes | `"adapter"` or `"capability"` (`GET /api/plugins` exposes these as `"link"` and `"tool"`). The `kind` in the plugin's own manifest comes first. |

Unknown fields are rejected. Security never depends on catalog contents: binary integrity comes
from the GitHub release `SHA256SUMS.txt`, and runtime permissions come from Guardrails. The built-in
workspace (`crates/workspace`) is compiled into `monoharness` and omitted from the catalog and
`GET /api/plugins`.

## Using the Catalog

- CLI: `monoharness plugin catalog` (supports `--json`, `--locale`, and optional `<id>`).
- Gateway admin RPC: `marketplace.catalog` and `marketplace.info`.
- WebUI: the Plugins tab displays catalog entries when `plugin_catalog_url` is configured, and
  always allows installing directly from `owner/repo`.
- Assistants: `system.plugin_manage` with action `install` and the id installs a plugin of the
  catalog, and `setup` shows the person a card with the next step. `enable`, `start` and `setup` of a
  plugin that is not installed return `NOT_INSTALLED` with a hint for the assistant.
