# guest-access Specification

## Purpose

Says whom an assistant answers in the chats of connected apps, what it may do for people the owner has not added, and when it stays silent.

## Requirements

### Requirement: The Owner Decides Whether Everybody Is Answered
With `[valve] answer_everyone = false` (the default) only the owner and registered people SHALL be answered; a message of anybody else SHALL be recorded and SHALL NOT reach a model. With `true` everybody SHALL be answered with the role named by `[roles] fallback`. Nobody who is refused SHALL get a notice. An assistant SHALL be told in its owner's chat that it answers everybody and that those people get only what its instructions say.

#### Scenario: A customer before the owner decided
- **WHEN** `answer_everyone` is `false` and an unknown number writes `halo`
- **THEN** no model call is made, nothing is sent, and the owner can read the message.

#### Scenario: A customer afterwards
- **WHEN** `answer_everyone` is `true` and the same number asks for a price that stands in the assistant's instructions
- **THEN** the assistant answers with that price.

### Requirement: Some People Are Never Answered
`[valve] never_answer` SHALL hold numbers, ids or names. A number SHALL match however it is written (`08…`, `62…`, `+62…`, with or without separators) and SHALL NOT match a longer number that only ends the same; a name SHALL match a sender whose name contains all its words, and the full name of a group SHALL match everybody who writes in it. Their messages SHALL be recorded with reason `never_answered` and SHALL stay unread in the app.

#### Scenario: A supplier
- **WHEN** `never_answer = ["Hasan"]` and `Hasan Freon` writes
- **THEN** nothing is sent and the owner still sees the message as unread.

### Requirement: Only Named People and Groups Are Answered
While `answer_everyone` is `false`, `[valve] always_answer` SHALL name people and groups that are answered nevertheless, matched as in `never_answer`. They SHALL have the rights of everybody else who is answered, not those of a registered person. A group in the list SHALL count for what is written in that group only. `never_answer` SHALL come first.

#### Scenario: Nobody except one class group
- **WHEN** `always_answer = ["Kelas C"]` and Budi writes in `Kelas C`, then in a private chat
- **THEN** he is answered in the group, and his private message is recorded without an answer.

#### Scenario: A question in a named group needs no call
- **WHEN** `always_answer` names the group and somebody asks there without calling the assistant
- **THEN** the gateway sends what was written together in one classify request, with the instructions of the assistant, what it is in that group and the recent messages
- **AND** the model says what was heard, whether anything is still open, and returns `messages`: one entry per unsettled message with its number, who can settle it (`me`, `anyone`, `person`), what the assistant would answer, and whether somebody can be harmed within minutes; the gateway decides per message by the table below
- **AND** every message in `messages` that is decided to be answered is addressed to the assistant once (or held for 30 seconds if `anyone` and not urgent); chatter and messages for another person are recorded unanswered, and so are all of them when the request fails
- **AND** nothing is weighed that the owner wrote, that calls somebody else, or that the plugin marks as `listen_only`
- **AND** the request says which message each message quotes, and the assistant is told that nobody called it

#### Scenario: Who is left waiting
- **WHEN** the model has read a group
- **THEN** nothing is answered for a message when nothing is open, when a certain person is asked, or when anybody is asked and the assistant has no answer
- **AND** what is open for the assistant itself is answered at once, also without an answer to give
- **AND** what anybody can settle and the assistant can too is weighed once more after 30 seconds, and answered if it is still open then
- **AND** what is urgent and the assistant can answer is answered at once, whoever was asked
- **AND** numbers outside the batch are ignored, duplicate numbers count once, and when `open` is true with no `messages` entries the last message is treated as waiting

#### Scenario: A quote of the assistant in a named group
- **WHEN** somebody quotes the assistant in a group that `always_answer` names, without calling it otherwise
- **THEN** the message is weighed like one that calls nobody
- **AND** a quote of a question that the assistant asked still calls it, and so does every quote in a group that is not named

#### Scenario: Nothing can be weighed
- **WHEN** the request fails, takes longer than 45 seconds or its answer cannot be read
- **THEN** the messages are recorded without an addressee and nothing is answered
- **AND** they are weighed again after a rest of 5 seconds that doubles up to 2 minutes, together with what was written since, and are recorded once only
- **AND** after 10 minutes a message is given up, and the owner reads once in their chat with the assistant that group chats cannot be followed, until a group is weighed again

#### Scenario: Group-weigh requests carry a versioned HTTP header
- **WHEN** MonoHarness sends a group-weighing classify request over HTTP (for an open group or an internal channel at `host`)
- **THEN** the request carries the non-PII header `x-mono-purpose: group-weigh;v=2` across OpenAI-compatible, Messages, and GenerateContent provider dialects
- **AND** ordinary turns, director requests, and exchange-progress requests do NOT send `x-mono-purpose`
- **AND** relays that do not recognize the version forward the request to the model unchanged

### Requirement: Internal Channels Share the Group Weigher
An internal channel's participation level SHALL be `called` (default, labelled "When asked" / "Kalau ditanya") or `host` ("As host" / "Sebagai tuan rumah"). The director runs first for the owner's unaddressed messages in a channel: a question of the owner is answered without a name at every level and also during quiet hours, while ordinary talk stays unanswered. The group weigher (`parse_group_output`) runs only at `host` for what the director gave to nobody or was unsure about; quiet hours hold back only what the weigher found (except urgent answers with a concrete reply), never the answer to a question of the owner.

#### Scenario: Internal channel at host fails closed
- **WHEN** an internal channel has `level = "host"` and the weigh request fails, times out, or returns unreadable output
- **THEN** the channel stays silent and records quiet reason `weigh_unavailable`

#### Scenario: Internal channel at host waits for urgent during quiet hours
- **WHEN** an internal channel has `level = "host"` and quiet hours are active
- **THEN** a non-urgent open question found by the weigher stays silent with quiet reason `quiet_hours`
- **AND** an urgent message with a non-empty `say` wakes the main assistant
- **AND** a direct question from the owner routed by the director is still answered during quiet hours

### Requirement: The Assistant Is a Guest or a Host in a Group
In a group that `[valve] always_answer` names, or that may ask something, the assistant SHALL be a host: a request on the subject of its instructions that names nobody is its own. `[valve] guest_in` SHALL name groups, matched and kept by id as in `always_answer`, in which it is a guest: it is answered there without being called as in a named group, but only with what it knows.

#### Scenario: The owner lets the assistant join a class group
- **WHEN** the owner says "join in the class group, answer when you know it"
- **THEN** the assistant puts that group into `guest_in` and says in one sentence what it is there
- **AND** where the words of the owner fit both, it takes `guest_in`

### Requirement: Group Role Precedence
A group in both `always_answer` and `guest_in` SHALL be one in which the assistant is a guest. `never_answer` SHALL come first. The turn that answers SHALL be told which of the two it is.

#### Scenario: Precedence when a group appears in multiple lists
- **WHEN** a group is in both `always_answer` and `guest_in`, or also in `never_answer`
- **THEN** `never_answer` comes first; otherwise the assistant is a guest, and the turn that answers is told which of the two it is.

### Requirement: The Assistant Leaves a Chat to the Owner
When the owner writes in a connected-app chat or explicitly takes over, an answer in progress there SHALL be dropped and inbound messages SHALL be recorded with `owner_is_talking` for `valve.owner_takeover_minutes` (default `15`, range `1..=1440`, live configurable). Implicit replies still answer direct mentions; explicit takeovers hold all replies until return or expiry. Owner replies and history messages SHALL be recorded and never answered.

#### Scenario: The owner takes over
- **WHEN** the owner answers a customer on their phone and the customer writes back two minutes later
- **THEN** the assistant stays silent until 15 minutes pass (or the configured `valve.owner_takeover_minutes`).

### Requirement: Explicit Takeover APIs and Catch-Up Return
The Gateway SHALL expose takeover state on conversation snapshots, SSE `takeover.changed` events, and `/api/sessions/{place}/takeover`, `/return`, and `/owner-reply` routed generically over Waist-2 `chat.speak`. When takeover ends by return or expiry, the assistant SHALL receive a catch-up turn with the takeover messages (including owner replies) and answer only unanswered items without repeating the owner.

#### Scenario: Explicit WebUI takeover, reply, and catch-up return
- **WHEN** the owner clicks Take over, sends a reply via `POST /api/sessions/{place}/owner-reply`, and clicks Return to Mono after the customer follows up
- **THEN** the reply is delivered over Waist-2, resets the takeover timer, and returning triggers a catch-up turn carrying the owner reply and unanswered customer message.

### Requirement: Strangers Get Talk and a Word to the Owner
For somebody the owner has not added, only `chat.*`, `owner.tell` and `records.*` SHALL be offered and allowed, unless a role grants more. `owner.tell` SHALL place what that person wants, with their name, in the owner's chat with the assistant, at most twelve times an hour for each chat. The owner's files, memory and other chats SHALL NOT be readable in such a turn.

#### Scenario: A complaint
- **WHEN** a customer asks for their money back
- **THEN** the assistant promises nothing, tells the customer that it was passed on, and the owner finds the complaint in their chat.

### Requirement: What Is Kept About One Customer Stays With Them
`records.keep` SHALL store what an assistant keeps for somebody it serves (such as an order or an appointment) in the memory about people. Who it is for SHALL come from the turn and never from the call. Non-owners SHALL see, change, and cancel only their own records from their chat; of others they SHALL see only which thing is taken, and when. The owner SHALL see, change, and cancel all records, with person and chat, in their chat with that assistant or the main one.

#### Scenario: Nothing that was reported is missing
- **WHEN** three people had something passed on with `owner.tell` and the owner asks what is open
- **THEN** `records.read` holds all three, and one record for a matter that the same turn also kept with `records.keep`.

#### Scenario: The owner corrects an order
- **WHEN** the owner says in their own chat that the order is for three cakes, not two
- **THEN** the same record says three, and the assistant is told where to write to the customer.

### Requirement: Overlapping Bookings Are Refused With `TAKEN`
A record naming a `thing` SHALL be refused with `TAKEN` while another record of the same assistant has that thing at an overlapping time, also when both are asked for at once.

#### Scenario: Two patients want the same hour
- **WHEN** Budi has Dr. Ratna at 09:00 and Sari asks for Dr. Ratna at 09:15 in her own chat
- **THEN** nothing is kept for Sari, and she learns that the time is taken, but not by whom or for what.

### Requirement: Unrecognized Thing Names Are Refused With `UNKNOWN_THING`
When a `thing` does not match an already-used name of that assistant (ignoring case, punctuation, spacing, and leading zeros in numbers) while other names exist, `records.keep` SHALL refuse with `UNKNOWN_THING` and list those names (without who or what) unless every current name is listed in `other_than`. `records.read` for a person SHALL include those names in `things`.

#### Scenario: Two bookings use different spellings at once
- **WHEN** Budi asks for `Rina` at 09:00 and Sari asks for `dr. Rina` at 09:00 at the same time
- **THEN** only one record is kept, and the other call is refused with `UNKNOWN_THING` naming only the kept spelling (never the other customer), so retrying with that spelling hits `TAKEN`.

### Requirement: One Person May Do What the Owner Says
The owner SHALL be able to tell an assistant what one person may ask, by name and phone number. The change SHALL wait on a card and SHALL be undoable. That person SHALL get talk, a word to the owner, and exactly the looks into the owner's files that the card names, also after a restart and whatever their role allows. Everything else SHALL be passed on to the owner.

#### Scenario: An employee asks for the stock and the schedule
- **WHEN** the owner allowed Doni to ask for the stock only, and Doni asks how many capacitors are left and where the owner goes today
- **THEN** the assistant reads the stock file and answers with the number, and passes the question about the schedule on to the owner.

#### Scenario: Somebody asks for another file
- **WHEN** a call for Doni names a file, a folder or a tool that the owner did not name
- **THEN** it is refused, and nothing of the owner is shown.

#### Scenario: A group sees what the owner allowed it
- **WHEN** the owner allows the group `Pengurus` to read the cash book and a member asks there, then in another group of the same people
- **THEN** the first answer comes from the cash book, and the second one does not
- **AND** another group named `Pengurus` gets nothing, because the permission holds the id of the group

#### Scenario: A person asks in a group
- **WHEN** somebody who may see the stock asks for it in a group that the owner allowed nothing
- **THEN** the assistant may talk there but is not shown the stock

### Requirement: The Owner Sees What Is Written for Others
When an assistant writes in another chat because the owner asked for it, the owner SHALL see the exact words and the name of the reader on a card before they are sent.

#### Scenario: An appointment
- **WHEN** the owner says `bu ratna jam 10 bisa`
- **THEN** a card shows the message to Bu Ratna, and it is sent when the owner allows it.

### Requirement: Old Messages Are Kept Apart
Messages with `history: true` SHALL go to an archive outside the conversation log. They SHALL NOT be part of any prompt, SHALL be found by `chats.read`, and SHALL be shown above the first message of their chat.

#### Scenario: Looking something up
- **WHEN** the owner asks which air conditioner Bu Ratna has and she wrote it a year before WhatsApp was connected
- **THEN** the assistant finds it with `chats.read` and `words`.

### Requirement: Commands Are Answered Without a Model
Slash commands from connected apps SHALL be answered without a model call only when the inbound door would answer that sender in that place (`answer_everyone`, `always_answer`, `guest_in`, `never_answer`, `agent.converse`, registered people, takeover). Unanswered senders SHALL get nothing (recorded, zero outgoing/model calls). Without RBAC, non-owners get only `Guest` commands and `is_for_everyone` capabilities, with one plain ID/EN refusal sentence.

#### Scenario: Stranger sends a command while `answer_everyone` is `false`
- **WHEN** an unregistered sender not listed in `always_answer` writes `/whoami`, `/help`, `/link`, or `/doctor` while `answer_everyone` is `false` (in private or in a group)
- **THEN** the message is kept as an ordinary message with zero outgoing calls (no reply, no read mark, no typing, and no model call).

#### Scenario: Allowed customer sends a command
- **WHEN** a sender allowed by `always_answer` or registered as a member writes `/whoami` or `/help` (and the chat is not taken over)
- **THEN** `/whoami` replies with their identity and role, and `/help` lists only `Guest`-tier commands and `is_for_everyone` capabilities (never `/doctor`, `/roles`, `/usage`, `/plugins`, `/model`, or `/context`).

### Requirement: Words Go Only Through the App of the Chat
Words for a chat of a connected app SHALL be sent through that app only. While the app is not connected the call SHALL be refused with `ERR_APP_NOT_CONNECTED` before the owner is asked, and SHALL NOT be recorded as delivered.

#### Scenario: The phone was unlinked
- **WHEN** the owner asks to tell a customer something and WhatsApp is not linked
- **THEN** no approval card appears, nothing is sent, and the assistant reads that nothing was sent.

### Requirement: An Assistant Knows What It Watches
In the chat with its owner, while an app is linked, an assistant SHALL be told in every turn which chats start a schedule with `watch`, or that no new message will wake it.

#### Scenario: A promise to tell of news
- **WHEN** the owner asks to hear of new homework in a group and no schedule watches it
- **THEN** the assistant reads that it watches no chat and makes the schedule before it promises.

### Requirement: A Number Is Copied Exactly
A phone number in a change of settings, people or assistants that differs by one digit from a number written in the chat SHALL be refused with rule `number.mistyped` before the owner is asked.

#### Scenario: One digit lost
- **WHEN** the owner wrote `0812-3000-1111` and the call names `081230001111` without one of its digits
- **THEN** the call is refused and the assistant reads which number was meant.
