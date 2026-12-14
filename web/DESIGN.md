# MonoHarness WebUI — Design System

> Reference ergonomics: Claude.ai-grade density and accessibility rigor.
> Visual identity: the official **Mono Brand Kit** (Paper / Ivory / Silver /
> Graphite / Carbon, bundled Figtree, official MonoHarness SVGs). We borrow
> Claude.ai's proportions and keyboard discipline — never its brand, fonts,
> or off-palette color.

## 1. Context & Goals

- **Product**: local-first, single-owner WebUI for MonoHarness (multi-bot
  chat, Valve approvals, scoped settings, plugin UI). Serif-free, calm,
  editorial. Every surface must feel instant: typing never re-renders the
  sidebar or thread; heavy overlays load lazily.
- **Audience**: one technical-but-not-necessarily-technical owner. Settings
  explain themselves in plain language (Lightbulb guides, EN/ID).
- **Goals**: (a) 100% TUI feature parity, (b) WCAG 2.2 AA on every
  interactive surface, (c) zero visual slop — warm monochrome only, no
  neon/purple gradients, no raw hex in components.

## 2. Design Tokens & Foundations

Tokens live in `src/index.css` (`:root` / `.dark` + `@theme inline`) and are
mirrored for TS consumers in `src/kit/tokens.ts` (`BRAND`, `GOLDEN`).
Components use **semantic token classes only** (`bg-canvas`, `text-fg`,
`border-border`, `bg-terra`); raw hex in components is a review failure.

| Token | Light | Dark | Use |
|---|---|---|---|
| `--paper` / canvas | `#FAF9F6` | `#111111` | app background |
| `--ivory` / sidebar | `#E7E5DD` | `#1A1A19` | sidebar, selection |
| `--silver` / border-strong | `#BBB8B0` | `#41413E` | strong borders, dividers |
| `--graphite` / fg-2 | `#41413E` | `#D8D5CC` | secondary text |
| `--carbon` / fg | `#111111` | `#FAF9F6` | primary text, scrims (`bg-carbon/40`) |
| `--surface` / `--surface-2` | `#FFFFFF` / `#F1EFE8` | `#1A1A19` / `#222220` | cards, pills, hovers |
| `--muted-fg` | `#6F6D66` | `#A8A59C` | tertiary text (≥4.5:1 on canvas) |
| `--ok` / `--warn` / `--err` | `#2F6B4F` / `#8A6D1D` / `#9B3A32` | lightened equivalents | status only |
| `--terra` | `#B06A4A` | same | Continuum loader accent dot only |

- **Typography**: Figtree (bundled variable font, `font-display: swap`).
  Scale — xs 13px, sm 14px/20px (base UI), base 15px (chat prose), lg 16px,
  xl 20px (headings). Body default is 14/20. Reading column: `max-w-3xl`
  (768px ≈ sidebar 288px × φ²); markdown line-height 1.618.
- **Radius**: controls 6px (`rounded-sm`) / 7px (`rounded-md`) / 8px
  (`rounded-lg`); cards 12px; sheets/modals 16px+; pills fully round.
- **Hairlines**: 1px `border-border` rings everywhere; `border-strong` for
  emphasized edges. No drop-shadow soup — one soft shadow on the composer.
- **Motion**: springs via `motion/react` (`springSoft`/`springSnappy` in
  `kit/motion.ts`); animations animate **transform/opacity only** (GPU).
  Press feedback is 60ms (`--duration-press`, `.btn-press`). Scrims are
  flat semi-opaque Carbon (`bg-carbon/40`) — never `backdrop-blur`.
  `prefers-reduced-motion` disables loops (global CSS + `motion-reduce:`).
- **Brand assets**: official SVGs in `public/brand/` only. Flat symbol
  below 32px, gradient lockup ≥96px wide. Never retype the wordmark with
  text next to the lockup.
- **Layout**: golden-ratio spacing scale 4·8·13·21·34·55 (see `GOLDEN`).

## 3. Component Rules

All reusable components live in `src/kit/` and talk to the backend only
through the injected `MonoApiClient`. Each component defines anatomy,
variants, and all states: default / hover / focus-visible / active /
disabled / loading / error / empty.

### Buttons & controls (`kit/ui/*`)
- Variants: `default` (Carbon), `secondary`, `outline`, `ghost`,
  `destructive`; sizes `xs`–`icon`. Every button is reachable by keyboard,
  shows the 2px focus ring, and gives 60ms press feedback.
- Inputs/selects: 1px border, `focus-visible:border-ring` + global ring,
  visible label (never placeholder-only), helper text under the field.
- Toggles/switches expose `role="switch"` + `aria-checked`; segmented
  controls use `radiogroup`/`aria-pressed`.

### Navigation & sidebar (`MultiBotSidebar`)
- Anatomy: header (toggle + lockup) → airy nav stack (New, Search,
  Artifacts, Plugins + contributed views, Approvals, Delegations) → bot
  tree (avatar, name, `...` overflow on hover/focus) → owner profile bar.
- Overflow menus appear on hover **and** keyboard focus-within; destructive
  actions (Delete bot/chat) require an inline confirm step.
- Collapsed rail (64px): icon-only buttons with `aria-label` + `title`.

### Chat (`ChatCanvas`, `ThinkingTimeline`)
- Ultra-minimal top bar: session title + `...` menu left; side-panel
  toggle right. User messages: right-aligned soft pills. Assistant prose:
  full-width editorial column (`max-w-3xl`).
- Live thinking: one-line status with ticking elapsed + Continuum 3-node
  loader; click expands reasoning/tool calls; completion collapses to a
  quiet `Thought for Ns ›` disclosure. Source domains render as quiet
  pills; message toolbar is Copy / Regenerate / relative time.
- Composer: `+` popover (Upload `Ctrl+U`, Your artifacts, Plugins with
  attention badge + per-plugin toggles); model/effort selectors sit quietly
  under the pill. Drag/paste attach with visible pending chips.

### Modals & drawers (`Modal`, `Drawers`)
- **All modals portal to `document.body`** (`ReactDOM.createPortal`) —
  never rendered inside the 288px sidebar. `Esc` closes; scrim click
  closes; focus moves into the dialog and returns on close.
- Drawers slide from the right (approvals, delegations) with the same
  scrim + `role="dialog"` contract.

### Settings (`ScopedSettings`, `kit/settings/*`)
- Exact TUI scopes/tabs: Global (Appearance, Model, Providers, Plugins,
  Runtime), per-bot (Soul & Brain, Model, Valve, RBAC, Plugins).
- Every tab opens with a **Lightbulb** plain-language guide (EN/ID) plus a
  1-line hint per field. Live search filters schema rows; advanced rows
  hide behind **Show advanced**.
- `SchemaForm` renders every `GET /api/config/schema` descriptor (bool,
  enum, number, text, path, list, map, secret) with description, tier,
  Live/Restart badge, Default/Inherited badges, and a dirty Save/Discard
  bar. `RbacMatrix`, `RuntimeHub`, `ResetModal` follow the same rules.

### Plugin surfaces (`PluginWebviewHost`, contributions)
- Plugin webviews: `<iframe sandbox="allow-scripts">` (opaque origin),
  theme pushed via `postMessage`, `mono:invoke` bridged to the gateway.
  Never `allow-same-origin`. Host chrome (title, close) is Mono-owned.

### Responsive & overflow
- `<sm`: sidebar becomes an overlay drawer; modal becomes a bottom sheet.
- Long titles truncate with `title` attr; lists scroll internally
  (`thin-scroll`); empty states are one calm sentence + one action.

## 4. WCAG 2.2 AA Accessibility Acceptance Criteria

- **Perceivable**: text contrast ≥ 4.5:1 (large ≥ 3:1) in both themes;
  status never conveyed by color alone (dot + text label).
- **Operable**: full keyboard paths (Tab order matches visual order,
  `Ctrl+K` palette, `Ctrl+Shift+,` settings, `Ctrl+U` upload, arrows +
  Enter in the palette); visible 2px `:focus-visible` ring on every
  interactive element; targets ≥ 24×24px (AA), icon buttons 32px+.
- **Understandable**: every control has an accessible name (`aria-label`
  on icon buttons, `<label>` on fields); errors are text, linked to the
  field (`aria-describedby`); language toggles announce `EN`/`ID`.
- **Robust**: semantic landmarks (`nav`, `main`, `aside`), `role="dialog"`,
  `aria-modal`, `aria-expanded`, `aria-selected`, `role="tablist"` where
  applicable; live regions for streaming status and toasts.
- **Motion**: `prefers-reduced-motion` honored globally; no content
  flashes faster than 3×/second; auto-advancing tour pauses on focus.

## 5. Content & Tone Standards

- English first, Indonesian second — **every** string ships in both
  `i18n/en.ts` and `i18n/id.ts` (default English). No language/scenario
  hardcoding in logic.
- Plain words over jargon; when jargon is unavoidable, the Lightbulb
  guide explains it in one sentence. Sentence case. Numbers say what
  they mean ("Thought for 7s", "just now").
- Errors state the problem and the next step. Confirmations name the
  irreversible part (hard forget).

## 6. Anti-Patterns

- Raw hex / one-off colors in components; purple/neon AI gradients;
  `backdrop-blur` scrims; `allow-same-origin` plugin frames.
- Icon-only buttons without `aria-label`; placeholder-only labels.
- Whole-store subscriptions in hot components (use granular selectors +
  `React.memo` rows); animating width/height/layout properties.
- Modals rendered inside layout containers (always portal to `body`).
- Always-visible destructive icon clusters (use hover/focus `...` menus
  with confirm).
- Headless settings without explanations; schema rows silently dropped.

## 7. QA Checklist

- [ ] Keyboard-only pass: sidebar → chat → composer → palette → settings;
  focus ring visible at every stop; Esc closes every overlay.
- [ ] Contrast spot-checks: muted text, badges, focus ring in light+dark.
- [ ] Reduced-motion: tour, loader, and springs calm down; nothing jumps.
- [ ] 200% zoom / 320px width: no clipped controls, modal becomes sheet.
- [ ] Screen-reader names: every icon button labeled; dialogs announce.
- [ ] Performance: typing shows zero sidebar/thread re-renders (memoized
  rows); initial chunk has no >500 kB app chunk (`npm run build`).
- [ ] `npm run typecheck && npm run lint && npm run test` green.
