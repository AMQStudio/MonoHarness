# Changelog

## v0.1.0-rc.4 (2026-12-31)

### Breaking changes

- Channels (`channels.json`, `channel.create`, `channel.level`, `channel.update`) replace
  `level = "important"` and `level = "active"` with `level = "host"`. The separate initiative checker
  types and helpers (`SpeakKind`, `SpeakCheckOutput`, `build_speak_check_request`,
  `parse_speak_check_output`, `should_speak_at_level`) are removed; internal channels share the
  group weigher (`build_group_request`, `parse_group_output`).
- Group weigher JSON answers now return a per-message list (`messages: [{message, from, say, urgent}]`)
  instead of a single `message` field, and `GroupVerdict` exposes `answers: Vec<GroupAnswer>`
  (`has_urgent`, `answer_for`). The HTTP header stays `x-mono-purpose: group-weigh;v=2` because the
  request layout that MonoSaaS's small-talk filter parses did not change and its `open: false` reply
  still parses as nobody waiting (AMQ-54).
- A plugin starts only with the keys of `secrets.toml` that it names: a secret setting, an argument such
  as `--token-env NAME`, or what its `status --json` says is missing. The official plugins name theirs.
  A plugin of your own that reads a key without naming it has to name it.

- `@monoharness/kit`: `settingsLinks` (pages of the host below the sections of the settings) replaces
  `sidebarHeaderActionsSlot`, `sidebarFooterSlot` and `settingsHeaderSlot`.

- `workspace.run` tells the assistant which programs there are (node, python3, …) without their
  versions; `workspace.env_info` has the versions, and `unknown` for a program that does not say.

- Connected-app owner takeover defaults to **15 minutes** instead of the previous hardcoded 1 hour,
  controlled by `valve.owner_takeover_minutes` (`1..=1440`, live reloadable via config and concierge).
  The web API adds `/api/sessions/{place}/takeover`, `/return`, and `/owner-reply`, projects
  `takeover` on connected-app conversations, emits SSE `takeover.changed` events, and sends a
  catch-up turn when takeover ends with unanswered messages.
- `skill.read` no longer accepts or honors a `soul_id` argument; callers always read their own
  assistant's skills alongside global and enabled plugin skills (AMQ-78).
- Direct Waist-2 calls to `builtin-concierge` without verified dispatch provenance are refused with
  `FORBIDDEN` (AMQ-78).
- `monoharness_workspace::effective_quota_bytes` now takes `&Waist2Headers` instead of
  `&serde_json::Value` and reads only `_meta.role`, never model payload fields. Because the
  Gateway does not currently set `_meta.role`, `role_quotas` has no effect when RBAC is enabled
  and `default_quota_bytes` applies (AMQ-78).
- `artifact.write` no longer exposes `soul_id`, `place`, or `session_place` in its schema and
  ignores them in model payloads (origin metadata comes only from `_meta` headers);
  `artifact.list` keeps its filter fields (AMQ-78).
- `background_origins.json` stores structured `BackgroundOrigin` objects (`body_id`, `action_id`,
  `soul_id`, `place`, `audience`). The previous 3-tuple array format is no longer read; an
  unreadable or old file starts with an empty list (AMQ-78).
- Slash commands from connected apps (`/help`, `/whoami`, `/link`, built-in and plugin commands)
  are now answered only when the inbound door would answer an ordinary message from that sender
  in that place (`answer_everyone`, `always_answer`, `guest_in`, `never_answer`, `agent.converse`,
  registered people, and owner takeover). Senders Mono does not answer receive nothing (recorded as
  an ordinary message, zero read marks/typing/replies/model calls).
- `/usage`, `/plugins`, and `/model` now require `Admin` tier (like `/doctor` and `/roles`),
  unless a configured role allows them by name. Without RBAC configured, non-owners can run only
  `Guest`-tier commands and see only `is_for_everyone` capabilities in `/help`; refused commands
  to allowed non-owners reply with one plain sentence in the assistant's language (ID/EN).

### Fixed

- `scripts/install.sh` now stops archive downloads only when they stall (`--connect-timeout 15 --speed-limit 1024 --speed-time 60`) instead of after 60 seconds total, and tells an interrupted download apart from a missing archive.
- Connected-app `from_me` messages are no longer recorded as private-chat senders, so linking or unlinking that chat resolves to the other person instead of returning `AMBIGUOUS_APP` or the bot account (AMQ-81).
- `GET /api/config` now includes `valve.never_answer`, `valve.always_answer`, and
  `valve.guest_in` in its `valve` projection so the settings UI shows saved entries instead of
  an empty box.

- Inbound Waist-2 requests from an app now wait in bounded FIFO order until the app finishes
  `body/discover` registration (body id, assistant binding, places, and commands), while JSON-RPC
  responses pass through immediately; failed or overflowing early requests are rejected with
  back-pressure so the app re-delivers them, and an EOF or read error during registration drops
  pending RPCs at once and cleans up any late registration so reconnects succeed. Inbound handlers
  require a non-optional `BodyId`, preventing raw sender addresses, misrouted second-assistant
  messages, and duplicate events on restart (AMQ-80).
- `system.people_manage` (`add_account` / `remove_account`) now resolves and binds the exact
  `(app, account)` through a single resolver before the permission card appears, refuses
  conflicting (`chat`, `phone`, `account_id`, `body_id`) or invalid calls before any card is shown,
  executes that exact bound account after Allow (even across restarts, or refuses without linking
  if it can no longer match), preserves leading `+` / `00` on unseen international phones while
  requiring a country code for unseen local numbers, restricts model owner-account linking to
  `add_account` / `remove_account` (refusing owner escalation via `upsert_person`, `link_initiate`,
  `link_verify`, `system.config_set` `person.*`, and `harness.change`), reads back the resolved
  status without calling unseen numbers "guest", and renders bilingual (`en`/`id`) owner permission
  cards showing the bound account and app. Its description is shortened to one sentence, and
  `/link` now gives plain bilingual instructions to tell Mono in the app without naming removed
  pages or commands (AMQ-81). On a fresh installation `list` now includes the owner as
  `actor_id: "owner"`, `upsert_person` for the owner may only change `name` (refusing `owner`,
  `roles`, or empty calls before any card), `owner?` is removed from the tool schema, tools can no
  longer change the owner's `actor_id` or remove `owner = true` (and legacy TOML files with a
  different owner id are normalized to the running owner on live reload/boot), internal `...@lid`
  accounts are displayed without a `+` prefix via a shared formatter, `system.people_manage` cards
  keep technical fields under Details when a harness sentence is present, and `link_verify` with an
  unknown challenge or `link_initiate` with an unknown primary account is refused before a card.
- Caller identity, conversation place, and role across concierge and workspace capabilities now come
  strictly from harness-verified provenance and Waist-2 header metadata rather than model-supplied
  arguments (AMQ-78): `skill.read` ignores `soul_id` and returns the identical `SKILL_NOT_FOUND`
  refusal for another assistant's private skill as for a missing/disabled skill (failing closed
  without provenance); all 23 built-in concierge capabilities now require and record dispatch
  provenance in `needs_provenance` (including `system.schedule_manage`, so untrusted turns preserve
  `from_others = true` and `unnamed_elsewhere` checks); `harness.state` is now owner-only by default
  in `CONCIERGE_READONLY_CAPABILITIES`; `plugin-workspace` derives background-run origin,
  `artifact.write` origin metadata, and RBAC disk quota role (`_meta.role`, currently unset by the
  Gateway so `default_quota_bytes` applies) strictly from `_meta` headers; `session.deleted` now
  deletes a chat's artifacts only when `delete_files: true` (keeping them when `false` or omitted);
  and the Gateway pins `bg_job_completed` percept `place`, `audience`, and payload origin fields to
  the recorded dispatch origin.
- Plugin skill discovery (`plugin_skill_candidate_dirs`) now checks only directories belonging to
  each plugin (`<data_dir>/plugins/<id>/skills`, installed plugin directories, Cargo dev
  `<repo>/target/[<triple>/](debug|release)/body-<id>` -> `<repo>/skills`, `<prefix>/bin/body-<id>`
  -> `<prefix>/share/monoharness/plugins/<id>/skills`, and standalone plugin folders outside
  `data_dir`) instead of blindly walking 4 command ancestors or inspecting the current working
  directory (AMQ-75). Previously a catalog plugin command at `<data_dir>/plugins/<id>/body-<id>`
  walked up to `<data_dir>/skills` and exposed the owner's own skills under that plugin, keeping
  disabled global skills active through the plugin copy and risking per-assistant skill leaks;
  `resolve_skill_for_read` now also shares `active_skills_for_soul` so per-soul disabled overrides
  block `skill.read` consistently with `[SKILLS]`.
- Chat bubbles and cards (own messages, joined messages, WhatsApp/Telegram `AppMessage`, reply
  quotes, attachments, assistant replies, proposal/approval cards, and question cards) now cap
  their width to their container and use `overflow-wrap: anywhere` so unbroken 200-character links,
  words, and minified JSON wrap cleanly on 390 px and 320 px phone screens while wide Markdown code
  blocks and tables still scroll inside themselves and ordinary messages keep their shape (AMQ-76).
- On touch (`pointer: coarse`) screens, collapsible turn step summaries (`LINE`) now sit above the
  adjacent bubble's empty outer padding (`pointer-coarse:relative pointer-coarse:z-1`) instead of
  the bubble covering the lowest 4–5 px of the 44 px tap target, while leaving message toolbar
  buttons above and the bubble's own words, links, and buttons clickable (AMQ-73).
- Desktop chat layout no longer overflows `<main>` horizontally by 140 px (from the full-width
  composer `.mono-pane-center` wrapper being translated `+156 px` when the sidebar is open) and
  clips `<main>`, `.mono-chat-stage`, and `.mono-shell` with `overflow-clip` instead of
  `overflow-hidden` so `scrollIntoView`, clicking an opening permission card button, Tab, or
  find-in-page can never shift the chat sideways underneath the sidebar (AMQ-77).
- `mini_json::JsonParser::parse_string` now copies plain UTF-8 runs in bulk instead of re-validating
  the entire remaining input on every byte (AMQ-74). Previously a ~1.2 MB service response —
  including ordinary Indonesian text, minified JSON, or repeated `\u0041` escapes — froze the core
  owner thread for ~97–150+ seconds and blocked `/api/status` and other assistants.
- Plugin `mono.fetch` now escapes secret placeholders according to where they are placed: JSON
  string contents for `json:` (and object `body:`), and percent-encoding for `form:` and `query:`,
  so secrets containing `"`, `\`, `/`, `+`, `=`, or non-ASCII characters arrive intact at the
  service while headers and raw string `body:` values remain verbatim.
- The composer notification confirmation ("Notifikasi di perangkat ini sudah aktif.") now
  auto-dismisses after 6 seconds or when the owner sends a message, whichever comes first, with
  timer cleanup; denied and unsupported notices stay until closed manually or a message is sent.
- Indonesian Skills tab copy replaces the remaining `"Skill Baru"`, `"Edit Skill"`, and
  `"Nama skill"` labels with `"Keahlian baru"`, `"Ubah keahlian"`, and `"Nama keahlian"`.
- Secret redaction (`monoharness_protocol::redact`) now uses a tolerant JSON-escape matcher
  (instead of fixed single/double-escaped variants) whenever the text contains a backslash,
  matching plain, base64, and percent-encoded secret forms across any number of backslashes
  in linear time, `\uXXXX` hex digits in any case, surrogate pairs for non-BMP characters, short
  escapes (`\n`/`\t`/`\r`/`\b`/`\f`), and backslash-escaped non-alphanumeric characters (such as
  `\/`, `\"`, `\\`) while keeping ordinary words, wrong keys, wrong letter casing, and keys
  below `MIN_REDACTED_SECRET_LEN` intact (AMQ-66). Also derives `proposal.title` directly from
  `rows` so updating an existing app reports `"Update an app"` consistently in `proposal.title`
  and `rows[0].name` (AMQ-71).
- Lay-test polish: the composer notification offer uses plain device wording, waits for the
  browser permission answer before marking itself offered, and displays the shared status text
  (`granted`, `denied`, `unsupported`) reused by Settings > General; collapsible turn step lines
  expand to at least a 44 px touch target on `pointer-coarse` screens without covering the bubble
  above; `system.schedule_manage` explains that schedules without a connected chat appear only in
  the owner conversation; and Indonesian Apps page copy replaces `"Anda"`/`"agen"` with
  `"kamu"`/`"asisten"` and renames the `"Skill"` tab to `"Keahlian"`.
- Plugin script secret redaction (`Host::close`, `Host::base64`, `engine::run`, OAuth `login.rs`) and
  diagnostics (`redact_secrets` / `DiagnosticSink` using `PreparedRedactor`) now share one helper
  (`monoharness_protocol::redact`) that scrubs plain values plus percent-encoded (upper/lower/mixed
  hex, RFC 3986 unreserved, path-safe, `encodeURIComponent`, all bytes, space as `%20`/`+`), base64
  (standard/URL-safe, padded/unpadded, shifted alignments 1 and 2, percent-encoded base64), and
  JSON-escaped forms longest-first, precomputing encoded forms once when registered in diagnostics;
  combined strings passed to `mono.base64` (such as Basic auth `user:key`) are redacted in both
  plain and encoded forms (AMQ-66).
- `read_action_value` for `plugin.restore` now validates `plugin_id` with `is_plugin_id` before
  reading versions, so invalid or traversal ids are refused instead of opening a card (AMQ-67).
- `interaction_request` for `secret_input` now shares `check_secret_target` with `write_secret`
  (and validates `provider` against the registry) to refuse unsupported targets before a card
  opens, instructing the assistant to publish a plugin so its own card asks for the key. Failed
  saves now show a plain localized error inline inside the card (English and Indonesian) while
  keeping what the person typed, instead of a transient raw English toast (AMQ-68).
- Waiting group messages that expire past the 10-minute freshness window while Mono was stopped or
  while the weigher kept failing now record a localized quiet reason (`expired_while_offline` /
  `expired_waiting`) on `/quiet`, emit a warning log line, and notify the owner once per group for
  offline misses ("Mono berhenti sebelum sempat membaca pesan ini") instead of disappearing
  silently; passed-over messages that were already weighed as nobody waiting continue to expire
  quietly (AMQ-63).
- In multi-member channel transcripts, earlier user messages followed immediately by a colleague's
  reply are marked `colleague_replied=<id> (<name>)` and the colleague's reply is marked
  `role=colleague_answer` (never marking the current trigger, messages mentioning this assistant,
  colleague handoffs with `@Name`, or questions back), with a single `channel_context` rule telling
  assistants not to repeat a colleague's answer unless asked or also addressed (AMQ-64).
- Removed the unused `_last_asking_soul` parameter from `route_deterministic` and renamed `_role`
  to `role` in `open_groups`.
- `scripts/install.ps1` now assigns `Invoke-RestMethod` output before unrolling through the pipeline
  so Windows PowerShell 5.1 properly discovers pre-releases instead of falling back to a source
  build; added `MONO_NO_PATH_UPDATE=1` opt-out and offline fixture tests in
  `scripts/install-fixtures.ps1` (AMQ-69).
- Settings search keywords in `Settings.tsx` are now stored as `(id, en)` pairs so no keyword can
  exist in only one language, adding `token`, `cadangan`/`backup`, and `batas`/`limit` to Advanced
  and verifying exact cross-language parity across every pair (AMQ-70).
- Fixed five layperson UX issues: user messages keep local URLs as typed without `[internal service]`
  redaction (assistants and hosted tool logs remain redacted); non-messaging tool plugins without
  adapter/channel/pairing metadata no longer appear as empty sidebar contact groups;
  `system.interaction_request` permission cards display the plain title and prompt with raw schema
  hidden under Details; `MAX_SOULS_REACHED` and `SOUL_CREATE_RATE_LIMITED` display localized errors
  inline in the assistant form while keeping typed fields; and publishing an already-installed
  plugin titles the card "Update an app" / "Perbarui aplikasi" (AMQ-71).
- `artifact_read` grep mode now emits merged byte-offset excerpts (~200 bytes on each side on char
  boundaries) around every match on lines longer than 400 bytes, preserving exact original byte
  offsets even when lowercasing changes UTF-8 byte length (such as Turkish `İ` and German `ß`)
  (AMQ-72).

- After an assistant in a multi-member channel ends with a question, the channel director now still
  decides who receives the next message (informed of which assistant asked last); the asking
  assistant is used only as a fallback when the director returns no usable answer in time (AMQ-64).
- Raised the director's per-member instruction excerpt from 240 to 1,500 characters (sharing a
  6,000-character total budget across many members) and told the director to prefer a member whose
  description contains the answer or subject over a general role (AMQ-64).
- Multi-member channel turns now show each other member's clipped instructions in `channel_context`
  and instruct assistants to ask the relevant colleague silently with `assistant.ask` (running in
  the private pair conversation, limited to one hop per question and blocked from looping inside
  pair conversations) instead of replying that something is not recorded (AMQ-64).
- Unaddressed group messages are now persisted in `hot.db` (raw payload) and recorded in
  `pending_weigh.json` before returning `accepted: true`, so `SIGKILL` or a clean stop while the
  weigher runs never loses a message and restarts weigh and answer it once without blocking
  `body-telegram` or other chats (AMQ-63).
- Group default quoting (`reply_to_message_id`) now also triggers when the assistant itself has
  written after the message or when somebody else (excluding reactions) wrote within the 5 minutes
  before it; single-person conversations, private chats, and explicit model choices stay unchanged
  (AMQ-54).
- The turn status line now switches from "Retrying…" / "Mencoba ulang…" to "Writing" / "Menulis" as
  soon as streaming preview text arrives on a retry or backup route (AMQ-61).
- `records.read` now explains in `next` that `things` lists only names used in existing records so
  far, not every valid name (AMQ-65).
- `records.keep` is marked `undoable: true` alongside `Write`, so work of the owner may keep a
  record after reading words from outside without asking first (AMQ-65).
- Stabilized the `takeover.test.tsx` countdown assertions by pinning the system clock in
  `beforeEach`.
- Taking over a connected-app chat from the web (status, start, owner reply, return, session view,
  cancel, fork, approvals, and plugin context) now finds the assistant that holds the app instead
  of falling back to the default assistant, and drops any in-flight reply that raced with takeover
  (AMQ-51).
- `model.daily_token_budget` now counts all assistants together in one tracker seeded from every
  assistant log at startup, while each assistant tracks its own calls against its own
  `limits.daily_token_budget` (including the default assistant on `/api/usage?soul_id=`). Every call
  (answers, summaries, classify, and late results) counts once in each tracker, 80% and 100%
  notices fire once per limit, task quarter shares follow the smaller remainder, and the raise
  button lifts whichever limit was reached (AMQ-52).
- `board.manage` now counts `add`, `update`, and `remove` as changes and `list` as reading in the
  work summary; reading a draft with `system.plugin_write` without `code` or `edits` counts as
  reading (AMQ-50).
- Group weigher now answers every open request in a batch (each once) while keeping chatter
  unanswered and handling mixed urgent/anyone/me requests separately in one model call (AMQ-54).
- Director wake prompts are filtered out of live turn parts and sidebar previews; person messages
  joining a running turn render outside the assistant header block; empty completed turns leave
  nothing behind; action toolbars stay in normal flow without overlapping the next message; and
  channel route labels no longer collide across assistant sequence numbers (AMQ-55).
- `records.read` now reports cancelled entries of the current chat in `cancelled_in_this_chat`
  (never leaking other chats) with `status: "cancelled"` and `cancelled_at`, so assistants do not
  mistake a cancelled booking for an active one (AMQ-56).
- Board items added in a channel (by an assistant via `board.manage` or by the owner in the web app)
  now store and return `source_channel` and `author_name`, keeping them across edits and omitting
  them on non-channel chats (AMQ-57).
- Tightened the channel director prompt so casual remarks, jokes, cheers, encouragement, thanks, and
  closing acknowledgments return empty `to` instead of being routed to all assistants; renamed the
  `called` UI label to "When asked" / "Kalau ditanya" and updated both level hints (AMQ-7).
- Fixed SidePanel tab clipping at 1280x900, raised chat row timestamp/preview contrast and gave
  navigation landmarks unique labels, and marked `records.keep`, `owner.tell`, `assistant.ask`,
  `assistant.hand_over`, `harness.change`, `chat.speak`, `chat.send_media`, and workspace/artifact
  mutations as changes in the work summary (AMQ-26).
- Channel director now wakes every chosen assistant regardless of route completion order, coalesces
  multiple waiting messages for the same assistant into one turn with explicit target message(s),
  prevents ordinary talk from swallowing earlier questions, and passes a clipped excerpt of an
  assistant's instructions to the director when its bio is empty without exposing it elsewhere
  (AMQ-64).
- When a person-started turn completes an explicit state-changing action (including `records.keep`)
  without replying or reacting afterward, the turn gets one existing `turn.check` step before ending
  quietly (never repeating after a second silence, ignoring reads, undeclared/memory kinds,
  scheduled turns, tasks, and `[chat.speak, owner.tell]` pairs) (AMQ-65).
- Live preview streams and eligibility are now isolated per `(soul_id, place)` so concurrent
  assistants in a channel never show each other's streaming draft text (AMQ-55).
- `/api/souls` `usage.tokens_today` now reads the same persisted per-assistant budget tracker as
  `/api/usage` and the limit check (and metered classify calls also record into `soul_health`),
  usage rows show their localized purpose (`Answers` / `Routing & checks` / `Memory upkeep` and ID
  equivalents), and Indonesian budget notices match the settings label `"Batas Token Harian"`
  (AMQ-52).
- Group replies now default `reply_to_message_id` to the message being answered when others wrote
  since and the app declares quote support, leaving explicit model choices, 1:1 chats, and
  non-quoting apps unchanged (AMQ-54).
- Retries and backup provider routes now continue streaming live preview drafts after failover
  (AMQ-61).

- Stopping MonoHarness is no longer held up for seconds when the built-in workspace is running or
  while the memory model is still loading. The workspace now exits by itself after answering
  `body/shutdown`, Gateway closes a plugin's input right after `body/shutdown` so plugins that wait
  for end of input also exit without being killed after two seconds, and `web` and `serve` finish
  without waiting for a background model load whose result is no longer needed.
- A model that repeats the same successful call with the same result (three times or more in a row)
  now counts as a step without progress, so the turn ends like other stuck turns instead of running
  until somebody presses Stop. Polling a background job that still runs is not counted.
- A provider that accepts a request and then sends nothing no longer keeps a chat waiting without
  end when `runtime.model_timeout_ms` is `0`: after 3 minutes of silence the call fails with a
  timeout, the next route is tried, and the owner is told once about chats of other people.
- The quick install (`install.sh`, `install.ps1`) and `mono update --check` use the newest
  pre-release when there is no full release yet, and say so. `mono --version` shows the pre-release
  (for example `0.1.0-rc.3`) of release builds.
- When MonoHarness was killed just before the app of a chat took an answer, nobody got that answer. It is
  now given after the start.
- When MonoHarness was killed, an app could hand a message over again that was already in the log, and
  whoever wrote it got two answers.
- A message of a connected app is no longer lost when Mono is killed or the computer goes down just after
  it arrived.
- A warning no longer freezes the app. The first one that the server wrote while it ran, such as for a
  plugin with a broken manifest or a page that reads too slowly, stopped the chats, the pages and
  even the command to end the app, until it was killed.
- Mono no longer says that WhatsApp or another messaging app has stopped when a different assistant
  has it: it sees who has the app and that it runs there.
- On a slow computer the workspace could stay unavailable for about a minute after the start: it
  asked every program for its version before it answered. It now asks when somebody wants to know.
- What you teach an assistant in its own chat stays when Mono changes that assistant later. Until now
  Mono could put back an older text without noticing.
- An answer that ended while the page was loading no longer stays at "Thinking" until the next
  reload.
- A message in a connected app is answered also when the app was restarted while the answer was being
  written.
- When somebody wrote twice in a row and only the second answer was lost because the app of the chat was
  away, the first question was answered again instead of the second one.
- An assistant on an OpenAI-like provider does what it says more often: the calls it made earlier in
  a chat go to the model as its own calls with their results. They were shown as words of the
  person, so after some calls a model only announced the next one ("I will delete it") and stopped
  there.
- Work that one assistant hands to another for you counts as yours: the one that does it may look in its
  own chats for it, and you see a card for a message that it wants to send, instead of a silent refusal.
- Closing a file leads back to the folder it was opened from, not to the first folder.
- Editing a message you sent feels like writing one: the box is as wide as the message can be, the
  cursor stands at the end, and Enter sends (Shift+Enter for a new line).
- The program for Linux also starts on Ubuntu 22.04 and Debian 12.
- "Stop, do not send it" is heard when it arrives while an assistant prepares a step that needs your
  approval, or a question to you: it reads your words and goes by them, instead of letting them wait
  behind the card.
- An assistant that was handed work ("Stock, note 10 kg of flour") can save it. As soon as it had
  looked at its own files, saving was refused, and the owner only heard that it could not be stored.
- An assistant that reads the chats of an app can also open the files that were sent there, also from
  before the app was connected. It saw only their names.
- A page that is loaded while an answer is written shows the answer from its first word.
- What an assistant asks a tool or an app for is read the way the tool declares it, before you are
  asked for permission: a number written as text counts, and a call that could only fail goes back to
  the assistant with what is wrong and where. You no longer see a question or a card for a step that
  cannot work.
- Messages sent to one chat at nearly the same moment no longer leave it "working" forever with the
  next answers hidden: those that wait for the same turn are answered in it, and shown there.
- A message sent right after Mono was started again no longer leaves the chat "working" for ever when the
  crash had interrupted a task there.
- Several things asked for at once, such as nine new assistants, no longer end without an answer when
  a limit stops two of them: the assistant hears of the limit first and says what was done and what
  was not.
- Typing works at once after you choose a chat in the search, create an assistant, or answer a card:
  the cursor is in the message box again, not on the button you pressed or nowhere.
- An assistant on a small model can change settings and assistants: a number, a yes or no, or a list
  that the model writes as text (`"60000"`) is read as what it stands for, and so are the fields of
  a change that stand beside its id. All of this was refused each time the model tried, so setting
  up an app by chat ended half done.
- A change can be taken back and made again: a price that went up, down and up again within ten
  minutes was refused ("too many approvals"), although each change had been allowed.

### Privacy

- MonoHarness sends no usage data anymore. The library that runs the memory model (ONNX Runtime)
  did so by itself in the releases that ship this model, up to rc.3: a random device id, the
  processor, the memory and operating system of the computer, and how often the model ran, to
  Microsoft. Never messages or memories. What it kept is in
  `~/.cache/Microsoft/DeveloperTools/.onnxruntime` and may be deleted.
- What assistants share about you no longer holds unreadable bytes. They were added when two assistants
  spoke with each other, and every answer paid for them.

### Groups

- In a group that an assistant may answer, it stays silent while the model cannot say who is meant.
  Before, it took the last message for its own then, and broke into what people told each other. It asks
  the model again for ten minutes, and tells you in your chat when it cannot follow a group.
- Somebody who quotes an assistant there, to laugh about it or to show it to others, no longer calls
  it. An answer to a question of the assistant still does.
- An assistant knows when nobody called it. When it cannot tell what is meant, it asks nothing.
- An assistant in a group now asks itself one question before it speaks: who is left waiting if I stay
  silent, and for whom? It leaves alone what people ask each other and what it has no answer to. What
  anybody could answer gets 30 seconds first. A warning in an emergency does not wait. It no longer
  reacts to thanks or greetings there unless somebody calls it.
- An assistant can be a guest in a group (`valve.guest_in`), for example in a class: it answers what it
  knows when nobody else does. Tell it "join in there, answer when you know it". In a group under "May
  get answers" it serves people as before.
- Internal channels set to `host` now use the same group weigher as connected app groups and stay
  silent when the model fails or times out. During quiet hours only urgent answers with a concrete
  reply pass through; non-urgent deadlines wait until quiet hours end. Channel pause checks no
  longer emit emoji reactions.
- Group-weighing HTTP requests carry `x-mono-purpose: group-weigh;v=2` (no message content) across all
  provider dialects so relays can match the format version without parsing prompts. Non-weighing
  requests omit this header.

### Plugins

- Ask an assistant for a connection or a tool that does not exist yet, and it writes a plugin for it.
  A card shows what the plugin may do and asks for its key before anything runs. You can have it
  changed in the chat, and go back to an older version.
- The skills that ship with MonoHarness are offered to the assistant without being installed first.

### Models

- A question card whose fields a model writes as text is shown. It was refused again and again, and
  the setup of an assistant stopped there.
- When a model sends an empty answer or half a call, the assistant asks it again before it gives up, as
  it does when the connection breaks.

### Faster, and one app for every host

- A schedule that checks something again and again tells you when there is something, and no longer
  every time that there is nothing.
- The list of chats no longer gets slower with every assistant that has nothing to do: their history
  is read without loading it all and without writing to the disk.
- Under a question that an assistant passes on to you from a customer, a button opens the chat with that
  customer.
- An assistant that answers other people keeps records of them: orders, appointments, promises and
  what it passed on to you. It knows them in every chat and after a restart, and two people cannot get the same hour
  even when they write the same doctor or room in two ways (an unknown name is checked against names already in use first).
  Each person sees only their own; you see all of them, and correct or cancel them, by asking.
- `@monoharness/kit` has the whole app (`MonoApp`) and its stylesheet (`styles.css`), so a hosted
  version looks and moves exactly like MonoHarness without copying anything.
- On a narrow phone, or with the page made much larger, a setting keeps its words whole. Before, a
  name could stand one letter below the other, and the choices of the theme were cut off.
- `monoharness embed-server` holds the memory model (EmbeddingGemma 2, about 330 MB of memory) once
  for several installations on one computer; see "Several installations on one computer" in
  `docs/install.md`.
- A command whose output is cut short, as in `monoharness service print | head -1`, no longer ends
  with "error: Broken pipe", at times.
- Downloaded archives (plugins, the memory model) also unpack in a container that runs as root
  without the right to change owners.
- Of a long message, such as a pasted table of 2,000 rows, the chat shows the beginning; "Show all"
  opens the rest. It filled the chat, so that the answer was many screens away from the question.
- Apps that can be installed are described in the language of the screen.
- A screen reader no longer hears "Response complete." for an answer that failed or was stopped.
- In a hosted version an assistant that cannot answer no longer offers to repair the account of the
  model, which belongs to the host.
- An app that was given to an assistant is now linked for that assistant. When Mono itself had it too,
  without a link, the phone was linked to Mono, which then answered the customers.
- The project now lives at `github.com/ergatiks`, install and update use that address, and copyright and trademarks are now in the name of Ergatik.

### Plugins

- An app that answers with the result of another step no longer leaves the assistant at work forever:
  the step ends as unknown, and the assistant says so.

## v0.1.0-rc.3 (2026-12-26)

### Breaking changes

- `quiet_hours` in the `[valve]` section counts to the minute ("22:30" is no longer rounded to the
  hour), and a digest that falls in the quiet time is left out, or sent when it ends.

### Quieter and more exact messages

- The daily limit of messages an assistant sends by itself counts for each person who gets them, not
  for the assistant. In a group one person who has had enough holds the message back.
- A daily or weekly schedule runs once on the days the clock is changed: not twice in the repeated
  hour, and right after the skipped one.
- A scheduled task that could not start stays due and is tried again for an hour.
- A watched chat, and a schedule that runs all the time (every 15 minutes), wait for the end of the
  quiet time and then report once. Before, their messages came in the middle of it. A schedule at an
  hour you chose keeps its time.
- With several accounts of one messaging app, the account that answers is the one that shows
  "typing", and no other account speaks for one that is signed out.

### Calmer panes, bottom bar, and small fixes

- Both side panes and the rounded chat card now move together on every frame, also when they are
  turned round halfway or resized by dragging, without dropping down or jumping in width.
- The chat thread, composer, empty state, and header edges glide with the panes; text is not laid
  out again on every frame of the slide.
- Navigation bars, search, chat headers, the jump-to-bottom button, and the composer now float as
  rounded translucent pills with a soft edge fade and opaque fallbacks for reduced transparency.
  The bottom bar has a sliding round highlight and shows icons with tooltips when narrow.
- On phones the chat list is the home screen with floating **Chats** (unread chat count),
  **Scheduled**, **Apps**, and **Settings** tabs, a floating **+** button for new assistants and
  channels, grouped settings rows with section sub-pages, and a header menu holding plugin views.
- Opening a phone chat slides it in from the right over the list (with a left-edge swipe back and
  browser/Android Back walking dialog → panel → chat → list → previous tab), hides the tab bar,
  moves the side panel into the chat menu, shows other unread chats on the back button, and puts
  the composer controls in thumb order at 16 px text.
- Added safe-area and virtual-keyboard sizing, 44 px phone touch targets, touch long-press for the
  chat menu, no whole-page bounce or tap flash, live `theme-color`, and a relative web app manifest
  with PNG icons for home-screen installs behind a path prefix.
- The bottom bar of the sidebar uses equal columns, aligns with the list above, and fits every
  label in English and Indonesian down to the smallest sidebar width (240 px).
- Plugin pages and HTML/PDF previews stay hidden behind the panel color until they have painted in
  the current theme, with a short fallback timeout for pages that never answer, and wait indicators
  only appear after 200 ms.
- Fixed the clipped choices of the setting for who answers in groups, the ticking seconds shifting
  the timezone button,
  per-assistant plugin rows showing status from each assistant's own state, dialog focus return on
  fast or reduced-motion close, narrow wrapping on proposal card buttons, and remaining English
  labels in file viewers and the Embeddings Key setting.
- Emoji that the device has no picture for, such as the newest ones, are shown instead of an empty
  box, in the picker and in messages. Flags are pictures on Windows too.
- The language the page declares for screen readers and translators follows the language shown.

## v0.1.0-rc.2 (2026-12-25)

### Promises and watched chats

- Fixed: a messaging app installed from its GitHub address was taken for a tool, so its page had no
  button to link it. A plugin now says what it is with `kind` in `mono.plugin.toml`, whichever way it is
  installed from a release.
- When the AI provider is away, a message in a connected app is answered by itself once it is back:
  the assistant says once that it comes later and tries again after 1, 4, 10 and 30 minutes.
- An assistant that has a messaging app is always told whom it answers there now, and that only the
  setting changes it. Before, "answer only in this group" could end as a note that nothing kept to.
- People of a connected app have the names of the owner's address book, also in older messages, when
  the plugin tells them (`type` `person`); a mention shows the name, not the number of the account.
- Old messages of an app that belongs to one assistant show on the page, its chats have the sign of
  the app again, and a file that such an assistant saved opens.
- After `plugin.move` the page still shows what the former assistant answered, with its name.
- Settings, Advanced, Activity lists what was changed, by whom and when. Assistants read the same
  list in `harness.state`, so a deleted assistant is no riddle to them.
- The card that links a phone says when the phone is linked, finishes also when it was closed too
  early, and no longer calls a connection that never started an expired code.
- Photos, videos, voice messages, stickers and documents from before an app was connected open when
  they are pressed: the app fetches them from the phone.
- The chats of connected apps stand under their app and the assistant it is linked to.
- Stickers show by themselves. A photo or video to be seen only once says that it opens only in the
  app on the phone.
- A quoted message says who wrote it, and a mention is set apart from the words around it. Members of
  groups who are not in the address book are named too.
- A location opens in Google Maps.
- Web addresses in messages of people can be pressed.
- The emoji picker has every emoji of the current Unicode, found by its name in your language or in
  English, and puts first what you use most.
- In a group that an assistant may answer, it answers, reacts with a sign or stays silent, whichever
  fits. The log says how many messages it weighed.
- Fixed: the page went blank when the side panel listed a schedule that waits for messages. A part
  that cannot be shown now says so, and the rest of the page stays.
- Fixed: while an answer came in, scrolling down jumped back to the question.
- Fixed: what a plugin of a single assistant writes to its log was lost.
- Settings, Advanced lists only what holds for all assistants.
- Settings has "Providers" in place of "Models", with the accounts first: which model an assistant
  uses is its own choice. The page of an assistant in the settings shows everything its Profile does.
- An empty chat of a connected app shows no suggestions of what to ask.
- A message that belongs to a promise no longer wakes the assistant when nobody answers it at once;
  the promise wakes it at its own time. Before, this could repeat without end.
- An assistant knows which chats of connected apps it watches with a schedule, and that it learns of
  no other new messages.
- An assistant that wants to say nothing answers `NO_REPLY`, which is never sent; neither is a reason
  written around it. Before, its reason for silence could reach a group.
- After the owner allowed a held message, the assistant reads that it was sent and does not send it
  twice.
- A message written while the assistant works on one of its schedules shows its answer. Before, the
  page waited for ever.
- A request that was allowed after its app had been disconnected ends with a refusal that the
  assistant reads and tells, instead of a turn that never ends.
- Requests of schedules for a chat of a connected app are answered in the chat with the assistant.
- `plugin.move` hands a connection, such as a linked WhatsApp number, to another assistant together
  with its settings, keys and old chats. Switching an app on for another assistant alone still means
  linking a number of its own.
- An assistant moves its own reminders, shows the owner a form or a code to link an app, without
  asking for permission first. A field for a secret still asks when others wrote in the turn.
- A schedule waits until the assistant has finished in its conversation, for five minutes at most.
  Before, several of them and a message of the owner could share one turn, and the silence of one was
  shown as an error to the owner.
- An app that is linked to one of your assistants speaks to that assistant. Its messages went to the
  main one before. The app also stays linked when you change the assistant; it dropped out without a
  word. The main assistant can read those chats too, so you can ask it about them.
- Fixed: a request from one assistant to another is no more trusted than what the sender had read, and what comes back counts as words of others.
- Fixed: giving somebody a role over the API no longer removes what other people are limited to.
- Fixed in the page: a file waits in the chat it was added in, signing out leaves nothing behind, and a chat opens where it was left.
- A file you let somebody see is read at the assistant that keeps it, whichever assistant answers there (`of` in `sees`).
- Fixed: when one assistant asked another, neither could use the built-in tools until the question timed out.
- Fixed: the chats of an app linked to another assistant than the main one opened empty.
- Showing progress needs no permission, and the card for installing an app says that no account is connected by it.
- Fixed: a question in a group was passed over in silence when it took the model long to say whether it was meant for the assistant.
- Fixed: a question in an open group was often passed over when the same had been answered before, or when
  the assistant should say whom to ask instead.
- Fixed: a chat of an app that moved to another assistant could stop showing what is new.
- An assistant that works for another one on the owner's behalf uses the owner's files.
- Fixed: a message with a question for permission around it reached a chat as JSON.
- A tool call that a provider passes on as text runs like any other and is not shown in the chat.
- A schedule for another assistant runs in that assistant's own chat, not in the one where it was asked for.
- Linking an app for one assistant switches it on for that assistant, and off for the main one when it has no link of its own.
- WhatsApp tells of all groups as soon as it is linked, so you can name one before anybody writes there.
- You can allow a whole group something: "the board's group may see the cash book". It counts for
  everybody who writes in that group and nowhere else, and it is bound to the group itself, so another
  group with the same name gets nothing. What one person may see is shown to them in a private chat
  only, not in a group where others read along (`people.allow` with `group`, `[[person]]` accounts
  with `body_id = "group"`).
- In a group of a connected app that you named under "May get answers" (`valve.always_answer`), an
  assistant answers what people ask without being called. A small request to the model weighs what
  was said; news, thanks and what people ask each other stay without an answer. In a busy group the
  model is asked less often: soon about what has a question mark, and twice a minute at most about
  the rest together. In doubt the assistant waits half a minute for people to answer themselves.
  When somebody there says "not you", it remembers that for the group.
- **Breaking:** EmbeddingGemma 2 is what search in memory uses unless you set something else
  (`embed.backend = "embeddinggemma2"`). It runs in the program itself, on the processor, without
  Python. Its files (220 MB, with ONNX Runtime) are fetched once in the background and kept in
  `~/.cache/monoharness/embeddinggemma-2`; until then search goes by words. It needs about 350 MB of
  memory. `embed.backend = "hash"` turns it off. Vectors of the hash embedder are not used by it.
- Assistants know which apps of the catalog can be installed, and propose one instead of working around
  it with commands. `docs/catalog.example.json` lists Web Search.
- `people.allow` with an empty `may` takes back what a person could ask. It holds at once, without a
  button, and also in a group that may ask it.
- A page that an assistant made is sent to other apps as the page (`Title.html`), not as the JSON record
  it is kept in.
- Installing a plugin from a release keeps its manifest, skills and pages, not only its program, so
  its steps are described in your language.
- After the app was away, for instance after a power cut, an open page loads its chat again. A message
  that arrived no longer looks failed, one that did not stays there, and the AI provider is not blamed.
- A newer change of the same thing closes the older card, which says so, instead of leaving a button
  that would bring back the older text.
- `harness.state` says in which connected apps each assistant answers, and a change of an assistant
  that answers nowhere says who does. Plugins of the catalog come with their summary.
- A question to the owner is sent at once. Before, an answer waited for one more step whenever the
  plan was still open.
- Words written in place of pressing a button on a request stay in the chat as a message and are
  answered once. Before, they disappeared from the screen.
- On screen, plugins are called "Apps"; what makes one differ from another stays in the groups
  Links and Abilities. Files, commands and the developer documentation still say plugin.
- A repeating schedule always runs in its own conversation with its instruction. Before, the kernel could
  notice its time first and spend the turn on something else, without a word to the owner.
- A model that is unavailable for a moment, or asks to try again after some seconds, is asked again
  after that time. Before, the turn failed and the owner had to press "Try again".
- Someone put on `valve.never_answer` gets no answer any more, also not one that is being written.
- `chats.read` says when an answer to a chat is being written at that moment.
- A form asks every question it was given, each with a field of its own. Before, only the first
  question with choices was shown.
- A form can be sent with one answer; the others may stay empty. Its fields have no `required` any more.

### Built-in workspace, reversible file changes, and plugin kinds

- `mono-workspace` is now built into `monoharness` as `crates/workspace` and started over Waist-2
  stdio via a hidden subcommand (`__builtin-workspace`) with concurrent request dispatch. Old
  installed copies matching a built-in id are ignored (logged once); installing, disabling, or
  removing a built-in id is refused; `GET /api/plugins` and the catalog omit built-ins while all
  manifest contributions remain active.
- File-changing workspace tool steps and shell commands record reversible per-task change sets in a
  content-addressed history store (default 500 MiB per assistant, oldest evicted first) with
  `.gitignore`-aware shell diffing, move detection, atomic per-file restore/reapply, conflict
  detection (`409 { conflicts }`), single-writer folder locking, and symlink/escape rejection.
  Added `GET /api/tasks/{id}/changes`, `POST /api/tasks/{id}/restore`, and
  `POST /api/tasks/{id}/reapply` routed generically through `[contributes.changes]`.
- `GET /api/plugins` now includes `kind: "tool" | "link"`, `assistants_scope`, and per-assistant
  config with `inherited: bool` per field (plus `account` and `answering_assistant` for links).
  Connecting the same account to two assistants on a link plugin is refused.
- Breaking: messages from non-owners refused by the inbound door through a link are now silently
  ignored with no refusal notice reply sent (the setting stays, default refused).
### Conversations: contacts, channels, pairs, routing, and proposals (breaking)

- Added gateway-owned `channels.json` store (`ChannelStore`) for multi-assistant channels
  (`web:ch-<id>`) and read-only assistant pairs (`web:pair-<a>+<b>`).
- Added `GET /api/conversations` (`{contacts, channels, pairs, other}`), `POST/PATCH/DELETE /api/channels`,
  `POST /api/channels/from-message`, `GET /api/search?q=&limit=` over hot + archived FTS5 shards,
  `POST /api/messages/{id}/route`, `POST /api/proposals/{id}`, `DELETE /api/messages/{id}/kept`, and
  `GET /api/places/{place}/quiet`.
- Added deterministic + stateless `ModelPurpose::Classify` channel routing, `@Name` in an answer
  as the way to call another member, autonomous peer exchange limits with main summary (no `chain_stopped` or
  `/continue`), level-aware speak gating (no raising of hands or `/hand`), and event retraction
  (`message.retracted` verdict).
- Added built-in `assistant.ask` and `assistant.hand_over` capabilities over the delegation queue
  with `peers` toggle (`peers_off`). `to` takes a name or an id; a question that was answered before
  in nearly the same words is answered from there, unless `fresh` is set.
- An assistant that handed a task over is told in its own conversation when it is over, and tells the
  person. `asked[]` items carry `handed: true` for such a task and `state: "failed"` when it did not work.
- With `@all` the others answer at once and the main assistant answers last, having seen them. Members
  named in an order, with or without `@`, answer one after the other, each when the one before is done.
- `last_message.from` of a pair is the assistant that asked, not `person`.
- Every assistant counts tokens beside dollars (`usage.tokens_today`, `tokens_month`, `unpriced`), kept in
  `soul_usage.json`. Where a model has no known price the page shows tokens and says that a limit in money
  cannot stop it.
- `CapabilityDescriptor` has an optional `parameters`: the JSON Schema of the arguments. The model gets it
  with the tool. MCP tools and the workspace tools use it instead of a sentence in the description.
- When there are more tools than fit, pinned ones stay and every plugin keeps some; before, the last ones
  by alphabet were cut, which took reading, writing and running away from the assistant.
- The plan of a task (`working_memory.update`) is offered whenever a plugin declares a tool of kind `exec`
  or `network`; before, only tools with certain names counted.
- A server that answers 5xx is asked again for about two and a half minutes, like a busy account.
- There are three approval modes. The mode that also stopped long chains is gone; `valve.chain_brake` stays a setting.
- The `icon` of a plugin page is shown (`folder`, `layers`, `chart`, `calendar` and others).
- A model that is switched on takes its context size and price from the account (`context_window` and
  `price = { input, cached_input, output }` per million tokens in `models.toml`). `[model.prices]` still
  comes first. Cached input is counted at its own price.
- A conversation is summarised at 80% of the model's window and at 160,000 tokens at the latest; a model
  whose window is not known counts as one with 128,000. Before, such a model was never summarised in time.
- Accounts of every dialect list their models and thinking levels by themselves. A listing is read again
  after ten minutes, and 30 seconds after a failure; what was known before stays until then.
- A suggested change says with `undoable` whether it can be taken back as a whole. A deletion names only
  what goes. The card appears as soon as the answer is done.
- Added `action_registry` covering every `config_schema` key and domain action, non-`Light`
  proposal enforcement, secret-store routing for proposal secrets, and `title`/`place` fields on
  `GET /api/delegations` rows. The card names what it changes (`of`) and shows only what differs.
- Breaking: the model, approval mode, character, time zone and language of the main assistant are
  the app's own `[model]`, `[valve]` and `[soul]`; `souls.update` writes them there. An assistant's
  record no longer keeps a copy that had no effect.
- Breaking: `look.icon` and `look.color` accept only the eight icons and eight colours that the web
  app draws; `look` is `null` until somebody chooses one.
- `config.apply` puts the settings file back when a change is refused, for example an unknown model.
- The event `preference` tells open pages that an assistant changed the theme or the language.
- Breaking: deleting a contact (`web:<soul>`) returns `409 main_conversation`; posting to or
  deleting a pair returns `409 read_only`; auto-title generation is skipped on contacts, channels,
  and pairs; default assistant name changed from `"MonoHarness"` to `"Mono"`; web app display name
  in prompts and receipts changed from `"App Mono"` to `"MonoHarness"` (`WEB_APP_NAME`).

### Memory and busy providers

- The gist that sleep makes of an episode is kept again. It carried the number of the first message of the
  episode, whose turn is over, so every gist was dropped after it was paid for. A sleep run asks under
  its own number, for one episode at a time; an episode without an answer waits longer each time.
  Memory requests no longer carry the tool list. The daily cost cap of sleep is gone: it compared
  against a cost that was always 0.
- A provider that answers 429 and has no fallback is asked again with growing pauses, up to eight times
  (about two and a half minutes), instead of failing the turn. `registry.fallback.max_retries = 0`
  switches this off.
- `GET /api/tasks/{id}/changes` answers `200` with empty lists for a turn that changed no file (was `404`).

### Tool calls in the conversation

- A tool call is recorded in the conversation that made it, not at the place of the plugin that runs it. The model saw
  results without the calls that led to them, and repeated calls it had already made. Existing logs are not rewritten.

### Chats of connected apps (breaking)

- `valve.guest_access` is now `valve.answer_everyone`, and it is off by default. `valve.never_answer` names
  people who are never answered. Who is refused gets no notice any more.
- Somebody the owner has not added gets only `chat.*` and the new `owner.tell`, and a prompt of its own; what
  they may be told stands in the assistant's instructions.
- The owner tells an assistant what one person may do, such as family or staff: `people.allow` with a name, a
  number, the owner's words and the files the assistant may read for them (`[[person]]` has `may` and `sees`).
  Such a person gets nothing else, whatever their role says. An account with the body id `*` is a phone number.
- Tools get in `_meta.person` whose things a call is about. The file tools no longer take it from the call's own
  values (`_who`, `actor`).
- An assistant stays silent for an hour in a chat where the owner writes.
- A connected app that stops by itself, such as a phone that removed the device, is told to the owner in the
  assistant's own chat, with what to say to connect it again.
- The name and logo of an app appear as soon as it is connected, without opening the page again.
- A schedule that reports in the app is made without a question, also after the assistant read messages of others; its
  turns are then untrusted, so that risky actions in them ask. The limit of a few questions an hour holds only for turns
  that others began.
- The assistant is told the dates of the next Mondays, and a new schedule answers with its day of the week.
- Words for a chat of a connected app go only through that app. While it is away they are refused, before a card asks for
  them; they were taken as delivered by the app itself.
- What was on its way when an app stopped is always recorded as unknown. It was sometimes recorded as failed, as if it
  had surely not been sent.
- An assistant knows what the person did with its last cards: applied, refused, taken back or still open.
- A note in the list of changes opens as it reads; its difference is the second button.
- The model reads one clock: `<now>`, message times, plans and `chats.read` are in the time zone of the assistant, with today
  and tomorrow by name. `monoharness_reason::format_when` replaces `format_local_datetime`.
- A phone number that is one digit off the one somebody wrote is refused before a card asks for it.
- A late answer stays above one that has not been written yet; a plugin installed a moment ago names its settings on cards.
- Several tabs no longer block each other: a tab nobody looks at lets its connections go and catches up when it is seen
  again; one of them keeps listening for notifications.
- The Scheduled page shows a schedule that waits for messages in a chat. Runs that ended without a word are left out of
  the chat. An opened step names the exact tool.
- `system.schedule_manage` has `update`: an assistant changes a schedule in one step, and only what it names.
- `valve.never_answer` also takes the full name of a group. New `valve.always_answer`: nobody is answered except the
  people and groups named there; `never_answer` comes first.
- A setting that does not exist is refused before the owner is asked. A plugin is shown by its name on cards and in steps,
  also before it is installed, and its settings by the names on its own page.
- Installing a plugin tells the assistant its settings (`config_schema` of `status --json`), so that a number can be
  set to read only before it is linked.
- `chats.read` gives the phone number of who wrote (`phone`, from the plugin's `sender_phone`), so that no
  assistant has to read it out of an id.
- A request for approval goes into a connected app only when the owner alone reads that chat (it could reach the
  chat of a customer). A turn that the owner stops leaves no error message there.
- An assistant can write in another chat (`chat.speak` with `places`); the owner sees the words first.
- Messages from before the app was connected (`history: true`) go to `app_archive.db`; `chats.read` finds
  them with `words`.
- Old messages and contacts of an app belong to the assistant that has the app, the main one included; no other
  assistant finds them. They go along when the app moves. `GET /api/chats/file` needs `soul_id`, unless the main one has it.
- Two assistants can have the same app, each with its own account, and be in the same group. While the account of
  one is not connected, nothing of that assistant goes out by the account of the other. The page still shows a chat that
  both are in once, with the log of the one that wrote there last.
- A chat of a connected app is read only on the page: `POST /api/sessions/{place}/chat` answers 409 `read_only`.
- An answer that could not be given because the provider was away is still given after a restart, and never twice.
- An assistant that is deleted lets its apps go at once. A schedule that is over runs again when it gets a new time.
- Taking back a change to a person brings back their accounts and roles, and is refused when they were changed since.
- A key that a card asks for goes to the assistant whose app needs it, not to all of them.
- Deleting a chat or an assistant ends what was still being answered there.
- "Keep" on a learned skill keeps it for the assistant that learned it, no longer for all.
- For hosted tokens, reading the settings of a plugin needs `runtime:admin`, and calling its page needs `workspace:write`.
- `GET /api/conversations` has the kind `app` with `plugin`. Messages of such chats have `sender`, `app`,
  `reactions`, `edited` and `revoked`.
- Enabled plugins start with the app; `monoharness web --with-plugins` is gone.
- The model sees tool results up to 16 KiB at once (it was 4 KiB).
- `soul.character` applies at once and can be undone.

### A messenger for assistants

- An assistant reads a file that was sent to it, or one in its workspace, in one step: `workspace.read` takes a `blob_ref` as well as a `path`, and gives the text of PDF, Word, Excel, OpenDocument and PowerPoint files. No other program is needed.
- PDF files are never passed to the model as they are, because many providers refuse them. A picture that a model refuses is replaced by words, so that the chat goes on. A refused request has its own message (`request_rejected`).
- PDF files from browsers and word processors, which number the letters of their fonts themselves, are read correctly.
- A slow provider can be connected: when the key was good for the list of models, a test answer that takes longer than 20 seconds no longer stops it.
- When a group is opened, its rules change or its app moves to another assistant, the messages of the last ten minutes that nobody answered are weighed again.
- A group named in `valve.always_answer` is kept with its id, as `Board (wa:group:…)`, and only that group counts. A name that two groups have is refused.
- The main assistant can write in the chats of an app that another assistant holds. The owner is asked first, as for every message to another chat.
- The model reads the name of the group it answers in, not only its id.
- `harness.change` shows which rights still hold (`still_holds`) when the instructions of an assistant change, and `may` names subjects, not answers.

- Each assistant is a contact with one conversation that goes on; there is no "new chat". Channels are groups of
  assistants. Conversations from before are under "Other chats".
- The side panel has Tasks, Files and Profile of the open conversation. Model, thinking, approvals, plugins and use
  belong to an assistant and are in its Profile; the message field has none of them.
- An assistant has an icon and a colour, or a photo. Its colour is on its picture and on what is said to it.
- The message field takes attachments, emoji (`:name`), `@` for assistants and plugins, and `/` for commands.
- Search also finds messages and opens the chat at the message found.
- What was finished while nobody was here is said once, above the list.
- A plugin can be used by some assistants only, each with values of its own.
- **Breaking:** the sign-in cookie carries the port (`mono_session_<port>`), so two installations on one computer no
  longer sign each other out. Sign in once more after the update.
- **Breaking:** the web client reads `GET /api/conversations` instead of the list of sessions of each assistant.

### Always in reach

- Scheduled and the panels of plugins are always in the sidebar, and the side panel button always in the header. The
  views of a plugin that runs from any folder are found beside its program.
- Browser notifications for scheduled messages are on by default, are offered once something is scheduled, and are not
  held back a second time in quiet hours.

### First visit

- The self-hosted product is called MonoHarness throughout; `brandVariant="mono"` of the kit names it Mono.

- An account can be connected with any configuration: one that names no model registry uses `models.toml` beside it.
- The Web UI also works through a forwarded port (SSH, an editor): a request that changes something must come from
  the address it asks, and that address must be loopback.
- An error on the sign-in page names its reason and no longer moves the button.
### Shutdown, plugin readiness, and notices

- Open SSE streams (`/api/events/stream`, `/api/turns/{turn_id}/stream`) now close on a server
  shutdown watch signal alongside graceful HTTP shutdown so stopping the web server ends streams
  cleanly without waiting for timeouts.
- A capability plugin with a missing required key waits in `needs_setup` and names the key, as adapters do.
- `LICENSE` now lists all bundled web build font and icon licenses (Figtree, JetBrains Mono,
  KaTeX, and Lucide).
- `core::turn::actions::handle_model_result_input` is split into one handler function per
  `ThoughtAct` arm with identical events and ordering.

### Short-lived workers (`ephemeral-workers`)

- Added `task.start {title, goal, context, tools?}` and `task.report` so an assistant can hand a
  self-contained side task to an ordinary turn of itself in a private `task:<action id>` place. Up
  to three workers run at once per assistant; further tasks wait in queue order.
- A worker only receives the parent turn's tools intersected with `tools`, never speech, owner
  questions, or `task.*`. A worker inherits the parent's trust level and passes its lowest trust
  level back on the report receipt.
- Guests permitted to call `task.start` may disclose and execute `task.report` inside their worker
  turn without needing a separate role grant.
- When a daily token limit is configured, a worker gets one quarter of the remaining daily budget
  at its first model call and receives one final step offering only `task.report` when spent.
  Without a daily limit, workers have no budget share.
- Plain words from a worker become its `task.report`. Ending without a report produces an
  `incomplete` report from recorded events.
- Added built-in activity sentences (EN/ID), labels, `read` kind, and `title` subject for
  `task.start` and `task.report`.
- Web shows each side task as one background job line (`job:<action id>`) with title, state,
  current activity, elapsed time, and a Stop control; opening it shows the report. Held actions
  inside a worker ask for approval on the parent's turn. Internal `task:*` places are hidden from
  the session list, readable at `GET /api/sessions/{place}/messages`, and stoppable via
  `POST /api/sessions/{place}/cancel`.
- **Breaking:** Named-soul delegation now settles directly from the receiving turn's report
  (`Core::turn_report` / `GatewayHandle::turn_ended`) instead of polling the receiver's event log on
  a timer, and cancelling a delegation stops the receiving turn.
### Work that can be followed (`ui-work`)

- A turn that changed files ends with a card that lists them with their added and removed lines. A
  file opens as a diff in the side panel; Alt+Up and Alt+Down go to the previous and next one.
  Command output has its own view with the exit code. Plugins return both as `display`; the model does
  not read it.
- A plugin can attach a context to a conversation (`mono:set_context`). The composer shows it as a
  chip, approvals say "In …", and it comes back in `_meta.context` of each call. Changing it ends
  waiting approvals of that plugin. New: `GET /api/sessions/{place}/contexts`,
  `GET` and `PUT /api/plugins/{id}/context`, `[contributes.context]`.
- The chat list and the side panel can be resized by dragging or with the arrow keys; the width is kept
  in the browser.
- "Scheduled" is a page in the sidebar once something is scheduled: pause, change and remove
  (`PATCH` and `DELETE /api/schedules/{id}`). A message that a schedule started names it and has a
  Change button.
- Fixed: a schedule made in a conversation without naming a place wrote to a conversation of its own.
  It now writes to the one that asked, with the assistant of that conversation.
- Browser notifications are offered once, when work first goes on in the background.
- **Breaking:** the notification for scheduled messages is off until it is switched on.
- **Breaking:** a message sent while Mono works goes to the server at once. The page keeps no queue.
- **Breaking:** `GET /api/schedules` returns only `schedules`. The bell in the header is gone.
- Movement in the WebUI follows three springs and can be turned round at any moment. On a phone a dialog
  closes by dragging it down, and the chat list opens and closes with a swipe. The library `motion` is gone.
- UI contributions can have a `titles` table with the label by language.
### Per-place working memory, proactive delivery, side calls, and hello budget

- **Breaking:** `CoreState.working_memory` is now `BTreeMap<PlaceId, WorkingMemoryState>` (one active
  plan per place instead of one per assistant), and `SNAPSHOT_VERSION` is bumped to `19` with no
  migration. Empty or finished plans (all plan steps `Done`) are dropped from state; `HardForget`
  clears only places whose audience or `last_event_id` matches. Long-term memory stays shared by the
  assistant.
- Proactive delivery (`proactive-delivery`): the gateway derives `WakeDispatchHint` strictly from
  the turn's root cause (no wordlists) and syncs peer-loop state from `CoreState`. Held messages
  under quiet hours or the daily cap are stored as `digest:` commitments in Core's commitment book
  with DST-safe `jiff` scheduling in the assistant's timezone, delivered once per `(place, audience)`
  group after restart or missed digest slots, and removed on `HardForget`. Removed the separate
  `DigestQueue`, `replay_peer_loop_from_events`, and unused `ValveSnapshot` fields
  (`physical_presences`, `embodied_places`, `current_urgency`, `action_urgencies`,
  `active_recipient`).
- Side calls (chat titles and non-`Reason` wakes) now use `lowest_side_call_effort_for_soul` (the
  lowest effort level declared by the route, omitted when unknown), with no fixed `256`-token cap on
  title generation. Failed titles are logged once and not retried.
- **Breaking:** trimmed duplicate timezone/local-time lines in `[TEMPORAL]`/`[RUNTIME]` and omitted
  empty `[PROCEDURES]`, `[COMMITMENTS]`, and `[RECALLED]` blocks to keep hello prompts under 4,500
  tokens; golden prompts updated accordingly.
- Read actions (`list`, `status`, `discover`, `inspect`) on any `*_manage` capability no longer
  require mandatory owner approval (one shared rule in `valve::approvals`; missing/unknown actions
  and mutations still hold, and non-owners remain hard-refused). Updated `system.people_manage`'s
  catalogue description to state it is only for owner-requested account/link management.
- **Breaking:** `model.daily_token_budget` is now `Option<u64>` with no default limit (absent/`null`
  means unlimited; the `100_000` default is removed from `core`, `valve`, and `gateway`).
  Status/config/settings APIs report `null` when unset, and the prompt omits `pillar_3_budget` when
  there is no limit (`CoreSelfCard.budget_headroom_ratio` and
  `SelfCardRecalibrated.budget_headroom_ratio` are now `Option<f64>`). Context-door refusals now
  record the door's reason on `turn.failed` instead of `context_refused`, surfaced by web and chat
  channels as the existing budget notice. `receipt.read` now defaults to 32 KB (larger on request)
  and reads without an explicit 120-line cutoff.

### Settings and plugins (`ui-settings-and-plugins`)

- A plugin says in one sentence what it is for: `summary` of each language in `plugin-metadata.json` shows in the list and on the page of the plugin.
- Settings is one page with six sections: General, Models, Assistants, Permissions, Plugins and
  Advanced. Everyday settings use plain words; exact keys, usage, health, activity and rules are
  under Advanced, where every key of the configuration can be found by search. A switch saves at
  once; when saving fails it goes back and says why.
- An account shows how its last real call ended, and a rejected key can be replaced from its row
  (`last_call` and `address` in `GET /api/providers`). A server without a name shows its address as
  it was written.
- One person's abilities can be changed by name: `GET` and `PATCH /api/people/{actor}/abilities`.
- Notifications have one switch each for "Mono needs your answer", "long work finished" and
  "scheduled message", and say when the browser blocks them.
- A plugin can be switched off for one assistant, the main one included. `GET /api/plugins` lists in
  `assistants` for whom each plugin is on.
- `GET /api/config` returns the parsed file in `values`.
- Fixed: a `per_assistant` plugin was started for every assistant. It now works only for those that
  switched it on.
- Fixed: one plugin setting of an assistant hid all other plugins from it.
- **Breaking:** an `all_assistants` plugin that is off in general is off for every assistant. An
  assistant can only switch it off for itself. An assistant other than the main one can only use
  tools that a connected plugin or app offers, as the main one always did.
- Fixed: assistants other than the main one were offered no tools at all.
- Fixed: the model was still offered the tools of a plugin that was switched off or removed.
- Fixed: a plugin switched on for one assistant started only with that assistant's next message, also
  after a restart. It starts at once now, and follows changes of the general switch.
- Fixed: a plugin saw a saved key only after a restart of the server.
- **Breaking:** a key entered for one assistant is kept in `souls/<id>/secrets.toml` and given only to
  its plugins. It used to replace the shared one. Plugins for all assistants get the secrets that
  they declare in `config_schema` in every assistant.
- `POST /api/plugins/{id}/pair` answers with the first step of a card as JSON (`interaction_id`, what it
  shows and asks) instead of a stream; `POST /api/interactions/{id}/again` starts it anew with other
  answers, such as a phone number for a code instead of a QR. `soul_id` names the assistant.
- Fixed: clearing memory from the WebUI was always refused. The text now says that all assistants
  forget.
- Fixed: people sent with `PATCH /api/rbac` were written under a key nothing reads.
- Fixed: Advanced showed defaults instead of the values in force.
- Fixed: a chat was named after the reply when the model answered instead of writing a title. It now
  keeps the first message.
- Fixed: the last thoughts of a turn could be missing from the live view and after a reload.
- **Breaking:** `mcp_servers.<id>.assistant_scope` is removed; it never had an effect.
- **Breaking:** settings ids in the store and the address are `general`, `models`, `assistants`,
  `permissions`, `plugins` and `advanced`, with an optional `item`.
- **Breaking:** `@monoharness/kit` exports `Settings` and `SETTINGS_SECTIONS` instead of
  `ModelSelect`, `fuzzyScore` (now `matchScore`), `RbacState`, `ToolCallInfo`,
  `ScopedSettings`, `PluginsDirectoryPage`, `RuntimeHub`, `RbacMatrix`, `LightbulbGuide`,
  `ResetModal`, `GLOBAL_SETTINGS_TABS` and `BOT_SETTINGS_TABS`; `SchemaForm` takes only `query`, and
  `visibleSettingsTabs` is `visibleSettingsSections`.
### Append-only conversation transcript (`conversation-transcript`)

- Each reasoning request now has three fixed parts in order: stable instructions and tools
  (`system`), the place's visible append-only transcript (`user` / `assistant` messages in
  ascending log sequence order, never rewritten or converted to references), and one volatile
  "now" block (`user`, always last) with time, runtime, a single `[NOTES]` slot for short
  runtime notes (restart notice, truncation notice, receipt cues), the current trigger, and
  `[RECALLED]` items not already in the transcript.
- Every transcript entry and `context.compacted` summary passes `VisibleScope` and hard-forget
  checks: new members do not see earlier narrower-audience items, linked accounts do not see
  pre-link cross-place items (or summaries citing them), summaries carry the intersection of
  their sources' audiences, and hard-forgetting any source event removes the derived summary.
- Compaction runs when the last measured prompt exceeds 80% of the route's `context_window` or
  when the provider rejects a request as too long, keeping the newest user messages (up to
  20,000 tokens) word for word and retrying without surfacing an error. If summarizing fails,
  the oldest slice is omitted and `[NOTES]` reports `transcript_truncated`.
- **Breaking:** `[WORKING_SET]` and `[PLACE_TAIL]` are replaced by the append-only transcript
  messages and `[NOTES]`. Golden prompts updated.
### One turn that listens, checks itself and works in parallel (`loop-behaviour`)

- A message sent while the assistant works joins the running turn: the model sees it in its next step.
  A turn does not end while a message waits. In a group only the person who started the turn joins it.
- Every channel uses the same turn. Several tool calls in one step lead to one next step on Telegram
  and WhatsApp too, as in the WebUI. Opening and progress lines are sent there as well.
- After three failures of one capability the prompt names it, the number of failures and the last
  error, and asks for another approach. From the third identical call with an identical result, the
  result says so; the call still runs, so polling keeps working.
- When a turn is about to end and an action failed without a later success, the plan has open steps, or
  the reply announced work without calling a tool, the model gets exactly one more step with these
  facts. A final reply that ignored a failure is held back until then. The check uses recorded events
  only, so it works in any language.
- A turn that gives up tells the person so and names the last error, on every channel.
- Reads of one step run at the same time. A capability can name what it works on with `resource`, a JSON
  pointer into its payload; writes to the same resource run one after the other. Results are shown
  as they arrive, each with a reference to its call. A plugin declares `_meta.concurrent = true` in `body/discover` to get
  several requests at once. Others get the next request when they have answered the last one.
- New conformance check `B-MAY-03` for requests that are sent without waiting.
- Fixed: following a turn in the WebUI used a whole processor core without end when the gateway stopped during
  the turn. The frames of a turn now always arrive in the order in which things happened.
- **Breaking:** the gateway no longer retries a reply because of its wording; the English and
  Indonesian phrase list is gone.
- **Breaking:** the WebUI does not queue a second message. `POST /api/sessions/{place}/chat` during a
  turn answers with the frames of the turn that takes the message, and that turn shows it as a new part
  `kind = "message"` (`text`, `attachments`).
- **Breaking:** `Core::refresh_place_tail` is replaced by `Core::refresh_waiting_plan`, and
  `ContextSections` has `turn_note`.
- A turn that waits for an approval, an answer or a background job no longer holds up its chat: the
  next message is answered live beside it, and neither shows the text of the other. It waits
  without a time limit, also after a reload or a restart.

### Cheaper short messages (`prompt-cost`)

- The model gets the same tool list and system text for every message of a conversation, so a
  provider's prompt cache is used from the second turn. Each tool is described once.
- Tools that are rarely needed, among them most `system.*` tools, are listed as one line each. The
  model reads one with `tool.describe` and runs it with `tool.call`; Guardrails, approval cards and
  receipts show the real capability and payload.
- A capability can declare `on_demand` to be listed that way. At most 24 are listed as tools.
- **Breaking:** tool schemas no longer carry `places`, `people`, `motivation`, `confidence_0_20` and
  `used_ids` on every tool. `chat.speak` keeps `people`, and asks for `motivation` and
  `confidence_0_20` only when the turn was not addressed to the assistant; `human_prompt` stays on
  tools that change something. Values sent anyway are still accepted.
- **Breaking:** tools are no longer ranked by the message: `ToolSelectionBudget` has no dynamic cap,
  `ContextPlan` has `turn_allocated`, and `ModelRequest` has `on_demand_tools`.
- **Breaking:** with native tool calls the prompt has no `[STATIC_CORE_CAPABILITIES]` or
  `[DYNAMIC_CAPABILITIES]` section; on-demand tools are in `[ON_DEMAND_CAPABILITIES]`.

### Connecting a model (`ui-onboarding`)

- First run is one step after the account: the WebUI shows what already works on this computer (a
  key in the server environment, an account saved earlier, or a local model server) and connects it
  with one click, or asks for one key. The account is saved only after a real completion succeeds,
  and the model that answered is selected, so the first message gets a reply.
- Added `GET /api/setup/detect` and `POST /api/setup/connect`. A failed connection answers `422`
  with a typed `code` (`key_missing`, `key_rejected`, `no_credit`, `rate_limited`, `unreachable`,
  `timeout`, `no_models`), the models of the account and the provider's text without the key;
  nothing is written. An account that lost its key is turned off when another one is connected, so it
  no longer blocks the change. Detection never returns key material and asks only loopback addresses.
- Fixed: adding the first provider to a fresh install failed with HTTP 500 because no model was
  selected yet. The first enabled model is now selected.
- Fixed: setup counted as finished, and the health check passed, as soon as any provider had a key.
  Both now require a selected model that can answer.
- Fixed: enabling a model failed when another account already had a model with the same name. The
  second one is now shown as `name (account)`.
- The account screen asks for the password once, with a button to show it. A browser that did not
  come through the terminal link is told to open it instead of getting a form that cannot work
  (`can_register` in `GET /api/auth/state`).
- After "Skip for now" the chat shows a card to connect a model, and Send stays off until then.
- **Breaking:** removed `POST /api/setup/complete`. Use `POST /api/setup/connect`.
- **Breaking:** `@monoharness/kit` exports `ConnectModel` instead of `SetupWizard`; the prop
  `hideSetupWizard` is `hideSetup`, and the store fields are `connectModelOpen` and
  `setConnectModelOpen`. The welcome tour is gone.
- **Breaking:** the preset field `default_model` is replaced by `recommended_models`; presets also
  carry `local` and `key_url`.

### Guardrails (`guardrail-wires`)

- A message to another conversation is checked against who reads that conversation. When someone
  there would learn something they are not part of, or nobody knows who reads it, the owner gets one
  approval card with the place and the text; anyone else is refused.
- Plugin hooks work: a plugin that declares `guardrails.before_action` is asked through the new
  Waist-2 method `hook/decide` before an allowed action is sent, and can stop it. All hooks on one
  action are asked at once, each within its `timeout_ms`. `on_failure = "allow" | "deny"` says what
  happens without an answer.
- Fixed: an account linked without `retroactive_merge` could see what its person said elsewhere
  before the link.
- Capabilities can declare `handles_credentials_or_money`; the owner approves every use.
- **Breaking:** risk follows only what a capability declares, never its name. A capability without a
  `kind` counts as changing state, so it needs approval in a turn that contains outside text. Plugins
  should declare `kind = "read"` on tools that only read. The `kind` in `mono.plugin.toml` now reaches
  Guardrails; leaving it out no longer means `read`.
- **Breaking:** the 30-second approval applies to capabilities with a `sensed_effect` or an embodied
  place, no longer to names containing `actuator` or `ros2`.
- **Breaking:** a plugin whose `[contributes]` does not parse (for example an unknown hook event) fails
  to start and shows the reason. It was ignored before.
- **Breaking:** removed `SecondaryDoorHook`, `ActionRiskMetadata`, `narrow_hook_decision`, the reason
  `hook_widening_overridden` and `IdentityResolver::can_access_historical_actor_item`.

### New look and shell (`ui-foundation`)

- One chat list for all assistants, grouped as "Waiting for you", "Pinned", "Today", "Last 7 days"
  and "Older". A row shows one state: waiting, working or new reply. With two or more assistants a
  filter appears above the list, and a new chat lets you choose the assistant in its header.
- One side panel with tabs shows plugin panels (`chat_panels`), plugin sidebar views and file
  previews. On phones it covers the chat. Its button is there only when there is something to show.
- The open chat, the settings section and the panel tab are part of the address. Reloading brings
  them back, and the browser's Back button closes the panel or settings.
- A lost connection shows a notice above the composer. The permanent status line is gone.
- New colours for light and dark (tested for contrast), one set of buttons, fields, switches, tabs,
  menus and dialogs with keyboard support, and JetBrains Mono for code.
- The global event stream announces `question.created` when an assistant asks something.
- Fixed: deleting an assistant in the WebUI failed with HTTP 400.
- Fixed: a reply read while it was written came back as a new reply after a reload.
- A manifest that cannot be read is reported in the server output instead of being skipped silently.
- **Breaking:** the plugin surface `right_panels` is gone; declare `chat_panels`. A manifest with an
  unknown `[contributes.ui]` surface is refused, and the error names that surface.
- **Breaking:** the token names sent in `mono:theme` are `canvas`, `sidebar`, `surface`, `surface2`,
  `hover`, `fg`, `fg2`, `mutedfg`, `border`, `borderstrong`, `control`, `accent`, `accentfg`, `ok`,
  `warn`, `err`, `diffadd` and `diffremove`.
- **Breaking:** `@monoharness/kit` no longer exports `NewBotModal`, `EditBotModal` (use
  `AssistantForm`), `Modal` (use `Dialog`), `DelegationsDrawer` from the barrel, `BotIdenticon`,
  `BrandSymbolForTheme`, the brand constants, the motion presets, `./kit/PluginSurfaces` (`Chat` renders
  the panel) or the `Button` variants `secondary` and `link`.
### Unused code removal (`remove-unused-code`)

- Removed unused functions across the runtime crates along with their dead helpers, fields, and
  tests that only exercised them; moved tests asserting user-visible behaviour to production paths.
- Connected on-demand plugin activation (`PluginSupervisor::should_activate_for` / `activate_for`)
  for `on_capability`, `on_place`, and `on_ui` events (starts enabled stopped plugins once per
  concurrent burst, after Guardrails/approval, with a bounded wait; ignores disabled, unmatched, and
  crashed-out plugins; refuses once on failure or timeout without queueing).
- Verified sealed shard `blake3` checksums (`verify_shard_checksum`) once per
  `(canonical_path, blake3_hex)` per process before first read; a mismatch reports the damaged
  shard by name instead of reading silently.
- **Breaking:** configuration files containing role `settings` (`[roles.<name>.settings]`) are now
  refused with `ConfigError::RemovedKey` naming `roles.<name>.settings`.
- **Breaking:** removed `InteractionSession.soul_id` and `InteractionManager::set_soul` (nothing in
  production ever set it; interaction handlers use the default soul).
- Kept `ModelCallFailure::output_format_record` and `ModelCallFailure::to_core_input` (still called
  by `crates/lab`); `add_secondary_hook` was already absent.

### CI & Developer Experience (`line-budget-report`)

- Turned `scripts/check-line-budget.py` into a non-blocking production line-count report comparing
  each crate and `web/src` against `git merge-base HEAD origin/main` (falling back to `main`, then
  no delta). Removed `ci/line-budget.json` and `--update-baseline`; offline eval gates (privacy,
  recall, speak/silent, cost) remain blocking.
- **Breaking:** `@monoharness/kit` no longer exports `./kit/ArtifactSplitPane` (the component moved
  to the workspace plugin). `scripts/check-architecture.py` now fails when a `kit/` shim import or
  package export points to a missing file.
- `@monoharness/kit` exports `./kit/PluginSurfaces`: the plugin chat panel host and the `mono:preview`
  file preview in one component, so every app shell (local WebUI, MonoSaaS) renders the same
  plugin UI surfaces.
- Plugin iframe and blob URLs go through `prefixApiUrl`, so plugin panels, message parts and
  downloads work behind a hosted API base path (MonoSaaS `/api/harness`).
- **Breaking:** `mono:preview` takes a blob `handle` instead of a `streamUrl`. The host builds
  `/api/plugins/{id}/blob/{handle}` itself, so a plugin can only preview its own blobs and previews
  work behind a hosted base path.

### Several souls in one process

- Fixed: with two souls, the chat of the soul that spoke second hung for 120 s and ended with
  `provider_timeout`. Each soul numbered its actions `act-1`, `act-2`, … and the gateway took the
  second soul's receipt for a duplicate. Body crashes, background-job completions, approvals marked
  as expired in the WebUI, and plugins that deduplicate by `action_id` mixed souls up the same way.
- **Breaking:** action ids are unique across souls. A created soul's actions are `act-{soul}-{n}`;
  the default soul keeps `act-{n}`.
- **Breaking:** `ActionSettlementTracker::is_settled` is replaced by `is_pending`. The gateway no
  longer keeps the receipt of every settled action in memory.
- Fixed: the model menu shows the provider logo for aliases that start with the vendor, such as
  `z-ai-glm-5.3-free`. Brands are matched on whole tokens, so a name that only contains a brand
  name no longer gets its logo.

### Restarting in the middle of a turn (`resume-turns-after-restart`)

- Fixed: when the process stopped during a turn, the turn never ended and never answered. It now goes
  on by itself at the next start, in the same conversation, and the chat shows it running. A message
  that was recorded but not handled yet is answered too.
- Actions that were running are never sent again. Their plugin is asked once (`state/query`, 5 s); if
  nobody can tell, the receipt is `unknown` with reason `interrupted_by_restart`, the prompt says that
  the process restarted, and the model decides. Turns that wait for an approval or an answer keep
  waiting.
- A turn interrupted twice without progress ends as failed with reason `restart_loop`.
- **Breaking:** core has `Input::ResumeTurns` and `Effect::AskOutcome`; `RecoveryReport` has
  `interrupted`, and `Core::open` no longer marks unanswered addressed messages as processed. The
  outcome of a turn's action can be `unknown` in its `turn.settled` marker (it was `failed`).
- Stop and stored turn views find their turn without reading the whole event log.
- A model server that ignores `stream: true` and sends one ordinary answer is no longer asked twice:
  the answer is used. If it is longer than 4 KiB the first call is repeated once without streaming,
  and later calls to that endpoint do not ask for a stream.

### Stopping a turn (`stop-reaches-plugins`)

- Fixed: Stop ended the turn and the model call but not the work a plugin was doing, so a shell
  command kept running. Every unfinished action of the stopped turn now settles once as
  `canceled_by_core`, and its plugin gets `action/cancel`. Stop does not wait for the plugin.
- Fixed: a request that waited for approval could still be approved after its turn was stopped.
- **Breaking:** core steps can return `Effect::Cancel { action_id }`. A receipt for an action of a
  stopped turn is refused as a duplicate. `BodyRouter::cancel_action_on_body` is replaced by
  `spawn_cancel_action`, and `ActionSettlementTracker::register_pending` returns `None` for an
  action that was cancelled before it reached a body.
- Fixed: stopping one chat also stopped the model call of the same assistant's other chats, which
  then ended with an error.
- Fixed: a stopped turn showed "Provider error" and was gone after a reload. It now ends as
  `interrupted`, keeps its partial text and steps, and shows no error.
- The gateway forgets which soul owns an action once the action is settled, so that index no longer
  grows for as long as the process runs.

### Turns that are true and safe to approve (`ui-turn`, server side)

- `GET /api/approvals` and the turn's `approval` part state what will run, read from the held
  action: `kind`, `label`, `subject` (when the action has exactly one text argument) and the full
  `arguments`. The approval bar shows the exact command next to the model's sentence. A request
  that cannot be displayed (`displayable: false`) cannot be allowed (`approval_not_displayable`).
- Held actions are steps of their turn from the moment they are held, with their final result:
  completed, failed, denied or cancelled.
- The parts of an ended turn are kept in the event log (`Input::RecordTurnView`, marker
  `turn.view`), so a reloaded turn shows the same steps, reasoning and changed files as the live
  one, always in a single assistant message. A hard forget erases them with the person's events.
- Regenerate replaces the last reply in the history as well: a reload shows the question once, with
  the new reply. `POST /api/sessions/{place}/chat` takes the replaced turn as `replaces_turn`;
  that turn stays in the event log.
- Replies stream for every model. A model without declared reasoning support is asked to stream
  too, and a reply written as plain text next to native tool calls is shown while it is written;
  before, only the structured form was.
- **Breaking:** `DraftExtractor::new` takes whether plain text may be shown,
  `turn_cancel_soul`/`cancel_turn_for_soul` take an optional place, and
  `TurnRegistry::cancel_reasoning_for_soul` is now `cancel_reasoning_for`.

### The turn and the composer (`ui-turn`, `ui-composer`)

- A working turn has one quiet status line that names what happens now. Finished steps fold into one
  line ("Read 3 items, ran 2 commands · 1 didn't work"); a click shows each step, the exact command
  and its raw output. The plan sits at the composer while the turn works and in the turn afterwards.
- A request to approve is joined to the composer and shows the exact command, never cut, and every
  other argument. Enter alone never allows. Typing an answer denies the request and sends the text
  as a message. The approvals and handoffs drawers are gone.
- A failure names its cause and the next step (update the key, change the model, continue). Stopping
  is not an error: the turn says whether something was changed and offers to continue.
- Messages written while the assistant works are queued per chat and sent one by one after an
  answer; "Send now" stops the turn first. Unsent text is kept per chat, also after a reload.
- One popover for the model, grouped by account, with only the thinking levels the model declares.
  The permission button says what the server does in each mode.
- Capability manifests can name the `subject` argument and their step sentences per language
  (`activity.<locale> = { running, done }`).
- An action refused by a rule before it started is now a step of its turn, marked as blocked.
- Fixed: a wrong key sent the message twice, and the history kept both.
- Fixed: without a time limit, a model call later in a turn (after a background job, for example)
  panicked and was retried.
- Fixed: a request showed in the wrong chat, or nowhere, when the action's target was not a chat.
  `GET /api/approvals` now returns the asking `chat`. The internal place `cap:…` is no longer listed
  as a chat.
- **Breaking:** `POST /api/approvals/{id}/resolve` from the web client sends `{ approved, reason? }`;
  `approval/resolve` (Waist-2) takes an optional `reason`.
- **Breaking:** `/api/plugins` no longer returns `capability_meta`, and tool parts carry `action`
  (`kind`, `label`, `subject`, `activity`) instead of `label_i18n` and `completed_label_i18n`.
- **Breaking:** `@monoharness/kit` no longer exports `ApprovalsDrawer`, `SourcePills`,
  `ContinuumLoader`, `sourceDomains`, `useElapsedSeconds` and the entry `./kit/Drawers`.

### Provider presets, discovery & output limits (`provider-presets-and-discovery`, `model-call-guardrails`)

- **Settings → AI Providers** now renders each provider as a collapsible folder with a provider
  on/off toggle and per-model toggles backed by `GET /api/providers/{id}/models` and
  `PATCH /api/providers/{id}/models`.
- Enabling a discovered model writes a new immutable alias to `models.toml` and updates sibling
  `models.lock` without mutating existing locked fingerprints; disabling retires the alias so the
  lock remains valid.
- OpenAI-compatible `/models` discovery now extracts `default_max_output_tokens` and
  `max_output_tokens` (including `top_provider.max_completion_tokens`). Outgoing requests use the
  cached provider output limit when no explicit `model.max_output_tokens` is configured.

### First-run & WebUI (`out-of-box-first-run`)

- Runtime WebUI discovery now checks `MONOHARNESS_WEB_DIR`, the build checkout's `web/dist`
  (when the embedded bundle is only the placeholder), and a `web` folder next to the executable;
  if none contains a built SPA, the server serves a fix-it page explaining how to build or point to
  one.
- Release workflow verifies that `web/dist/index.html` is not the placeholder page before
  building `monoharness-cli`.
- First run writes an initial empty `models.toml` and sets `[registry] path = "models.toml"` in
  `monoharness.toml` only when absent; existing user-edited files are never overwritten.
- `builtin-concierge` reports `model.configured: false` and a clear `"No model configured yet"`
  message in `system.status_diagnose` when no registry is loaded.
- WebUI `AuthGate` maps server auth error codes (`boot_link_required`, `invalid_credentials`,
  `rate_limited`, `already_registered`, `invalid_username`, `invalid_password`, `hosted_mode`) to
  distinct English and Indonesian messages instead of always showing "Invalid username or password".

### Breaking changes

- Commands of an assistant (`workspace.run`) run confined where the computer can do it (Linux with `bwrap`): they write only in their folder, see neither credentials nor the data of MonoHarness, and have no network. Their changes can be undone, so they run without a question. `workspace.run_online` has network and `.git`. `environment_mode` is now `sandbox` by default and does what it says; `local` keeps commands without limits.
- `system.plugin_catalog` is gone: `harness.state` and `system.plugin_manage` name the plugins that can be had, by id only, so that the words of a catalog never steer an assistant.
- A new installation starts with "Approve for me": assistants do what they are asked without a question at each step. They ask for big things such as a new plugin, and before a risky step that comes after reading a page, a file or a message; risky requests of other people stay blocked. Choose "Strict" in the profile of an assistant to be asked. Existing settings stay as they are.
- `POST /api/sessions/{place}/welcome` lets the main assistant speak first to somebody who just arrived, and takes over the language and the time zone of the device.
- A group chooses who answers from what was said before: one, several, all or nobody. The route of a message can have `why: "nobody"` with an empty `to`, and there is no upper limit of three.
- An assistant is reminded of messages word for word only from the same group, or from private chats when it is in one. Other groups give it only their summaries. `RecallQuery` has the new field `verbatim`.
- A plugin names the files it stores: `blob/put` takes `filename` and `mime_type` in `headers.meta`, and the attachment keeps both.
- The Workspace plugin has one tab, "Workspace"; what an assistant made is listed in the tab "Files". A panel view can say `under = "files"`.
- `GET /api/sessions/{place}/messages` gives the last page of a chat, not the whole chat. `older` in the answer goes back as `before` to get the page before it.
- The default assistant is called "Mono" (`soul.name`); a home that names it keeps its name.

Plugin catalog from URL (`plugin-catalog-url`):

- Removed the embedded `official-catalog.json`, `gateway::plugin_presets`, built-in binary
  discovery (near executable / workspace `target/`), `official_release_repo`,
  `official_plugin_icon_svg`, `auto_register_preset`, and `ConfigSchema::plugin_presets`.
  The kernel no longer knows any plugin IDs or embeds any default catalog URL.
- Added optional `plugin_catalog_url` config key (empty by default). When configured,
  `marketplace.catalog`, `marketplace.info`, `monoharness plugin catalog`, and the WebUI Plugins
  tab fetch and validate a `schema_version: 2` JSON catalog (`https://` only except loopback,
  timeout, 1 MiB cap, disk cache fallback).
- Concierge `system.plugin_manage` no longer auto-registers uninstalled plugins; `enable`,
  `start`, and `setup` return `NOT_INSTALLED` with an install hint instead.
- `InstallProvenance` now uses `github` and `local` (removed `official`).
- Removed building plugins from source: `install_from_github_source`, `install_via_github`,
  `plugin_source_root`, CLI `plugin install --from-source`, and the `from_source` option in
  `marketplace.install`, `/api/plugins/install`, and the WebUI Plugins tab. Plugins are
  installed only from prebuilt GitHub releases (`SHA256SUMS.txt`-verified) or local binary paths.

Extension API (`extension-api`):

- Removed `presentation="artifact"` from `chat.send_media` in the kernel (`web_body` schema
  description and receipt stamping). `chat.send_media` is for in-chat delivery only
  (`presentation="inline"`). Durable deliverables are stored by plugin tools and rendered via
  receipt `ui_parts` (`plugin:<plugin_id>/<kind>`).

Pre-release policy: no backward compatibility, no migration or adapter code. Chat data from before this
release is reset on rollout (delete `web_turn_traces.json`; for MonoSaaS run
`qa/parity/run-parity.sh reset` and recreate tenant data).

Guardrails two trust levels & plain policy table (`guardrails-two-trust-levels`):

- `Taint::Provisional` is removed from `protocol::facts::Taint` (now strictly two levels:
  `Untrusted < Trusted`). Wire JSON no longer accepts `"provisional"`, binary event taint codes
  are `0 = Untrusted, 1 = Trusted`, and `ProvenanceFrame::Provisional` / `"[PROVISIONAL]"` are
  removed. All previous provisional sites fail closed to `Taint::Untrusted`; persisted events
  containing `Provisional` are reset without migration.
- Replaced `cedar-policy` and `cedar-policy-symcc` (cvc5), `DEFAULT_CEDAR_POLICIES`,
  `DEFAULT_CEDAR_SCHEMA`, `ProofStatus`, `SymccProofReport`, `PolicyError::SolverUnavailable`,
  `CedarRule`, `extract_cedar_rule_summaries`, `default.cedar`, and `default.cedarschema` with a
  plain deterministic `PolicyBundle` allow/ask/deny table (`DEFAULT_POLICY_RULES`, `PolicyEffect`,
  `Decision`) encoding all 9 rules with Absolute Line 1 enforced directly in Rust before any table
  lookup. Inspector JSON removes `symcc_proof`.

Plugin / MCP separation (`plugin-mcp-separation`):

- Built-in plugin preset `mcp-bridge` (`body-mcp-bridge`, `AMQStudio/mono-mcp-bridge`) is removed
  from `BUILTIN_PLUGIN_SPECS`, `OFFICIAL_PLUGIN_RELEASE_REPOS`, `official_plugin_icon_svg`, and
  the WebUI mock marketplace catalog. Old `[plugins.mcp-bridge]` entries are not migrated and are
  reset; configure MCP servers directly under `[mcp_servers.<id>]` (`transport`, `command`,
  `args`, `url`, `env`, `headers`, `assistant_scope`, `enabled`).
- Added direct gateway MCP client (`gateway::mcp_client`) for `tools/list`, `tools/call`,
  `resources/list`, `resources/read`, and optional MCP Apps UI metadata (`_meta.ui.resourceUri`)
  with every tool call gated by Guardrails, plus `GET /api/mcp-servers` and a separate **MCP
  Servers** tab in `PluginsDirectoryPage`.

Extension API & plugin-neutral kernel (`extension-api`):

- Manifest `[ui]` is renamed to `[contributes.ui]` with three new contribution points:
  `chat_panels`, `message_parts`, and `composer_actions`. Added `[contributes.capabilities.<id>]`
  (`kind = "read" | "write" | "exec" | "network"`, `spill = true|false`, `label`),
  `[contributes.channel]` (`place_prefixes`, `text_path`), `[contributes.events]` (`observe`,
  time-bounded narrowing `hooks`), and `activation_events` (`on_startup`, `on_capability:<id>`,
  `on_place:<prefix>`, `on_ui:<surface>`).
- Added generic blob download route `GET /api/plugins/{id}/blob/{handle}` with HTTP `Range`
  (`206 Partial Content`) support and fail-closed `503 plugin_unavailable` when offline.
- Removed plugin-specific routes (`/api/artifacts*`, `/api/workspace/file`), `ArtifactStore`
  (`web_artifacts.json`), `ArtifactSplitPane`, `WorkspaceFilesPanel`, `InlineAssetCards`,
  `workspaceAssets`, and `BUILTIN_PLUGIN_SPECS`. Official plugin presets, release repos, and icons
  are read solely from `official-catalog.json`.
- Renamed the internal kernel spillover-reader tool from `artifact.read` to `receipt.read` so it
  does not collide with plugin capability namespaces.
- Session deletion now emits `session.deleted` to plugins subscribed via `[contributes.events].observe`
  instead of invoking plugin capabilities from the web shell.
- Added plugin neutrality enforcement to `scripts/check-architecture.py` (with unit tests in
  `scripts/test_check_architecture.py`).

Workspace pruning (`prune-workspace`):

- `crates/lab` (`monoharness-lab`) is now a standalone Cargo workspace excluded from the root
  workspace members and standard CI builds.
- Embedder config value `embed.backend = "none"` (`EmbedBackendKind::None`) and the
  `NoneEmbedder`, `ScriptedEmbedder`, and `EmbeddingGemma300mEmbedder` (plus
  `EmbeddingGemma300mConfig`) types are removed. Use `hash`, `embeddinggemma2_http`,
  `embeddinggemma2_stdio`, `embeddinggemma2_remote`, or `openai_compatible`.
- Vector index backends `HnswRsVectorIndex`, `UsearchVectorIndex`, `UsearchQuantization`, the
  `monoharness-store/usearch` Cargo feature, the `usearch` / `hnsw_rs` workspace dependencies,
  `VectorBackendKind`, `VectorBackendConfig`, `StoreConfig::vector_backend`,
  `StoreConfig::with_vector_backend`, `SegmentedStore::vector_backend_kind`, and
  `build_vector_index` are removed. `BruteForceFlatIndex` is the sole `VectorIndex` backend.
- `InfoGapClassifier` (`info_gap_clf`, `InfoGapError`, `InfoGapEvaluation`) moved out of
  `monoharness-reason` into `monoharness-lab` because only Lab calls it.

Commitment single book (`commitment-single-book`):

- Removed unused calibrators and statistics from `monoharness-core`'s `ExpectationBook`:
  `WakeGateCalibrator`, `ConditionVerdictRecord`, `PlaceDistanceStats`, `ContentMissReport`,
  `ResponseLatencyTracker`, `LatencySketch` (deleted `crates/core/src/expectations/patience_sketch.rs`),
  and `Core::try_adopt_wake_gate_upper_band`. Response/silence windows now use body-declared
  `typical_latency_ms` or fixed `DEFAULT_PATIENCE_MS`, and free-text condition classification uses
  fixed `DEFAULT_WAKE_GATE_LO` (`0.35`). `ExpectationBook` snapshot encoding changes accordingly;
  old snapshots are reset.
- Removed duplicate pending approval maps (`pending`, `pending_actions`, `pending_taints`,
  `pending_embodied`) and methods (`pending`, `pending_action`, `pending_taint`,
  `pending_is_embodied`, `remember_held_action`) from `monoharness-valve::ApprovalManager`.
  `ApprovalManager` retains grant verification, single-use consumption, and anti-flood quotas;
  `project_pending_approvals_from_events` provides the shared event-sourced projection for
  `Valve::replay_from_events`, `gateway::governance::approvals`, and CLI.
- Removed the separate concierge `schedules.json` file store (`load_schedules_sync`,
  `save_schedules_sync`, `list_persisted_schedules`); concierge schedules now live as
  `ExpectKind::Monitor` records with `RecurrenceSpec` and IANA timezone inside `ExpectationBook`
  (exposed via `monoharness_gateway::list_schedules`). Existing `schedules.json` files are not
  migrated.
- Removed `promises_from_events` raw event-log rescanning from `crates/web/src/routes/promises.rs`.
  `/api/promises`, `/api/jobs`, and session bell projections read directly from the core
  `ExpectationBook` (`promises.list` and `list_schedules`).
- Delegation waits (`gateway::owner::delegations`) live only as `ExpectKind::Wait` records in
  `ExpectationBook`; timeout and cancel go through the book's due-time path.
- User questions (`crates/web/src/working_context.rs`, `crates/web/src/routes/questions.rs`) live
  only as `ExpectKind::Response` records (`question:` condition prefix) in `ExpectationBook`.
  `PendingQuestionRegistry` now stores only live turn wakers (`oneshot::Sender<QuestionOutcome>`)
  keyed by expectation id; removed `ask`, `register_card`, `reply`, `dismiss`, `cancel_for_turn`,
  `get`, and `list` from web state. Answering or dismissing settles the book record, rejects
  duplicates with `409 Conflict`, wakes a waiting turn if live, and starts a normal turn after a
  restart.

Memory auto-injection (`memory-auto-injection`):

- The model-callable `memory.recall` tool and `crates/core/src/turn/context_emit/memory_recall.rs`
  are removed from tool disclosure, action dispatch, prompt contracts, Valve exemptions, and Web
  turn tracking. Memory recall is now performed automatically by Core only on head turn start,
  thread task start, and new thread messages (not on tool-receipt continuation steps).
- `AutoRecallTriggerState`, `Core::auto_recall_state`, `CoreState::auto_recall_states`,
  `CoreSelfSnapshot::auto_recall_state`, and `RenderExtras::auto_recall_override` are removed.
  Snapshot format changes; old snapshots are reset.
- `[RECALLED]` is appended at the end of rendered working context (after `[TRIGGER]`) with
  minimum relevance filtering, active-context `EventId` deduplication, and context-window-scaled
  limits. Golden prompts in `crates/reason/tests/golden_prompt.*.txt` updated accordingly.

Client-only turn fold (`client-only-turn-fold`):

- Removed server-side fold types and functions (`TurnView`, `apply`, `fold`, `compact`,
  `resync_envelope`) from `monoharness_web::turn_fold` and `Part::close`.
- Removed `web_turn_traces.json` persistence, `TurnTrace`, `MAX_TRACES_PER_PLACE`,
  `ActiveTurnRegistry::live_turn`, `traces_for_place`, `traces_since`, and
  `merge_traces_into_messages`.
- `GET /api/sessions/{place}/messages` now overlays durable `events: TurnEnvelope[]` on active
  turn assistant messages instead of server-folded `TurnView` projections; `web/src/api/normalize.ts`
  and `web/src/store.ts` fold them via the single TypeScript `foldTurn` implementation.
- `GET /api/turns/{turn_id}/stream?after=<seq>` replays durable envelopes directly from the
  retained log without emitting server-folded `resync` views.

Serde state codecs (`serde-state-codecs`):

- Replaced all hand-written binary codecs in `monoharness-core` (`BinWriter`, `BinReader`,
  `event::codec_{percept,turn,governance}`, `state::snapshot::{core,books,tail}`, and manual
  encode/decode helpers in `expectations` and `working_memory`) with `#[derive(Serialize, Deserialize)]`
  and MessagePack (`rmp-serde::to_vec_named` / struct-as-map), preserving all existing `serde`
  attributes (`#[serde(tag = ...)]`, `skip_serializing_if`) and the JSON wire shape used by the
  web API.
- Event records (`MGEV`) now use version `3` with frame layout
  `[4-byte magic b"MGEV"][u16 LE format_version][rmp_serde(EventRecord)]`. Legacy `v1`/`v2` event
  records are no longer upcast and fail closed with `EventFormatError::UnsupportedLegacyVersion`.
  `EventRecord::encode_v1_bytes` is removed.
- Snapshots (`MGSN`) now use version `18` with frame layout
  `[4-byte magic b"MGSN"][u16 LE format_version][32-byte blake3 checksum][rmp_serde(CoreState)]`.
  Legacy snapshot versions (`<= 17`), bad magic, checksum mismatches, corrupt bodies, and trailing
  bytes fail closed with `EventFormatError::MalformedRecord`. Old event logs and snapshots are
  reset on rollout.

Task reports (`task-report`):

- Added structured `TaskReport`, `TaskReportStatus`, `TaskArtifact`, and `TaskLesson` types in
  `monoharness-protocol`, and deterministic `build_fallback_task_report` in `monoharness-core`
  (builds an `incomplete` report with last tool call, recorded artifacts, and `event_refs` from
  the log with no model call). Background completion markers (`turn.background_completed`) now
  carry a `report` object.
- Replaced flat `result_summary` on `gateway::souls::DelegationTask` and `JournalRecord::TaskState`
  with `report: Option<TaskReport>`. WebUI `Delegation` type now carries `report?: TaskReport`
  instead of `result_summary?: string`. Old delegation journals are reset without migration.

Sleep scheduling (`sleep-schedule`):

- `EventDetail::SleepRun` now includes `episodes_processed: u64` and `cost_usd: f64` (binary codec
  updated). `gateway::governance::activity` emits one activity row per completed sleep run.
- `CoreConfig` adds `sleep_enabled: bool` (default `true`, the sole user-facing switch).
  `core::consolidation::evaluate_sleep_trigger` now uses `last_sleep_ms` with
  `is_night_fallback_due` (24 h without sleep + 03:00 local window + pending episodes) and defines
  `NIGHT_FALLBACK_INTERVAL_MS`, `NIGHT_FALLBACK_HOUR`, and `DEFAULT_SLEEP_DAILY_COST_CAP_USD`.

Valve refusals (`valve-self-receipt-taint`):

- A turn that stops after the same action is refused twice ends with the new error code
  `action_refused` (web turn error) instead of `turn_failed`. Refusal receipts from a door now
  persist `reason_code` (the rule) and a `detail` explanation.

Turn event & parts model (`unify-turn-event-parts`):

- **New SSE contract for chat turns.** Every frame of `POST /api/sessions/{place}/chat` and
  `GET /api/turns/{turn_id}/stream` is a `{v: 2, turn_id, seq, ts, ev}` envelope with
  `ev.type` in `turn.status`, `part.upsert`, `part.delta`, `turn.activity`, `session.title`,
  `resync`. `seq` counts durable events only (`turn.status`, `part.upsert`) and is the SSE `id:`;
  ephemeral frames have no `id:`. The old events (`turn_started`, `turn_part`, `delta`,
  `reasoning`, `phase`, `tool_call`, `tool_result`, `bg_*`, `task_update`, `question_*`,
  `media`, `approval_requested`, `turn_exit`, `error`, `done`) are removed.
- **Cursor resume.** `GET /api/turns/{turn_id}/stream` accepts `?after=<seq>` (or `Last-Event-ID`);
  an uncovered cursor or a lagged receiver yields one `resync` with the full view. The kit always
  sends `?after=`.
- **`GET /api/sessions/{place}/messages`** assistant messages are `{id, role, turn_id, status,
  parts, meta}`; `reasoning`, `tool_calls`, `steps`, `bg_tasks`, `tasks`, `questions`,
  `exit_reason`, `duration_ms`, `error*` are no longer sent (timing and the terminal error live in
  `meta`). A running turn is overlaid from the live registry view, so history during a turn already
  has its parts.
- **Closed `Part` union and `ToolState`** (`pending | running | awaiting_approval | completed |
  error | denied | cancelled`); free-form tool status strings are removed. A terminal status turns
  every unfinished part into `incomplete` (`cancelled` / `turn_failed`).
- **HITL no longer closes the stream.** Parking for approval, a question or a background job is
  `turn.status = requires_action` with a `reason`; the stream stays open until a terminal status
  (the server may close an idle connection after 10 minutes without changing the turn). The
  global `turn.resumed` event is removed. Pending question/approval parts settle to
  `cancelled`/`expired` when the turn is cancelled or terminal.
- **`GET /api/turns/active`** returns `{turn_id, soul_id, place, started_at_ms, status, reason?,
  activity?, finished_at_ms?, is_tombstone}`; `phase`, `thinking_chunks` and `draft_text` are removed.
- **Persistence.** `web_turn_traces.json` stores turn metadata plus the compacted durable log
  (`TurnTrace { turn_id, soul_id, place, user_text, started_at, finished_at, duration_ms, log }`);
  the old `parts`, `assistant_text`, `reasoning`, `tool_calls`, `steps`, `bg_tasks`, `tasks`,
  `error*` fields are removed.
- **Kit (`web/`)**: one message model `{status, parts}` and one renderer; removed `orderedTurnId`,
  `retryFallbackText`, `mergeOrderedReasoning`, `ThinkingTimeline`, `LiveTurnActivity`, `toChatEvent`.
  The embedded kit and the binary must be released together (MonoSaaS bumps the kit pin and
  `deploy/runtime-manifest.json` in one rollout).

Per-turn metrics (`turn.metrics`):

- **Canonical token definition.** `TokenUsage.input_tokens` includes cached tokens for every
  dialect (Messages-API: `input + cache_read + cache_creation`); `cached_tokens` is the subset and
  is `None` (not 0) when the provider does not report it.
- **OpenAI-compatible compat fallback** keeps `stream_options.include_usage` until the last
  resort (level 3), so streamed calls keep reporting usage after an HTTP 400 downgrade.
- New operator route `GET /api/turns/metrics?since=<ms>[&soul_id=][&place=]` (NDJSON, owner auth,
  not proxied by MonoSaaS). New `PreviewEvent::ModelCall` on the preview hub.

Model registry (`model-alias-provider-registry`):

- **HTTP 400/422 auto-escalation removed.** `compat_level` (0-3), `MAX_COMPAT_LEVEL`,
  `compat_fallback_on_400` and the 400/422 "strip native tools and retry" path are gone. A
  provider rejection now fails the call as the new `ProviderFailureClass::InvalidRequest`
  (`invalid_request`, HTTP 400) naming the provider, the rejected field and the flag to change; the
  payload is never rewritten, and `tools` / `reasoning_effort` are never dropped silently. Wire
  shape comes only from declared flags (`send_reasoning_body`, `omit_response_format`,
  `output_limit_param`, `omit_output_limit_for_reasoning`, `parallel_tool_calls`). Plain 4xx
  (`400`/`422`) used to classify as `invalid_output` and now classify as `invalid_request`.
- **Hand-rolled `OpenAiModelProvider` / `OpenAiModelConfig` deleted** (`model/openai.rs`, about
  2.3k lines); every OpenAI-compatible call goes through `GenAiModelProvider` (genai 0.7). The
  provider-agnostic settings types moved to `model/common.rs`. The lab uses the same provider.
  `usage_paths` (custom usage JSON paths) are no longer applied; token usage is read by genai
  (`prompt_tokens_details.cached_tokens` and `completion_tokens_details.reasoning_tokens`, `null`
  when absent). `OpenAiTelemetrySnapshot` is replaced by `GenAiTelemetrySnapshot`
  (`retries_total`, `rate_limit_hits`).
- **New `models.toml` registry** (`docs/model-registry.md`, `models.example.toml`): immutable model
  aliases, ordered routes, per-provider behavior flags, `models.lock` identity guard and
  `monoharness registry check`. The registry reader, validation, atomic reload and genai
  `ServiceTargetResolver` are in `monoharness-reason`.
- **Gateway cutover: the registry is the single source of providers and models.** `[registry]
  path` (relative to `monoharness.toml`) names the `models.toml`; `[model] alias` (and
  `[model.purposes.<purpose>] alias`) select an alias; failover policy moved to
  `[registry.fallback]` (`failure_threshold`, `cooldown_secs`, `backoff_base_ms`, `max_retries`).
  Failover only happens between the ordered routes of the same alias, and usage records the alias
  (never the upstream id) with the provider that served the call. There is no migration: the
  legacy keys are rejected at load with a `config key ... was removed` error. **Removed:**
  `[providers.custom.*]`, `[providers]` (`enabled`, per-provider `managed`/`display_name`),
  `[model] provider`, `[model] model`, `[model.provider_options]`, `[model.fallback]` (including
  `targets`), `[models.preferences]` / `[model.preferences]` and `ModelPreference`,
  `[model.purposes.<purpose>] provider|model`, `[model.prices."<provider>/<model>"]` (now keyed by
  alias), the legacy `openai_compatible` endpoint/key migration (`LegacyMigration`), and
  `ModelProviderKind`. Without `[registry] path` the gateway serves only an injected (scripted)
  provider and `serve` refuses to start. Souls pin `model.alias` (or a bare alias string); upstream
  ids (`vendor/model:tag`) are rejected. The admin/web provider and model surface changed:
  `GET /api/models` returns aliases (`alias`, `display_name`, `efforts`, `supports_reasoning`,
  `floating`, `retired`, `retired_message`, `current`) and never upstream ids or routes;
  `GET /api/providers` lists the registry providers with key state; `POST /api/providers/{id}/secret`
  only accepts registry providers. Removed: `POST /api/providers/custom`, `PUT|DELETE
  /api/providers/{id}`, `/api/providers/{id}/toggle|test|models`, `/api/models/preferences`, the
  `models.discover` and `providers.test` admin methods, `soul create --provider`, and the setup
  `provider` pin (setup now takes `alias`). `model.model` in the Valve non-sensitive key list is
  now `model.alias`; `registry.path` is security sensitive.
- **Usage and turn metrics record the serving route.** Usage rows (`usage.get`, persisted
  `ModelCall` events) and the `turn.metrics` part / preview `ModelCall` event carry the alias
  (`model`), the registry `provider` and the new `upstream_model` of the route that actually served
  the call. The built-in provider catalog (`catalog.toml`), the `/models` discovery cache and the
  models.dev effort registry are removed: preview eligibility for reasoning drafts reads the
  route's `capabilities.reasoning`, and the context window comes from the new optional
  `context_window` (model or route override) in `models.toml`. The secret presence map no longer
  lists built-in provider ids and `ProviderSecrets::api_key_for` / `supported_efforts_for_model`
  were deleted.
- **WebUI follows the registry.** The composer model picker, the assistant editor and Settings ->
  AI Model list registry aliases by `display_name` (retired aliases hidden, floating ones marked)
  and store only the alias: picking one in the composer pins `model.alias` on the active soul, so
  it survives a reload. Settings -> AI Providers is a read-only view of the registry providers
  with key state (saved / from environment / missing / keyless) plus the write-only key field.
  Removed from the WebUI: custom providers, connection tests, model
  discovery/refresh, per-model "show in selector" and default-effort preferences, the hand-written
  purpose routing / fallback targets form (purposes and `[registry.fallback]` stay in the schema
  form), and the setup wizard's "Test connection" (the button is now "Save & start").
- **Registry providers carry `enabled` (`provider-presets-and-discovery`).**
  `enabled = false` on `[providers.<id>]` in `models.toml` (default `true`) switches the provider
  off: it is never routed, requires no key, and aliases served only by disabled providers disappear
  from `GET /api/models` and the model picker. `PATCH /api/providers/{id}` `{enabled}` writes the
  flag and `GET /api/providers` reports it. Registries without the key behave as before.
- **Fix:** extra and conversation headers (`[model.extra_headers]`) were dropped for keyless
  registry routes (genai replaces all headers when an `AuthData::RequestOverride` is used); the
  resolver now reads the per-request headers from the executing task.

Config parser (`monoharness.toml`):

- **Wrong-type errors read differently.** The parser now reads the file with serde, so a value of
  the wrong type (for example `version = "1"`, `soul = 3` or `budget_guard = "yes"`) is reported
  as `invalid TOML in '<path>'` with the line, the column and what was expected, instead of
  `config key '<key>' has wrong type`. A config with several mistakes may now report a wrong type
  before a bad value or an unsupported `version`. Valid configs, defaults and every other error
  are unchanged.

Model calls (`model-call-guardrails`):

- **No automatic time limit on model calls.** `runtime.model_timeout_ms` now defaults to `0` (no limit) and accepts `0..=600000`; before, it defaulted to 120000 and cut off long reasoning or quiet streams. A value above `0` is still honoured as an explicit limit. Only the user's Stop ends a call otherwise.
- **`model_call` events change shape.** Every call is recorded (done, failed, or cancelled by the user) with `request_id`, `outcome`, `latency_ms`, `first_token_ms`, `effort`, `reasoning_tokens` and `tokens_estimated`; failed calls without usage used to leave no record. `monoharness log --json` prints this record as `detail`. Old `model_call` events without these fields are ignored when the daily budget is rebuilt.
- **DeepSeek reasoning parameters.** DeepSeek models now receive `reasoning_effort` as `none|low|high|max` plus `thinking: {type: enabled|disabled}` instead of the generic value; `medium` and `xhigh` send `high`, `minimal` sends `low`.

Web sign-in:

- **Registering from the boot link's browser spends the boot link.** When the owner account is created through the setup cookie, that browser is already signed in, so a later visit to the same boot URL no longer issues another owner session. A script that registers with `boot_token` in the body still leaves the link's one sign-in for the browser it opens.

### Added

- **Offline evaluation gates and production line budget (`eval-gates-and-line-budget`).** Added
  `monoharness-conformance eval` (privacy 0-leak DM/group check with optional `C-MUST-01` reuse,
  fixed non-sealed recall `hit@k`, group/DM speak/silent Gate accuracy, and deterministic offline
  cost gate within ±5%), `scripts/check-line-budget.py` with unit tests, recorded baselines in
  `crates/conformance/fixtures/eval/baselines.json` and `ci/line-budget.json`, CI wiring in
  `scripts/ci-local.sh` and `.github/workflows/ci.yml`, and baseline update docs.

- Valve: receipts of the gateway's own `system.*` state tools (config inspect, status,
  subscription, soul management) no longer raise turn taint, so an owner
  can list, inspect and then create without a spurious `taint_blocked`. Outside content (other
  people, web, files, plugin output, the plugin catalog, schedules) still taints.
- Valve: a refused action sends the model the rule, a plain-language reason, and an instruction
  not to retry but to explain or ask for approval. A second identical refusal in one turn stops
  the turn with that explanation.

- Reasoning now renders as one collapsible block per model round, each timed from its own start.
- **Waiting-for-provider status.** Before the first reasoning or reply token of a model call, the chat status line says "Waiting for the provider…" with the running time instead of "Thinking".
- **Reasoning discipline in the system prompt.** Models are told to keep reasoning to a brief plan and to write code and artifacts directly through tools.
- **Provider presets and "Add provider"** (`provider-presets-and-discovery`): embedded presets for
  the 22 cloud providers of the pre-registry catalog (OpenAI, Anthropic, Google Gemini,
  OpenRouter, Groq, Mistral, xAI, DeepSeek, Together, Fireworks, Cerebras, DeepInfra, NVIDIA NIM,
  Moonshot, Z.AI, MiniMax, DashScope, Hugging Face, SambaNova, Novita, OpenCode Go/Zen), the
  keyless local providers (Ollama, LM Studio, llama.cpp, vLLM) and Palepale — 27 in total —
  listed by `GET /api/providers/presets`. `POST /api/providers` `{preset_id, api_key?}` writes
  `[providers.<id>]` into `models.toml` (existing content and comments kept, nothing written when
  the provider already exists) and stores the key in `secrets.toml`. `POST /api/providers`
  `{custom: {...}}` adds a user-defined provider (slug id, dialect select, `https://` base_url
  or loopback `http://`, optional key env/key, flags defaulting to `false`) through the same
  path. Settings -> AI Providers gains the Add provider flow (searchable Cloud/Local preset
  groups, custom-provider form) and a per-provider on/off switch backed by the registry
  `enabled` key (see Breaking changes).
- **`[web] dictation`** (default `true`): admins can hide the composer microphone (browser speech recognition, no server cost). Exposed to the web as `web.dictation` in `GET /api/config`; the mic stays visible while loading or when unknown.
- **Provider effort discovery and composer effort menu (`provider-presets-and-discovery`):** `GET /api/models` reads `GET {base_url}/models` from enabled OpenAI-compatible providers once (cached in memory until registry reload), normalizes per-model effort lists through `reasoning_families.json` (for example DeepSeek exposes only `off`, `low`, `high`, `max`), and the composer effort menu lists only those levels (clamping the default effort to the nearest supported level when unlisted). The "Thinking depth" control was removed from Settings -> AI Model.

### Fixed

- The plugin catalog could not be loaded in a running gateway: the page "Plugin" and the assistant waited until the time was over. An assistant can now install a plugin of the catalog and set it up by itself.
- A file that is in the chat already is not sent a second time when the assistant tries again. A file waits ten minutes to be sent, not one.
- Reminders came at the wrong hour until the time zone was set by hand: a new installation now takes the time zone of the device.
- Assistants speak in plain words, ask about the person before they offer anything, and keep records themselves instead of making sheets to fill in.
- A long answer is shown from its beginning instead of its end.
- Files of programs, such as installed packages, no longer count as changes of the assistant.
- An assistant can read what was said in connected chats (`chats.read`) and be woken by a schedule with `watch` when something new is written there; it is told how much is new, never the words of other people.
- What an assistant says beside its tools while it works, such as a finding, now stays in the chat. Before, it appeared for a moment and went again. Repeats are still left out.
- The request card lists what will change as plain lines instead of JSON.
- A plugin that runs starts again by itself when its settings or its key change, from the settings page as well as by an assistant. An assistant can now also change the settings of a plugin for one assistant only (`soul_id`); before, that was ignored.
- Channels: `@semua` works like `@all`; two messages sent quickly get one answer when it is not clear whom they are for; a message that was sent no longer stays in the text field.
- An assistant no longer asks before it edits a file or an artifact in its own folder after it has read something. Such changes can be undone. Attaching a file to the chat and searching a PDF do not ask either. Files inside `.git` and files that are too large to keep for Undo are refused instead. Plugins can declare the same for their tools with `undoable`.
- "Working…" stays until the task ends; news in between no longer clears it, and a message counts once as unread.
- While the model writes a long step, such as a page, the chat says what it is ("Saving…") instead of "Thinking", and the time next to it counts from the start of that step. A page that is opened midway shows the text written so far.
- A chat that is opened while an answer is being written no longer shows that answer twice and hides your message.
- A chat stays fast and small however long it gets. A message no longer reads the whole history again: a chat of 14,000 events now opens in a tenth of a second instead of two, and the program needs a tenth of the memory.
- The card that asks for permission begins with the question of the assistant, says in one line what happens, and keeps the exact values under Details. The plan of a turn stands in the chat, no longer on top of the message box.
- The list of open approvals no longer reads the whole history of an assistant after each step.
- A greeting to a whole group is answered by everybody, several assistants can be asked at once under "Who is it for", and a message between people stays without an answer. A slow choice is asked a second time and the first result counts.
- An assistant no longer takes up the matter of another group, and a summary without content leaves no memory. `memory.search` lets it look into its own earlier chats when the owner asks.
- A file sent to the chat keeps its name and type, and a file without a known type is shown as text when it reads as text. Before, it opened as "application/octet-stream".
- The card of changed files opens the file itself and leaves out what was made and deleted again. A file tab can be closed.
- A provider that keeps a connection open but sends no part of the answer for five minutes is asked again. Before, the chat could say "Thinking" for hours.
- Long tasks: the summary of a conversation is only written again when there is enough new to add, and it has a length limit. Before, a long task could summarise its own summary at every step, which took more time than the work.
- **Security:** a key that you type in a card of the assistant goes to the secrets file only. Before, it was taken as an ordinary answer: it stood in the chat and its log, was sent to the model, and was not saved as a secret. The field now also hides what you type. Change keys that you gave this way.
- A message that you write while a card waits stays a message in the chat; before, it went into the card. A card for a key is skipped then. Cards of an earlier run of the app no longer get in the way of new ones.
- An answer that had to wait for you, while the chat went on, now comes at the end of the chat and quotes its question. Before, it changed far above, where nobody saw it.
- Looking at settings never asks you for approval, also after a web page was read.
- A request for approval waits a day for your answer instead of 15 minutes. When it runs out, the assistant goes on and says what is still open. Before, the chat kept showing that it waited for you, with nothing to answer.
- Reading the settings of a plugin does not ask for approval, and the assistant keeps its own notes without asking after it read a web page.
- The limit on questions counts only those since your last message, and a turn that reaches it says that questions wait for an answer. It named the daily limit before.
- After reading a web page, the assistant opens addresses that a person or a web result named without asking. Addresses it wrote itself still need approval, since they could carry private data out.
- A message sent while the call to the model fails gets its own attempt. It was dropped without an answer.
- A message to a channel no longer shows twice when another member wrote it down before the main assistant.
- An answer no longer shows a second, unfinished copy of itself when its last streamed words arrive together with the finished answer.
- "Today" and "this month" in the usage of an assistant, and its daily limit, begin at midnight in the time zone of the owner.
- The folder picker of the workspace is no longer offered to the model.
- WebUI no longer silently serves the placeholder page. At runtime `monoharness web` serves built assets from `MONOHARNESS_WEB_DIR`, then a `web` directory next to the executable, then the embedded build; the build and startup print a warning when only the placeholder is embedded, and the source installers (`install.sh`, `install.ps1`) build `web/` first when Node.js is available.
