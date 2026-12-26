# @monoharness/kit — shared Mono UI kit package

Single source of truth for the reusable Mono web UI: the sources in
`web/src/{kit,api,i18n,lib}` plus `web/src/store.ts`.
This directory is a real npm package (`@monoharness/kit`) whose entry
points are thin re-export shims into those sources. No logic lives in
the shims; editing kit behavior always happens in `web/src`.

## Why shims instead of `../web/src/...` export targets

Node/TypeScript package `exports` targets must stay inside the
package root; targets escaping with `../web/src/...` are rejected by
`tsc` (`moduleResolution: bundler`) and bundler resolvers. Verified
experimentally. Shims keep valid `./...` export targets while the
real sources stay in `web/src`, so the MonoHarness web app keeps
building with zero migration (it imports its own sources directly).

## Consumers

- **MonoHarness web** (`web/`): imports `web/src` directly; unchanged.
- **External apps**: depend on
  `"@monoharness/kit": "file:../MonoHarness/kit"` (sibling checkout),
  import `@monoharness/kit`, `@monoharness/kit/store`,
  `@monoharness/kit/api/client`, `@monoharness/kit/i18n`,
  `@monoharness/kit/lib/utils`, `@monoharness/kit/kit/*` entry points,
  and transpile the package with their bundler (e.g. Next.js
  `transpilePackages`). `MonoApp` from `@monoharness/kit/kit/MonoApp` is
  the whole app: a hosted Mono passes its own `client`, slots and share
  handler. Its stylesheet is `@monoharness/kit/styles.css`; import
  Tailwind before it. Runtime libraries are **peer dependencies**:
  each consumer provides its own React/Zustand/etc. versions.

Kit sources are consumer-portable on purpose:

- Relative imports only (no `@/` Vite alias inside kit/api/i18n/lib/store).
- API base prefixing via `setMonoApiBasePrefix` + `prefixApiUrl`
  (nested `url`/`icon_url` values included), so hosted consumers
  behind a path prefix work without source adaptations.
- Mock mode via `localStorage mono_mock_api=1` only (no Vite env leak
  into other bundlers/consumers).
- `BrandLockup` accepts `variant="mono"` for consumer wordmarks
  (default `"harness"` keeps MonoHarness branding/assets).

Static assets referenced by URL (`/brand/*.svg`, `/providers/*.svg`,
fonts) remain each app's own `public/` copies; consumers verify their
copies against `web/public/` with their own check tooling.

## Adding an entry point

1. Add a shim file here re-exporting the `web/src` module.
2. Add the subpath to `exports` in `package.json` (explicit
   `./...` target with extension + `types` condition).
3. Consumers import it by package subpath; never copy sources.

## License

Apache-2.0 — see [`../LICENSE`](../LICENSE) (MonoHarness root).
Brand assets are AMQStudio marks, outside the software license.

## Builds outside this workspace

Consumers that build from a single-repo checkout (CI/CD archives)
stage a sibling `MonoHarness/` checkout at a pinned commit (recorded
in the consumer's deploy manifest) before `npm ci`, which is what
makes the `file:../MonoHarness/kit` dependency resolvable there.
Local workspace builds use the sibling working tree directly.
Container images that build only the Rust binaries from separate
pinned checkouts never embed consumer web apps or this package, so
they are unaffected by the `file:` dependency.
