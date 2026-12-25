# guest-dm-converse Specification

## Purpose

Ensures direct messages and bot mentions from chat adapters address the soul so permitted guests wake the agent and communicative reply capabilities remain disclosed under Tool RAG budgets.

## Requirements

### Requirement: Adapter DMs Address the Soul
WhatsApp and Telegram 1:1 direct message percepts SHALL include `ActorId("soul")` in both `addressees` and `audience`. Group messages mentioning or replying to the bot SHALL include `ActorId("soul")` in `addressees`, while unaddressed ambient group chatter SHALL remain unaddressed.

#### Scenario: WhatsApp guest DM wakes the agent without neural weights
- **WHEN** `answer_everyone` is `true`, the `guest` role allows `agent.converse` and `chat.speak`, no neural gate weights are loaded (`soul.model_path` unset), and an unregistered WhatsApp sender sends `"testtt"` in a 1:1 DM
- **THEN** `InboundTranslator` sets `addressees = ["soul"]` and includes `"soul"` in `audience`, Core computes `turn_allocated = true`, wakes the model, and delivers the reply to WhatsApp.

#### Scenario: Telegram 1:1 DM addresses the soul while ambient group messages do not
- **WHEN** a Telegram user sends a 1:1 DM to the bot vs an unmentioned message in a group chat
- **THEN** the DM percept includes `"soul"` in `addressees` and `audience`, while the unmentioned group message leaves `addressees` empty.

### Requirement: Communicative Reply Capability Is Always Disclosed
`ToolRagIndex::to_core_catalog` SHALL merge multi-body capability descriptors by `CapabilityId`, mark `chat.speak` as `is_static_core: true` and `owner_signed: true`, and exclude gateway-internal `approval.prompt` from the LLM tool catalog. Core's `select_tools_for_context_with_ucb` SHALL also pin active `chat.speak` into `static_core` and exclude `approval.prompt` even when `PreQueueService` is absent.

#### Scenario: Short guest DM with 28 registered capabilities
- **WHEN** 28 capabilities are registered across multiple plugins (including `approval.prompt` and multi-body `chat.speak`) and a user sends a short DM `"2+2?"`
- **THEN** `chat.speak` is disclosed in `static_core_caps`, `approval.prompt` is never disclosed to the model, and action dispatch does not fail with `capability 'chat.speak' not disclosed`.

### Requirement: Context Door Filters Disclosed Capabilities by RBAC and Line 1
When the Valve is active, `Valve::pass1_context` SHALL remove from `ContextPlan` any capability in `static_core_caps` or `dynamic_caps` (and dependent `procedures`) that is `identity_changing` for a non-owner or denied by RBAC for the triggering actor and place, backfill permitted non-internal capabilities if denied tools were stripped from `dynamic_caps`, and Core SHALL synchronize `active_wake_snapshots.disclosed_capabilities` with the filtered plan.

#### Scenario: Member wake does not disclose owner-only or denied capabilities
- **WHEN** a `member` actor allowed only `chat.*` triggers reasoning with keywords `"set_mode write edit run"` while `soul_tuning.set_mode` and `workspace.write` are registered
- **THEN** the rendered context omits `soul_tuning.set_mode` and `workspace.write`, retains `chat.speak`, and does not disclose denied tools to the model.

### Requirement: Silence Is an Answer
An assistant that means to say nothing SHALL answer `NO_REPLY`. A reply that begins or ends with that word SHALL NOT be sent, shown or counted as words, together with any reason written around it.

#### Scenario: Quiet hours in a group
- **WHEN** a member writes during hours in which the assistant shall not answer, and it answers "It is quiet hours now. NO_REPLY"
- **THEN** the group receives nothing.
