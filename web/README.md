# MonoHarness WebUI (v0.1.0)

Standalone Vite + React 19 + TypeScript SPA for MonoHarness, built on
`@assistant-ui/react` (external-store runtime) with the official Mono brand
kit (Figtree + lockups/symbols in `public/fonts`, `public/brand`) and the
warm monochrome palette (`#FAF9F6` / `#E7E5DD` / `#BBB8B0` / `#41413E` /
`#111111`, dark surfaces `#1A1A19` / `#222220`).

## Develop

```sh
npm install
npm run dev        # http://localhost:5173, proxies /api to VITE_API_PROXY (default http://127.0.0.1:8787)
```

Standalone preview without a backend (in-memory mock API):

```sh
VITE_MOCK_API=1 npm run dev
# or toggle at runtime in the browser console: localStorage.setItem("mono_mock_api","1")
```

## Verify

```sh
npm run typecheck  # tsc --noEmit (strict)
npm run lint       # eslint
npm run test       # vitest + Testing Library (jsdom)
npm run build      # dist/index.html + fonts/ + brand/
```

## Structure

- `src/kit/` — reusable UI kit boundary (`MonoClientProvider` injecting the
  `MonoApiClient` interface, `MultiBotSidebar`, `ChatCanvas`,
  `ArtifactSplitPane`, `ScopedSettings`, `ApprovalsDrawer`,
  `DelegationsDrawer`, `SetupWizard`, brand tokens, motion presets, ui
  primitives, i18n helpers). Barrel: `src/kit/index.ts` (package export `./kit`).
  Composition props: `visibleSettingsTabs`, `sidebarHeaderActionsSlot`,
  `sidebarFooterSlot`, `settingsHeaderSlot`, `hideSetupWizard`.
- `src/App.tsx` / `src/main.tsx` — MonoHarness local app shell only
  (provider wiring, layout, setup gate, Ctrl+K).
- `src/api/` — typed HTTP/SSE client (`client.ts`, same-origin + `X-Mono-CSRF`
  from `<meta name="mono-csrf">` or `/api/status`), types, and the
  `VITE_MOCK_API=1` mock fallback.
- `src/i18n/` — `en` (default) / `id` dictionaries; Auto follows the browser.
- `src/store.ts` — zustand app state; talks to the backend only through the
  injected `MonoApiClient`.

Artifact HTML previews run in `<iframe sandbox="allow-scripts">` (opaque
origin, `referrerpolicy="no-referrer"`).
