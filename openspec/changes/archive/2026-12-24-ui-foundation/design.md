# Design

`web/DESIGN.md` is the source for values. This file records choices only.

- **Monochrome with ink as the accent.** The brand has no accent colour. Selection, primary action and focus use ink; colour appears only for success, warning, failure and diffs.
- **Border or shadow, never both.** Surfaces in the page have a border. Things above the page have a shadow and a hairline.
- **Sidebar groups by need, then time.** A separate approvals page asks people to go and look. A group that appears only when something waits tells them.
- **A row shows one state**, by priority: waiting, working, new reply. It carries text for screen readers, not colour alone.
- **Handoffs between assistants** are steps in the turn that caused them; the full log lives in Settings, Advanced.
- **Three widths**: below 768 px the list and panel are full-screen layers; from 768 px the list is fixed; from 1200 px the panel sits beside the chat, below that it covers it.
- **Plugin places**: see the table in `web/DESIGN.md`. At most four plugin views show in the sidebar; the rest are under More, in manifest order. No plugin is named in shell code.

## Code font

JetBrains Mono (OFL-1.1), one variable `woff2` for Latin and Latin Extended, bundled beside Figtree. The brand kit holds only Figtree, so this is a new choice: it has clear `0/O` and `1/l/I`, and its height matches Figtree at 13 px. Without a bundled face some systems fall back to a Courier look. Ligatures are off, because code must show the characters that are in the file.

## Parity: where every function lives

Nothing below may disappear without a line in the last table.

| Function today | New place | Change |
|---|---|---|
| New chat, open chat | sidebar | foundation |
| Search, commands, plugin commands | Search (Ctrl or Cmd K) | foundation |
| Slash commands | composer, `/` at the start | composer |
| Pin, rename, delete, fork a chat | row menu and chat title menu | foundation |
| Delete with or without the chat's files | delete dialog | foundation |
| Fork from a message | message menu | turn |
| Share or copy a chat, one message or all; copy link | title menu and message menu, same dialog | turn |
| Import a conversation (`/api/sessions/import`) | API only, as today; no screen exists | none |
| Edit a user message, regenerate, compare two answers | actions under the message | turn |
| Copy, rating | actions under the answer | turn |
| Dictation | composer, when the browser supports it | composer |
| Attach, drop, paste, retry a failed upload | add menu and composer | composer |
| Add an artifact or file from a plugin | add menu (`composer_actions`) | composer |
| Working folder | add menu, chip in the composer | work |
| Model, thinking level | model button in the composer | composer |
| Permission mode | permission button in the composer | composer |
| Stop, jump to latest | composer, above the composer | composer, turn |
| Approve, deny, more pending approvals | request attached to the composer; "Waiting for you" group | turn, foundation |
| Questions from the assistant, dismiss | same place as approvals | turn |
| Thinking, steps, tool details, sources | one line per turn, opened on request | turn |
| Diagrams, math, tables, code with copy | inside the answer | turn |
| File viewers: image, PDF, DOCX, PPTX, spreadsheet, CSV, 3D, Markdown, HTML, code; download | side panel, same viewers | foundation |
| Artifacts and files of a plugin, with their own pins | side panel tabs (`chat_panels`) | foundation |
| Plugin sidebar views, status items, message parts | table in `web/DESIGN.md` | foundation |
| Assistant: name, photo, bio, instructions, model, timezone, delete | assistant form | foundation |
| Memory, reset an assistant | Settings, the assistant's page | settings |
| Schedules and promises | Scheduled page | work |
| Handoffs between assistants | step in the turn; full log in Settings, Advanced | turn, settings |
| Accounts, keys, models, custom server | Settings, Models | settings |
| Plugins: find, install, set up, pair, start, stop, remove, visibility | Settings, Plugins | settings |
| Skills: own, learned, from plugins; import `.md`, promote | Settings, Plugins | settings |
| Permissions, access roles, people | Settings | settings |
| Status, usage, logs, updates, metrics | Settings, Advanced | settings |
| Language, theme | account menu, Settings, first screens (language) | foundation, onboarding |
| Desktop notifications | offer in the conversation, Settings | work |
| Shortcuts: Ctrl or Cmd K, Ctrl or Cmd Shift comma, Enter, Shift Enter, Escape | same keys; list in Settings, General | foundation |
| Sign in, sign out | first screen, account menu | onboarding |
| Lost connection | notice above the composer | foundation |
| Host app slots (`headerActionsSlot`, `footerSlot`, settings header) | same props | foundation |

| Removed | Reason |
|---|---|
| Welcome tour | It explained the app before use; the first reply shows it |
| Theme step in setup | It follows the system and is in the account menu |
| Approvals drawer and header bell | Requests appear where the work waits; schedules have a page |
| Permanent status line at the bottom | Shown only when the connection is lost |
| Resizing the sidebar and its icon rail | One width that fits the titles; hidden, the list takes no space |
| Assistant tree with one New chat button each | One list with a filter; the assistant is chosen in the header of a new chat |
