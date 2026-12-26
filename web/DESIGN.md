# MonoHarness interface

A messenger for assistants: each one is a contact, a channel is a group, and what somebody needs to
decide stands where they write. Soft shapes, one quiet background, and colour that says who is
speaking. This file holds the rules and the values. Behaviour is specified in `openspec/specs/`.

MonoHarness is the application; Mono is the name of the first assistant. The two are never mixed up.

## 1. Principles

1. **The answer is the page.** Work collapses to one muted line. Raw output is two clicks away.
2. **Say only what is known.** Labels come from action kind, arguments, exit code and counts. The
   shell never guesses what a command means. The model's words are marked as the model's.
3. **Show what needs the person first.** "Needs you" stands above the list, whichever chat it comes from.
4. **No control that leads nowhere.** Absent beats disabled; disabled always says why.
5. **Every failure has a next step.** One cause, one main action, details on request.
6. **Extensions are equal.** The shell renders surfaces and types, and names no plugin.
7. **The harness steers itself.** Who answers, when to stop and what to forget is not a control. A
   person decides about results, money and risk.
8. **Everything a button does, an assistant can do too.** It suggests the change on a card, from → to; the
   person applies it and can undo it.
9. **One conversation for each assistant.** There is no "new chat"; the harness keeps the context tidy.

Words that never reach the page: soul, place, valve, waist, taint, runtime, capability ids, configuration
keys, wire format names. Advanced settings are the only exception.

## 2. Tokens

Values live in `src/kit/styles.css`. Components use semantic classes, never raw hex.

| Role | Light | Dark | Use |
|---|---|---|---|
| sidebar | `#efeeea` | `#000000` | the window behind everything |
| canvas | `#ffffff` | `#1c1c1f` | the chat, the panel, pages: rounded sheets on the window |
| surface | `#ffffff` | `#29292d` | menus, dialogs |
| surface-2 | `#f1f0ec` | `#29292d` | bubbles, groups of rows, the message field, code |
| hover, selected | `#e6e5df` | `#36363b` | rows and quiet buttons |
| fg | `#161616` | `#f7f6f3` | text, focus |
| fg-2 | `#3b3b39` | `#d8d7d4` | secondary text, icons |
| muted-fg | `#64635f` | `#a6a5ac` | finished work, hints (4.5:1 on every surface) |
| border, border-strong | `#e6e5df` `#b9b8b0` | `#333338` `#55555c` | dividers, outlined buttons |
| control | `#85837b` | `#85858d` | inputs, switch off (3:1) |
| accent | `#232322` | `#f0efeb` | the main button |
| ok, warn, err | `#14703a` `#7d5300` `#b8341d` | `#4cc97d` `#ffb020` `#ff8b7a` | meaning only |
| diff add, remove | `#e0f1e5` `#fae5e0` | `#17301f` `#3b201c` | diff lines, always with + or − |

**The colour of an assistant** (`--who`, set by `lib/look.ts`) is on its picture, its chosen row, the
person's messages to it and the send button. Nothing else is coloured. A channel has no colour of its
own. White text on each of the eight colours has at least 4.5:1.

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

Reading width is 68 characters; the conversation column is 752 px. Sentence case everywhere.
Times and counts use tabular figures.

**Space**: 4, 8, 12, 16, 24, 32, 48. **Radius**: 12 for controls and rows, 18 for menus and bubbles, 20 for
groups, 26 for the message field and the sheets of the window. A picture is a square with a radius of
32%; only dots, switches and the send button are round.

**Elevation**: things in the page are told apart by their surface, without a border; things above
the page have a shadow. Cards are never nested.

**Motion**: calm, and it answers at once. Three springs, as CSS variables in `styles.css`; no component has
a duration of its own.

| Spring | For |
|---|---|
| `--snappy` | press, switch, tabs, colour, icons that change |
| `--smooth` | menus, disclosures, cards, status, a sent message |
| `--sheet` | panels, dialogs, sheets, things that change their place |

- Five kinds of movement, the same everywhere: something **changes** in place, **arrives** (a message, a
  row), **opens** (a menu, a disclosure), comes **from the side** (a panel), or two things **swap** (a
  conversation, a tab). A conversation changes as one piece: list, header, messages and panel together.
- What comes with a movement also leaves with it.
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
| 768–1199 | 312 px, can be dragged | covers the chat |
| ≥ 1200 | 312 px, can be dragged or hidden | beside the chat, can be dragged |

- **Chat list**: search and +, what was finished meanwhile, Needs you, Pinned, Assistants, Channels,
  Between assistants, Other chats. A row has a picture, a name, the last message and the time; one state
  in place of the message: waiting, writing, or cannot answer.
- **Below the list**: Scheduled, Plugins, what plugins bring, Settings.
- **Side panel**: Tasks, Files and Profile of the open conversation, then the panels of plugins. The
  profile holds the character, the model, thinking, approvals, use and plugins of an assistant, or the
  members of a channel and when they speak.
- **Pages**: chat, Scheduled, Settings. Everything else is a panel, a popover or a step.
- **Dialogs** are for creating, deleting and sharing. Nothing else interrupts.

### Where extensions appear

| Surface | Place |
|---|---|
| `sidebar_views` | below the list, at most four, then More |
| `chat_panels` | tabs in the side panel; with `under = "files"` inside the File tab |
| `message_parts` | inside a turn, at their position |
| `composer_actions` | the add menu; a context it sets is a chip in the composer |
| `commands` | Search |
| `status_bar` | chat header, short text |
| `settings_sections` | the plugin's page in Settings |

## 4. Components

**Message.** The person's stands right in the colour of the assistant, an answer left on a quiet surface.
In a channel the name and picture stand above the first of several messages in a row. What an answer shows
(a file, a page, a diagram) has the full width. Actions appear on hover, and always under the last one.

**Notes under a message.** Whom it was for and why, with other names to choose while it is not clear; what
an assistant asked another one and what that cost; what was remembered, with Forget.

**Suggested change.** A card with one line for each thing: name, old value, arrow, new value. Apply and
Cancel, then Undo. What cannot be undone says so before.

**Turn.** Narration is normal prose. A finished segment reads "Read 3 files, 1 search". The active
line is symbol, activity, seconds. The end of the turn is the answer, then changed files, then
actions. A recovered failure is muted; red belongs to an opened failed step and a failed turn.

**Approval.** Joined to the top of the composer. Host-written title, exact subject in a code block and
never cut, the model's reason as a quote, then **Allow once** and **Don't allow**. No automatic focus.
Typing an answer instead denies the request and passes the text on.

**Composer.** One line that grows: add, text, emoji, dictate or send. The model and approvals are not here,
they belong to the assistant. `@` names an assistant or a plugin, `/` a command, `:` an emoji. The plan,
queued messages, requests, use close to its limit and an assistant in trouble attach to its top edge. Stop
replaces send in place.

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
