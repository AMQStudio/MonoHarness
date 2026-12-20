# Tasks

- [x] ThinkingTimeline: stronger loader + foreground running headline,
      screen-reader phase status without seconds, auto-open live reasoning
      while running, reduced-motion expand.
- [x] MultiBotSidebar FooterButton: long hints become an accessible tooltip
      bubble; short shortcut hints stay `kbd` chips.
- [x] i18n: shorten concierge hint in EN and ID, keeping confirmation wording.
- [x] Model picker: `current_model` in types/client, remove store auto-pick,
      `inheritedModel` through ChatCanvas into ModelSelect (empty value stays
      override-free; explicit selection still wins).
- [x] Deterministic web tests: running timeline visible + live reasoning
      auto-open; tooltip presentation for long hint; inherited model label
      and no auto-pick on loadProviders.
- [x] Browser evidence with the mock API: waiting state during a turn,
      tooltip hover/focus, picker showing the inherited model.
- [x] Gates: `npm run typecheck`, `npm run test`, `npm run lint` in `web/`.
