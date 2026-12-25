# Change: One visual system and a chat list that shows what needs you

## Why

- The sidebar spends its best space on Plugins, Approvals and Handoffs, which are empty most of the time, and nests chats one level inside an assistant tree even when there is one assistant.
- "MonoHarness", "Default" and "Service online · v0.1.0" are product internals shown on every screen.
- The side-panel button does nothing when no plugin contributes a panel.
- Search blurs the page behind it, which the design rules forbid. Radii, borders and shadows differ between cards, menus and dialogs.
- Three type sizes below 13 px are in use in dialogs and the wizard.

## What Changes

- **Tokens**: neutral roles, type scale, spacing, radius, elevation and motion as defined in `web/DESIGN.md`. Existing semantic class names stay; `--terra` and the golden-ratio scale go.
- **Primitives** in `kit/ui`: Button, IconButton, Field, Switch, Segmented, Popover, Dialog, List row, Tabs. Each has one look and all states. Overlays use the installed Radix parts.
- **Sidebar**: New chat, Search, plugin views, then chats: Waiting for you, Pinned, Today, Last 7 days, Older. Each row shows at most one state: working, new reply or waiting.
- **Assistants** appear only when there are two or more, as a filter above the list and a choice in a new chat.
- **Account row** opens Settings. Connection state appears only when the connection is lost.
- **One side panel** with tabs. `right_panels` merges into `chat_panels`. The button is absent when there is nothing to open.
- Conversation, settings section and open panel are in the URL.

**BREAKING**: manifest surface `right_panels` is removed; use `chat_panels`. No official plugin uses it. Kit exports `Sidebar` props `headerActionsSlot` and `footerSlot` stay; `BotIdenticon`, `GOLDEN`, `DelegationsDrawer` and `BrandSymbolForTheme` are removed.

## Impact

- `MultiBotSidebar.tsx` (1,065) becomes `Sidebar.tsx`, `ChatRow.tsx` and `AssistantForm.tsx`; `Drawers.tsx` is deleted once `ui-turn` lands; `SchedulesMenu.tsx` moves to `ui-work`.
- Expected size: about −1,700 +1,050 lines.
- MonoSaaS imports `Sidebar`, `BrandLockup`, `BrandSymbol`, `QuickSearch`, `Toasts` and `DelegationsDrawer`; only the last one goes away.
