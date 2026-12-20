# Proposal: Web waiting status, concierge tooltip, inherited model label

## Why

Three WebUI polish defects were reported against the current web chat:

1. While a turn waits on the model, the waiting/streaming indication is too
   subtle to notice: small muted headline, tiny loader dots, and any live
   reasoning arriving on the existing UI channel stays collapsed behind a
   closed disclosure.
2. The concierge sidebar footer renders its long descriptive hint as a cramped
   monospace chip that wraps to several squeezed lines instead of a readable
   tooltip.
3. The composer model picker ignores the effective model reported by the
   native `/api/providers` response (`current.model`): it displays "Auto"
   even when the effective model is known, and the store auto-selects the
   first listed model as an explicit override, defeating inheritance.

## What Changes

- Strengthen the waiting status in `ThinkingTimeline`: larger, clearly
  animated continuum loader; headline in foreground weight while running; a
  screen-reader status announcement of the current phase (thinking /
  searching / tool) without the ticking seconds; auto-open the reasoning
  disclosure while reasoning text streams in on the existing channel;
  reduced-motion users get a static loader and no expand animation.
- Present long sidebar footer hints as a proper tooltip (sans text, bounded
  width, shadow, shown on hover and keyboard focus, described via
  `aria-describedby`), keep short hints (keyboard shortcuts) as `kbd` chips,
  and shorten the concierge hint copy in English and Indonesian while keeping
  the confirmation information.
- Show the inherited effective model in the composer model picker: surface
  `current.model` as `current_model` on the current provider, display it as
  the empty-value (inherit) option label/logo (e.g. Meta), and stop
  auto-picking the first model in the store. An explicit user selection
  still wins and is still sent as the model override; inheriting sends no
  model override, exactly as today.

## Non-goals

- No new provider reasoning channel: provider reasoning deltas are not folded
  today, and this change does not publish raw provider reasoning or widen any
  event scope. The existing `reasoning` chat event channel (already aimed at
  the UI) is preserved and merely presented better.
- No backend, gateway, or provider changes. No draft-preview eligibility
  changes.
- No changes to cancel/error/scroll mechanics, which already clear the
  pending state, surface inline errors, and stick to bottom only while the
  reader is following the thread.

## Impact

- `web/src/kit/ThinkingTimeline.tsx`, `web/src/kit/MultiBotSidebar.tsx`,
  `web/src/kit/ChatCanvas.tsx`, `web/src/kit/ProviderBrand.tsx`,
  `web/src/store.ts`, `web/src/api/client.ts`, `web/src/api/types.ts`,
  `web/src/i18n/en.ts`, `web/src/i18n/id.ts`.
- Consumers embedding the kit (e.g. MonoSaaS vendoring) pick this up by
  re-vendoring at their own pace; the picker behaviour matches the already
  verified live integration there.
