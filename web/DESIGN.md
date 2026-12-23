# Mono WebUI design system

One conversation, one quiet line of work, and the truth when it matters. The interface uses the
Mono Brand Kit: warm monochrome, Figtree, Swiss structure. This file holds the rules and the
values. Behaviour is specified in `openspec/specs/`.

## 1. Principles

1. **The answer is the page.** Work collapses to one muted line. Raw output is two clicks away.
2. **Say only what is known.** Labels come from action kind, arguments, exit code and counts. The
   shell never guesses what a command means. The model's words are marked as the model's.
3. **Show what needs the person first.** Something waiting for an answer rises to the top of the list.
4. **No control that leads nowhere.** Absent beats disabled; disabled always says why.
5. **Every failure has a next step.** One cause, one main action, details on request.
6. **Extensions are equal.** The shell renders surfaces and types, and names no plugin.

Words that never reach the page: soul, valve, waist, taint, runtime, capability ids, configuration
keys, wire format names. Advanced settings are the only exception.

## 2. Tokens

Values live in `src/index.css`. Components use semantic classes, never raw hex.

| Role | Light | Dark | Use |
|---|---|---|---|
| canvas | `#faf9f6` | `#131312` | page |
| sidebar, sunk | `#f1efe9` | `#191918`, `#1a1a19` | list, user message, code |
| surface | `#ffffff` | `#1f1f1d` | cards, menus, composer |
| hover, selected | `#e9e6de` | `#292926` | rows and quiet buttons |
| fg | `#111111` | `#faf9f6` | text, primary action, focus |
| fg-2 | `#41413e` | `#d3d0c7` | secondary text, icons |
| muted-fg | `#67655e` | `#a19e95` | finished work, hints (4.5:1 on every surface) |
| border | `#e1ded5` | `#2d2d2a` | dividers, cards |
| border-strong | `#bbb8b0` | `#4a4a46` | secondary buttons |
| control | `#85827a` | `#7d7b73` | inputs, composer, switch off (3:1) |
| ok, warn, err | `#2f6b4f` `#7a5d10` `#9b3a32` | `#86bd9f` `#d9b45b` `#e5958b` | meaning only |
| diff add, remove | `#e4eee6` `#f5e5e2` | `#1d2a22` `#33211f` | diff lines, always with + or − |

Ink is the accent. There is no brand colour, no gradient outside the brand symbol, and no blur.

**Type** (Figtree 400, 500, 600; JetBrains Mono for code only, both bundled):

| Size/line | Use |
|---|---|
| 28/36, 500 | first screen, empty chat |
| 22/28, 600 | settings page title |
| 15/25 | conversation |
| 15/22, 600 | card title |
| 14/20 | interface |
| 13/18–20 | help text, code |
| 12/16, 500 | list group labels; the smallest size |

Reading width is 68 characters; the conversation column is 736 px. Sentence case everywhere.
Times and counts use tabular figures.

**Space**: 4, 8, 12, 16, 24, 32, 48. **Radius**: 6 for controls and rows, 10 for cards and menus,
14 for the composer and user message. Full circles only for avatars, dots and switches.

**Elevation**: things in the page have a border; things above the page have a shadow and a hairline.
Cards are never nested.

**Motion**: calm, and it answers at once. Three springs, as CSS variables in `index.css`; no component has
a duration of its own.

| Spring | For |
|---|---|
| `--snappy` | press, switch, tabs, colour, icons that change |
| `--smooth` | menus, disclosures, cards, status, a sent message |
| `--sheet` | panels, dialogs, sheets, things that change their place |

- Things come from their source: a menu from its button, a request out of the message field, a panel from
  its edge. A scale starts at 0.96 or more.
- What opens has a `mono-*` class and stays with `useStay` until it has left. Both ways are transitions, so
  a second press turns the movement round. Focus goes back at once; what leaves is `inert`.
- Move with `translate`, `scale` and `opacity`. Only disclosures change their height (`Reveal`, `details`).
- On a phone a dialog is a sheet: drag it down to close it. The chat list opens with a swipe from beside
  the left edge. Both follow the finger and go on with its speed.
- The working symbol is the only loop. A placeholder shows only after 200 ms.
- With reduced motion nothing moves; what opens and closes fades shortly.

**Icons**: Lucide, 16 px, 1.75 stroke. An icon stands alone only for add, send, stop, close, copy,
menu, panel, dictate, retry, rating and more; each has an accessible name and tooltip.

## 3. Layout

| Width | Chat list | Side panel |
|---|---|---|
| < 768 | full-screen layer | full-screen layer |
| 768–1199 | fixed, 264 px | covers the chat |
| ≥ 1200 | fixed, 264 px, can hide | beside the chat, up to 680 px |

- **Chat list**: New chat, Search, Scheduled (once something is scheduled), plugin views, then
  Waiting for you, Pinned, Today, Last 7 days, Older. One state per row: waiting, working or new reply.
- **Assistants** show only when there are two or more.
- **Pages**: chat, Scheduled, Settings. Everything else is a panel, a popover or a step.
- **Dialogs** are for deleting and for sharing. Nothing else interrupts.

### Where extensions appear

| Surface | Place |
|---|---|
| `sidebar_views` | under Search, at most four, then More |
| `chat_panels` | tabs in the side panel |
| `message_parts` | inside a turn, at their position |
| `composer_actions` | the add menu; a context it sets is a chip in the composer |
| `commands` | Search |
| `status_bar` | chat header, short text |
| `settings_sections` | the plugin's page in Settings |

## 4. Components

**Turn.** Narration is normal prose. A finished segment reads "Read 3 files, 1 search". The active
line is symbol, activity, seconds. The end of the turn is the answer, then changed files, then
actions. A recovered failure is muted; red belongs to an opened failed step and a failed turn.

**Approval.** Joined to the top of the composer. Host-written title, exact subject in a code block and
never cut, the model's reason as a quote, then **Allow once** and **Don't allow**. No automatic focus.
Typing an answer instead denies the request and passes the text on.

**Composer.** One box: text above; add, permission in words, model, dictate and send below. Plan, queued
messages and requests attach to its top edge. Stop replaces send in place. The model button adds the
thinking level only when it differs from the default.

**Failure card.** Bordered, neutral surface, small red icon, one title, one sentence, one main action.
Stopping is not a failure and has no card.

**Settings row.** Name and one line of help on the left, control on the right; stacked on phones.
Switches save at once and return to the value in force when saving fails.

**Buttons.** Primary (ink), secondary (border), quiet (hover only). One primary per view. Verbs name the
result: "Update key", not "Submit".

## 5. Writing

- Plain words, short sentences, no exclamation marks, no apology. Say what happened and what to do.
- "Didn't work", not "Failed". "Stopped", not "Cancelled". "Key", not "credentials".
- English and Indonesian ship together, and layouts are checked in both.
- Dates, numbers and lists use `Intl`.

## 6. Accessibility

WCAG 2.2 AA is the minimum. Text 4.5:1; controls, focus and state marks 3:1. State always has text or
shape besides colour. Targets are at least 24 px, and 40 px on touch. The first focus stop is a skip
link to the message field. Layers trap focus, close with Escape and return focus. One polite live region
announces activity, requests and finished answers, never seconds or single tokens.

## 7. Before merging

- [ ] 390, 1024 and 1440 px; light and dark; English and Indonesian
- [ ] Keyboard only, 200 % zoom, reduced motion, axe with menus open
- [ ] Live view equals the view after a reload
- [ ] Long names, empty lists, 500 chats, slow and failed requests
- [ ] No internal word, id or raw error on the page
