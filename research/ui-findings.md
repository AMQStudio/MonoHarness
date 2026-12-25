# Mono WebUI: findings and direction

2026-12-23. Tested on a debug build of `f55a9269` with an empty home, one plugin installed, a scripted
provider, and two short prompts on a live model.

Image folders, all under `/home/muqsith/Projects/Mono/research/ui-redesign-2026-12-23/`:

- `current/`: the product today
- `shots/`: the proposed design (44 final screenshots); `iterations/`: two earlier rounds
- `reference/`: ChatGPT and Claude, sidebar cropped out
- `prototype/index.html`: the working prototype (`?s=running&theme=dark&lang=id`)

## 1. Broken or dead, ranked by harm

Each was reproduced on the real binary. "Cause" is given only where the code confirmed it.

### 1.1 Approval hides what will run (safety)

1. Let the model request a held command `rm -rf build` with the reason "May I clean up?".
2. The bar shows only "May I clean up?" with Approve and Deny.

The command is in the Approvals drawer under "Technical details". A model can describe an action wrongly
and the owner has no sign of it. `current/70-approve-prompt.png`, `current/71-approvals-drawer.png`

### 1.2 Approved and denied actions leave no record (safety)

1. Approve `python3 missing.py; exit 2`.
2. Open the activity list after the turn.

The command is not listed; only a later file read is. A denied action says "Denied" without naming it.
`current/73-failed-expanded.png`, `current/75-denied.png`

### 1.3 First run cannot be completed

1. Start with an empty home, create the account, go through the tour.
2. Open "Choose AI provider": the list is empty.
3. Paste a key and press **Save & start**: "Saved" appears and the wizard restarts at step 1.

The key is dropped. Only "Skip for now" leaves the loop. Cause: the list reads `GET /api/providers`
(configured providers) instead of the presets. `current/06-setup-provider-open.png`,
`current/07-setup-save.png`

### 1.4 First provider answers 500 although it was saved

1. On a fresh install, add any provider in Settings, or enable its first model.
2. The answer is `500`: "registry saved but provider rebuild failed: … no model alias selected".

The provider is there after a reload. Seen with a preset and with a custom endpoint.

### 1.5 Health says "pass" while nothing can answer

After 1.4, `/api/doctor` passes every check and setup status reports a configured provider, but no model
is selected. The next message fails.

### 1.6 Stop looks like a crash, then loses the turn

1. Press Stop during a reply: a red "Provider error. Something went wrong. Please retry."
2. Reload: only the user's message is left.

`current/51-stop-before.png`, `current/52-stop-after.png`

### 1.7 Replies do not stream

1. Use a model without declared reasoning support: the provider receives `stream: false`.
2. The whole reply appears at once.

Cause: `gateway/src/provider.rs` offers a draft preview only when the model reasons or an effort is set.
The live **reasoning** model also showed its text in one block: 184 to 2,087 characters at about 11 s, after
7.5 s of "Waiting for the provider". That second cause is **not found yet**. `current/20-live-*.png`

### 1.8 Approval duplicates the turn

After approving, the first message stays on "Awaiting approval · 9s" and a second message repeats the same
text below it. `current/13-write-approved0.png`

### 1.9 Reload loses work

The "Worked for" line and the changed-files card disappear after a reload.
`current/13-write-after.png`

### 1.10 Smaller defects

| # | Reproduce | Result | Image |
|---|---|---|---|
| a | Send a message, look below the composer | Two status lines with different timers; the composer jumps when one goes | `20-live-0` |
| b | Open the model menu with a model selected | "No models yet. Add aliases to the model registry" | `40-model-menu` |
| c | Open the thinking menu at 1440 × 900 | Last level cut off; levels offered for a model that declares none | `41-effort-menu` |
| d | Block notifications in the browser, open Settings | Switch is on, text says permission denied | `43-settings` |
| e | Press the side-panel button on a new chat | Nothing visible happened in this setup | `35-panel` |
| f | Open the address without the boot link | Normal account form, no hint that the link is needed | `01-arrival-no-link` |
| g | Open Plugins | Search field says "Search assistants and chats" | `32-plugins` |
| h | First chat with the live provider | Title request fails with 400/422 on `reasoning`; only the log shows it | none |
| i | Tab from the top of the page | More than 34 stops before the message field; no skip link | none |
| j | axe with the profile menu open | 1 critical (menu children), 1 serious (label mismatch), no page heading | `37-profile` |

Not tested: System & Status in detail, submitting the account form without the boot link, and the Indonesian
interface of the current product.

## 2. Design problems (judgement, not defects)

Ranked by how much they cost a non-technical person.

1. **Internal words and ids**: `workspace.read Failed`, "Request / Auto / YOLO", `chat.converse`, "chain
   brake", `openai_chat`, `models.toml`, "0 facts · 6 embeddings".
2. **"Provider error" for every cause**, including "nothing is set up yet". It never says what to do.
3. **Counters as symbols**: "Worked for 1s · 1 ✕".
4. **Composer controls without meaning**: three grey words under the box.
5. **The sidebar shows the system, not the work**: Plugins, Approvals and Handoffs are permanent; chats sit
   inside an assistant tree with a "Default" badge; the footer shows version and service state.
6. **Settings follow the code**: Model and Providers are separate, plugins live in two places, and a scope
   switch changes which pages exist. One file holds it all (2,198 lines).
7. **A four-slide tour before the provider step** delays the only step that matters.
8. **Small type**: 154 uses of text below 12 px in `web/src/kit`.
9. **Loose visual rules**: blur behind search, code headers detached from code, help boxes on every page.

## 3. What other products do

How each was studied matters, so it is listed.

| Product | How | Used in the design |
|---|---|---|
| ChatGPT | Hands-on, two prompts in one temporary chat | One line that names the search in progress; stop sits in the send button; "Resume" after stopping. Enter during a reply does nothing and gives no hint, which we avoid |
| Claude | Hands-on, incognito, Sonnet 5.6 Medium, two prompts | Short narration, then "Searched the web" as a quiet expandable line; a message sent mid-reply joins the running turn; one box for chat and code with a permission mode under it |
| Claude Code | Captures from 2026-12-18, and [docs](https://code.claude.com/docs/en/desktop) via search results | "+12 −1" opens the diff; summaries by count of reads and edits |
| Codex app | [Review](https://developers.openai.com/codex/app/review) and [features](https://developers.openai.com/codex/app/features) via search results | Review as a side panel; results of scheduled work collected in one place |
| OpenCode | [Changelog](https://opencode.ai/changelog) via search results | A new permission request must not replace the one on screen; "always" is hidden when it cannot be stored |
| Cursor | [Agent docs](https://cursor.com/docs/agent/overview.md), [changelog](https://www.cursor.com/changelog) via search results | Queued messages; notifications when a run ends or needs input |
| Linear | [Redesign](https://linear.app/now/how-we-redesigned-the-linear-ui), [refresh](https://linear.app/now/behind-the-latest-design-refresh) via search results | Navigation steps back, fewer dividers, dense lists |
| Raycast | [Manual](https://manual.raycast.com/action-panel) via search results | Search doubles as the place for commands |

For the last six, only summaries were read, not the products themselves. Treat those rows as hints.

## 4. The decision: one conversation, one quiet line

### Where things live

- **Sidebar**: New chat, Search, Scheduled (once used), plugin views, then chats. "Waiting for you" is on top
  and exists only when something waits.
- **Pages**: chat, Scheduled, Settings. Plugins is a settings section.
- **One side panel** with tabs, for changes, previews and plugin panels.
- **Plugins** can add: a sidebar view, a panel tab, a part inside a turn, an add-menu action, a search
  command, header text and a settings section. `right_panels` merges into `chat_panels`.

### Turn

Narration, then one line with symbol, activity and time. When finished: "Worked for 1m 8s". Open it for
sentences, open a sentence for raw output. Wording uses only facts the host has: action kind, main argument,
exit code, counts. `shots/final-running-plan_1-light-d.png`, `shots/final-failedtool-dark-d.png`

### Approval

The host writes the title and shows the exact command. The model's reason is quoted as the model's.
**Allow once** or **Don't allow**, or type what to do instead. No "always allow": the kernel has no scoped
grant, so the button would promise something false. `shots/final-approval-light-d.png`

### Composer

One box. Permission in words, one model button that also holds the thinking level, stop in the send button.
Messages written during a turn queue above the box, with **Send now**. Joining a running turn, as Claude does,
needs runtime support that does not exist; it can later replace the queue without changing the layout.
`shots/final-empty-light-d.png`, `shots/final-done-menu_model-light-d.png`

### First run

Account, then one screen that lists keys and local models already present. One click tests, saves, selects a
model and opens the chat. `shots/final-detect-light-d.png`, `shots/final-keyerr-light-d.png`

### Settings

General, Models, Assistants, Permissions, Plugins, Advanced. `shots/final-settings-light-d.png`

### Background and proactive work

Same conversation, same list. A scheduled message says why it came and how to change it.
`shots/final-scheduled-light-d.png`

### Look

The brand kit's warm monochrome with ink as the accent. Colour only carries meaning. One typeface, one shadow,
140 ms. Details are in `web/DESIGN.md`.

## 5. Prototype checks

| Round | Main criticism | Change |
|---|---|---|
| 1 | Text the shell cannot know, stacked approval boxes, invented model descriptions, uneven dividers | Host facts only, one joined request, descriptions removed |
| 2 | Phone settings had no way back, permission had no words on phones, menus covered the text, diff colour stopped at the scroll edge | All fixed |
| 3 | Stop had no state; an Indonesian label wrapped at 390 px | State added, label shortened |

- axe, 28 renders (14 screens; desktop light, phone dark): 0 violations. One inline text link is under 24 px, which WCAG allows.
- Contrast from token values: muted text at least 4.68:1 on every surface, controls at least 3.08:1.
- The prototype uses fixed data. It shows layout and wording, not performance or real screen-reader use.

## 6. Changes, in order of value

| Order | Change | Lines in `web/src` (estimate) | Depends on |
|---|---|---|---|
| 1 | `ui-turn` (part 1 of its tasks first: approval truth, stop, streaming) | −1,250 +700 | none |
| 2 | `ui-onboarding` | −730 +260 | none |
| 3 | `ui-foundation` | −1,700 +1,050 | none; `Drawers.tsx` goes after `ui-turn` |
| 4 | `ui-composer` | −750 +520 | none |
| 5 | `ui-settings-and-plugins` | −4,100 +2,000 | connect step from `ui-onboarding` |
| 6 | `ui-work` | −450 +850 | `ui-foundation`, `ui-turn` |

Together about −9,000 +5,400, a net reduction of about 3,600 lines from 22,771, tests not counted.

## 7. Open questions for the owner

1. "Asks for risky steps" maps to `partial` mode with approvals off. It is **not verified** whether a risky
   action then asks or is refused. The wording depends on it (`ui-composer` task 1.1).
2. MonoSaaS imports `SetupWizard`, `ScopedSettings`, `ApprovalsDrawer` and `DelegationsDrawer`, which go
   away. Its kit update must land together with changes 1, 2, 3 and 5.
3. `unify-turn-event-parts` still has three open tasks. `ui-turn` changes the same requirements area and
   should start after it is archived.
