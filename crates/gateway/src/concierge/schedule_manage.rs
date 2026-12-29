//! `system.schedule_manage`: timezone-aware recurring schedules stored in core `ExpectationBook`.
use super::*;

use monoharness_core::ExpectationLifecycleState;
use monoharness_protocol::{EventId, ExpectKind, PlaceId, Taint, Time};

const SCHEDULE_CONDITION_PREFIX: &str = "schedule:";
const FIRED_PREFIX: &str = monoharness_protocol::SCHEDULED_FIRED_PREFIX;
/// A watch starts when a chat has been quiet this long, or when its first new message is that old.
const WATCH_QUIET_MS: u64 = 60_000;
const WATCH_AT_MOST_MS: u64 = 300_000;
/// How long a schedule waits for the assistant to finish what it does in the same conversation.
const WAITS_AT_MOST_MS: u64 = 300_000;
/// What cannot be started is tried again for this long.
const TRIES_FOR_MS: u64 = 3_600_000;
/// A watch has no time of its own.
const NO_TIME_MS: u64 = u64::MAX / 4;

/// The schedule's name and its instruction, when `text` is the message a schedule started.
#[must_use]
pub fn fired_schedule(text: &str) -> Option<(&str, &str)> {
    text.trim_start()
        .strip_prefix(FIRED_PREFIX)?
        .split_once("] ")
}

/// One concierge schedule projected from a core `ExpectationBook` `Monitor` record.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PersistedSchedule {
    pub id: String,
    pub soul_id: String,
    pub place: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    /// Starts when people write in this chat of a connected app, in place of a time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<String>,
    /// How far in the log the watch has read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watched_seq: Option<u64>,
    pub timezone: String,
    pub status: String,
    pub next_due_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_ms: Option<u64>,
    pub created_at_ms: u64,
    /// Made or changed after the assistant read words of others: its turns are untrusted, so that
    /// whatever is risky in them asks the owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_others: bool,
}

fn encode_schedule_condition(sched: &PersistedSchedule) -> String {
    format!(
        "{SCHEDULE_CONDITION_PREFIX}{}",
        serde_json::to_string(sched).unwrap_or_else(|_| "{}".to_owned())
    )
}

fn decode_schedule_condition(condition: &str) -> Option<PersistedSchedule> {
    let sched: PersistedSchedule =
        serde_json::from_str(condition.strip_prefix(SCHEDULE_CONDITION_PREFIX)?).ok()?;
    (sched.status != "deleted").then_some(sched)
}

async fn load_schedules_from_book(
    owner: &GatewayOwner,
    soul_filter: Option<&str>,
) -> Vec<(u64, PersistedSchedule)> {
    let items = owner
        .handle()
        .list_commitments(None, Some(ExpectKind::Monitor), true)
        .await
        .unwrap_or_default();
    items
        .into_iter()
        .filter_map(|item| {
            if item.state == ExpectationLifecycleState::Cancelled {
                return None;
            }
            let mut sched = decode_schedule_condition(&item.condition)?;
            if soul_filter.is_some_and(|sid| sched.soul_id != sid) {
                return None;
            }
            sched.next_due_ms = item.due_ms;
            if sched.status != "completed" && item.state == ExpectationLifecycleState::Released {
                sched.status = "paused".to_owned();
            }
            Some((item.expectation_id, sched))
        })
        .collect()
}

/// Lists concierge schedules stored in the core `ExpectationBook` (optionally filtered by `soul_id`).
pub async fn list_schedules(owner: &GatewayOwner, soul_id: Option<&str>) -> Vec<Value> {
    load_schedules_from_book(owner, soul_id)
        .await
        .into_iter()
        .filter_map(|(_, s)| serde_json::to_value(s).ok())
        .collect()
}

fn next_cron_ms(expr: &str, now: Time, tz: &str) -> Result<u64, String> {
    monoharness_core::validate_cron_expr(expr)?;
    let mapper = Some(monoharness_core::LocalCronMapper(
        crate::runtime::jiff_cron_mapper,
    ));
    monoharness_core::next_cron_due_ms_with_tz(expr, now, tz, mapper).map(Time::as_millis)
}

/// Lets the prompts of the assistants say which chats they watch.
async fn tell_watches(owner: &GatewayOwner) {
    let mut watches: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for (_, sched) in load_schedules_from_book(owner, None).await {
        if let (Some(chat), "active") = (sched.watch, sched.status.as_str()) {
            watches.entry(sched.soul_id).or_default().push(chat);
        }
    }
    owner.handle().set_watches(watches);
}

async fn commit_schedule_update(
    owner: &GatewayOwner,
    exp_id: u64,
    state: Option<ExpectationLifecycleState>,
    sched: &PersistedSchedule,
) -> Result<bool, crate::runtime::GatewayError> {
    let changed = owner
        .handle()
        .update_commitment(
            None,
            EventId::new(exp_id),
            state,
            Some(encode_schedule_condition(sched)),
            Some(Time::from_millis(sched.next_due_ms)),
            None,
        )
        .await;
    tell_watches(owner).await;
    changed
}

/// A new schedule reports to the conversation that asked for it, unless the request names a place.
pub(crate) fn fill_place(action: &mut monoharness_protocol::Action, conversation: &PlaceId) {
    if action.capability_id.as_str() != CAP_SCHEDULE_MANAGE {
        return;
    }
    let Ok(Value::Object(mut args)) = serde_json::from_slice(action.payload.as_bytes()) else {
        return;
    };
    if req_non_empty_str(&args, "action") == Some("create")
        && req_non_empty_str(&args, "place").is_none()
    {
        args.insert("place".to_owned(), json!(conversation.as_str()));
        action.payload =
            monoharness_protocol::OpaquePayload::from_bytes(Value::Object(args).to_string());
    }
}

/// Whether `place` is the private chat of an assistant other than `soul_id`.
fn is_chat_of_another(owner: &GatewayOwner, place: &str, soul_id: &str) -> bool {
    let whose = place.strip_prefix("web:").unwrap_or_default();
    whose != soul_id && !whose.is_empty() && owner.require_soul_known(Some(whose)).is_ok()
}

/// The time a request names: its cron expression, and when it is due next.
fn schedule_time(
    args: &serde_json::Map<String, Value>,
    now: Time,
    tz: &str,
) -> Result<(Option<String>, u64), (&'static str, String)> {
    if req_non_empty_str(args, "watch").is_some() {
        return Ok((None, NO_TIME_MS));
    }
    if let Some(expr) = req_non_empty_str(args, "cron") {
        return match next_cron_ms(expr, now, tz) {
            Ok(ms) => Ok((Some(expr.to_owned()), ms)),
            Err(message) => Err(("INVALID_CRON", message)),
        };
    }
    let due = if let Some(ms) = args.get("run_at_ms").and_then(Value::as_u64) {
        ms
    } else if let Some(iso) = req_non_empty_str(args, "run_at") {
        parse_schedule_run_at_ms(iso, tz).map_err(|m| ("INVALID_RUN_AT", m))?
    } else if let Some(secs) = args.get("delay_secs").and_then(Value::as_u64) {
        now.as_millis().saturating_add(secs.saturating_mul(1_000))
    } else {
        return Err((
            "MISSING_SCHEDULE_TIME",
            "provide 'cron', 'delay_secs', 'run_at', 'run_at_ms', or 'watch'".to_owned(),
        ));
    };
    Ok((None, due))
}

async fn open_schedule(
    owner: &GatewayOwner,
    sched: &PersistedSchedule,
) -> Result<u64, crate::runtime::GatewayError> {
    // The pump runs it, so the kernel does not get its times: with both, whoever came first would
    // take the turn from the other, and only the pump knows the instruction.
    let expiry_ms = Time::from_millis(if sched.cron.is_some() {
        u64::MAX / 2
    } else {
        sched.next_due_ms.saturating_add(86_400_000)
    });
    let opened = owner
        .handle()
        .open_commitment(
            None,
            PlaceId::new(&sched.place),
            ExpectKind::Monitor,
            Time::from_millis(sched.next_due_ms),
            expiry_ms,
            encode_schedule_condition(sched),
            None,
        )
        .await;
    tell_watches(owner).await;
    opened
}

/// Changes, pauses, resumes or removes a schedule for the person who opened the Scheduled page.
/// `args` has `schedule_id` and `action`; `update` takes what changes: `label`, `prompt` or a time as
/// `create` does. The error has a `code` and a `message`.
pub async fn change_schedule(owner: &GatewayOwner, args: &Value) -> Result<Value, Value> {
    let (outcome, _, body) =
        handle_schedule_manage(owner, args.to_string().as_bytes(), Taint::Trusted).await;
    if outcome == ReceiptOutcome::Done {
        Ok(body)
    } else {
        Err(body)
    }
}

/// Words of others may change what runs in the owner's own chats. For a schedule that works in
/// another app the request has to name that place, on which the owner is asked for permission.
fn unnamed_elsewhere(
    args: &serde_json::Map<String, Value>,
    sched: &PersistedSchedule,
    taint: Taint,
) -> Option<(ReceiptOutcome, Option<String>, Value)> {
    let named = req_non_empty_str(args, "place") == Some(sched.place.as_str());
    (taint == Taint::Untrusted && !named && !sched.place.starts_with("web:")).then(|| {
        refuse(
            "NAME_ITS_PLACE",
            json!({ "code": "NAME_ITS_PLACE", "place": sched.place, "message": "this schedule works in another app: give its place too, and the owner is asked" }),
        )
    })
}

async fn update_schedule(
    owner: &GatewayOwner,
    args: &serde_json::Map<String, Value>,
    taint: Taint,
) -> (ReceiptOutcome, Option<String>, Value) {
    let id = req_non_empty_str(args, "schedule_id").unwrap_or_default();
    let Some((exp_id, before)) = load_schedules_from_book(owner, None)
        .await
        .into_iter()
        .find(|(_, s)| s.id == id)
    else {
        return refuse(
            "SCHEDULE_NOT_FOUND",
            json!({ "code": "SCHEDULE_NOT_FOUND", "message": "this schedule no longer exists" }),
        );
    };
    if let Some(refusal) = unnamed_elsewhere(args, &before, taint) {
        return refusal;
    }
    let now = owner.handle().clock().now();
    let mut args = args.clone();
    let timed = ["cron", "run_at_ms", "run_at", "delay_secs"]
        .iter()
        .any(|k| args.contains_key(*k));
    if let Some(watch) = before.watch.as_ref().filter(|_| !timed) {
        args.entry("watch").or_insert_with(|| json!(watch));
    }
    let args = &args;
    let (cron, next_due_ms) = if timed || args.contains_key("watch") {
        match schedule_time(args, now, &before.timezone) {
            Ok(time) => time,
            Err((code, message)) => {
                return refuse(code, json!({ "code": code, "message": message }));
            }
        }
    } else {
        (before.cron.clone(), before.next_due_ms)
    };
    let after = PersistedSchedule {
        label: if args.contains_key("label") {
            req_non_empty_str(args, "label").map(ToOwned::to_owned)
        } else {
            before.label.clone()
        },
        prompt: req_non_empty_str(args, "prompt")
            .unwrap_or(&before.prompt)
            .to_owned(),
        cron,
        next_due_ms,
        watch: req_non_empty_str(args, "watch").map(ToOwned::to_owned),
        from_others: taint == Taint::Untrusted
            || (before.from_others && !args.contains_key("prompt")),
        // One that is over starts again when it gets a new time.
        status: if before.status == "completed" && (timed || args.contains_key("watch")) {
            "active".to_owned()
        } else {
            before.status.clone()
        },
        ..before.clone()
    };
    // The repetition is a fixed part of a commitment, so a changed schedule is a new one.
    let opened = match open_schedule(owner, &after).await {
        Ok(opened) => opened,
        Err(e) => return failed("STORE_ERROR", e.to_string()),
    };
    if after.status == "paused"
        && let Err(e) = commit_schedule_update(
            owner,
            opened,
            Some(ExpectationLifecycleState::Released),
            &after,
        )
        .await
    {
        return failed("STORE_ERROR", e.to_string());
    }
    let removed = PersistedSchedule {
        status: "deleted".to_owned(),
        ..before
    };
    let cancelled = Some(ExpectationLifecycleState::Cancelled);
    match commit_schedule_update(owner, exp_id, cancelled, &removed).await {
        Ok(_) => done(
            json!({ "ok": true, "action": "update", "schedule": after, "at": local_day(&after) }),
        ),
        Err(e) => {
            // Never both of them.
            let withdrawn = PersistedSchedule {
                status: "deleted".to_owned(),
                ..after
            };
            let state = Some(ExpectationLifecycleState::Cancelled);
            let _ = commit_schedule_update(owner, opened, state, &withdrawn).await;
            failed("STORE_ERROR", e.to_string())
        }
    }
}

/// What a watch has seen since it last started.
#[derive(Debug, Default, Clone, Copy)]
struct Seen {
    seq: u64,
    messages: usize,
    first_ms: u64,
    last_ms: u64,
}

impl Seen {
    fn is_due(self, now_ms: u64) -> bool {
        self.messages > 0
            && (now_ms.saturating_sub(self.last_ms) >= WATCH_QUIET_MS
                || now_ms.saturating_sub(self.first_ms) >= WATCH_AT_MOST_MS)
    }
}

/// Whether the assistant is still busy in the conversation of `sched`. A schedule that joined that
/// turn would mix its result, or its silence, with the answer to somebody else.
async fn has_to_wait(
    owner: &GatewayOwner,
    sched: &PersistedSchedule,
    since_ms: u64,
    now_ms: u64,
) -> bool {
    let busy = owner.open_turn_at(&sched.soul_id, &sched.place).await;
    now_ms.saturating_sub(since_ms) < WAITS_AT_MOST_MS && matches!(busy, Ok(Some(_)))
}

/// Reads on in the log for `sched` and says what waits for it.
async fn look(owner: &GatewayOwner, sched: &PersistedSchedule, chat: &str, seen: &mut Seen) {
    let Ok((read, heard)) = super::chats::heard_after(owner, &sched.soul_id, seen.seq).await else {
        return;
    };
    seen.seq = seen.seq.max(read);
    for message in heard.iter().filter(|m| m.is_in(chat)) {
        if seen.messages == 0 {
            seen.first_ms = message.at_ms;
        }
        seen.messages += 1;
        seen.last_ms = message.at_ms;
    }
}

/// Ends what a schedule that repeats tells the assistant: a check that finds nothing is no news.
const ONLY_NEWS: &str = "Tell the owner only what this asks for; when nothing does, answer only NO_REPLY, which is not sent.";

/// What the assistant is told. It reads the messages itself, so that their words never pass for
/// the owner's.
fn watch_prompt(sched: &PersistedSchedule, chat: &str, seen: Seen, now_ms: u64) -> String {
    let hours = now_ms.saturating_sub(seen.first_ms) / 3_600_000 + 1;
    let read = json!({ "chat": chat, "hours": hours, "limit": seen.messages });
    format!(
        "{}\n\n{} new messages. Read them with chats.read {read}. {ONLY_NEWS}",
        sched.prompt, seen.messages
    )
}

pub(super) async fn run_schedule_pump(owner: GatewayOwner, mut shutdown_rx: watch::Receiver<bool>) {
    let mut watched: std::collections::HashMap<String, Seen> = std::collections::HashMap::new();
    let mut failing: std::collections::HashSet<String> = std::collections::HashSet::new();
    tell_watches(&owner).await;
    loop {
        tokio::select! {
            biased;
            _ = shutdown_rx.changed() => { if *shutdown_rx.borrow() { break; } }
            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
        }
        if *shutdown_rx.borrow() {
            break;
        }
        let now = owner.handle().clock().now();
        let now_ms = now.as_millis();
        for (exp_id, mut sched) in load_schedules_from_book(&owner, None).await {
            if sched.status != "active" {
                watched.remove(&sched.id);
                continue;
            }
            // Nobody chose the moment, so it can wait until the quiet time is over.
            let any_time = match sched.cron.as_deref() {
                Some(cron) => !monoharness_core::cron_names_its_hours(cron),
                None => sched.watch.is_some(),
            };
            let quiet = any_time && owner.soul_is_quiet_hours(&sched.soul_id, now_ms);
            let mut fired = sched.clone();
            let mut since_ms = sched.next_due_ms;
            if let Some(chat) = sched.watch.clone() {
                let start = Seen {
                    seq: sched.watched_seq.unwrap_or_default(),
                    ..Seen::default()
                };
                let seen = watched.entry(sched.id.clone()).or_insert(start);
                look(&owner, &sched, &chat, seen).await;
                if quiet && seen.messages > 0 {
                    seen.last_ms = now_ms;
                }
                since_ms = seen.last_ms;
                if quiet
                    || !seen.is_due(now_ms)
                    || has_to_wait(&owner, &sched, since_ms, now_ms).await
                {
                    continue;
                }
                fired.prompt = watch_prompt(&sched, &chat, *seen, now_ms);
                sched.watched_seq = Some(seen.seq);
            } else if quiet
                || now_ms < since_ms
                || has_to_wait(&owner, &sched, since_ms, now_ms).await
            {
                continue;
            } else if sched.cron.is_some() {
                fired.prompt = format!("{}\n\n{ONLY_NEWS}", sched.prompt);
            }
            sched.last_run_ms = Some(now_ms);
            let next_state = if sched.watch.is_some() {
                None
            } else if let Some(expr) = sched.cron.as_deref() {
                sched.next_due_ms = next_cron_ms(expr, now, &sched.timezone)
                    .unwrap_or_else(|_| now_ms.saturating_add(3_600_000));
                None
            } else {
                sched.status = "completed".to_owned();
                Some(ExpectationLifecycleState::Kept)
            };
            let name = fired.label.as_deref().unwrap_or(&fired.id);
            let msg = format!("{FIRED_PREFIX}{name}] {}", fired.prompt);
            let taint = if fired.from_others {
                Taint::Untrusted
            } else {
                Taint::Trusted
            };
            let started = owner.turn_submit_scheduled(&msg, &fired.place, &fired.soul_id, taint);
            if let Err(err) = started.await {
                let again = now_ms.saturating_sub(since_ms) < TRIES_FOR_MS;
                if failing.insert(fired.id.clone()) || !again {
                    let then = if again { "tried again" } else { "given up" };
                    let line = format!("schedule '{name}' did not start, {then}: {}", err.message);
                    owner.runlog().warn("schedules", &line);
                }
                if again {
                    continue; // It stays due.
                }
            }
            failing.remove(&fired.id);
            if let Some(seen) = watched.get_mut(&fired.id) {
                *seen = Seen {
                    seq: seen.seq,
                    ..Seen::default()
                };
            }
            let _ = commit_schedule_update(&owner, exp_id, next_state, &sched).await;
            owner.notify_schedule_fired(json!({ "type": "schedule_fired", "kind": "schedule_fired", "soul_id": fired.soul_id, "place": fired.place, "schedule_id": fired.id, "label": fired.label, "prompt": fired.prompt, "next_due_ms": sched.next_due_ms, "fired_at_ms": now_ms }));
            owner.notify_schedule_fired(json!({ "type": "promise_alert", "soul_id": fired.soul_id, "place": fired.place, "schedule_id": fired.id, "label": fired.label, "fired_at_ms": now_ms }));
        }
    }
}

/// When it starts next, with the day of the week, so that the assistant names the right day.
fn local_day(sched: &PersistedSchedule) -> Option<String> {
    let at = jiff::Timestamp::from_millisecond(i64::try_from(sched.next_due_ms).ok()?).ok()?;
    let zoned = at.in_tz(&sched.timezone).ok()?;
    (sched.watch.is_none()).then(|| zoned.strftime("%A %-d %B %Y %H:%M").to_string())
}

pub(super) async fn handle_schedule_manage(
    owner: &GatewayOwner,
    payload: &[u8],
    taint: Taint,
) -> (ReceiptOutcome, Option<String>, Value) {
    let args = match parse_optional_json_object(payload) {
        Ok(m) => m,
        Err(msg) => return invalid_params(&msg),
    };
    let action = req_non_empty_str(&args, "action").unwrap_or("list");
    match action {
        "list" => {
            let soul_filter = req_non_empty_str(&args, "soul_id").map(ToOwned::to_owned);
            let schedules: Vec<PersistedSchedule> =
                load_schedules_from_book(owner, soul_filter.as_deref())
                    .await
                    .into_iter()
                    .map(|(_, s)| s)
                    .collect();
            done(json!({ "ok": true, "action": "list", "schedules": schedules }))
        }
        "create" => {
            let place = req_non_empty_str(&args, "place");
            // The assistant of the conversation, unless the request names another one.
            let soul_id = req_non_empty_str(&args, "soul_id")
                .or_else(|| {
                    let owner_part = place?.strip_prefix("web:")?.split(':').next()?;
                    let known = owner.require_soul_known(Some(owner_part)).is_ok();
                    known.then_some(owner_part)
                })
                .unwrap_or(crate::souls::DEFAULT_SOUL_ID)
                .to_owned();
            if let Err(e) = owner.require_soul_known(Some(&soul_id)) {
                return refuse(
                    "SOUL_NOT_FOUND",
                    json!({ "code": "SOUL_NOT_FOUND", "message": e.message }),
                );
            }
            let Some(prompt) = req_non_empty_str(&args, "prompt")
                .or_else(|| req_non_empty_str(&args, "message"))
                .map(ToOwned::to_owned)
            else {
                return refuse(
                    "MISSING_PROMPT",
                    json!({ "code": "MISSING_PROMPT", "message": "create requires 'prompt' or 'message'" }),
                );
            };
            let tz = match req_non_empty_str(&args, "timezone") {
                Some(raw) if jiff::tz::TimeZone::get(raw).is_err() => {
                    return refuse(
                        "INVALID_TIMEZONE",
                        json!({ "code": "INVALID_TIMEZONE", "timezone": raw, "message": format!("invalid IANA timezone '{raw}'") }),
                    );
                }
                Some(raw) => raw.to_owned(),
                None => owner.time_zone_of(&soul_id),
            };
            let place = match place {
                Some(name) if !name.contains(':') => {
                    return refuse(
                        "UNKNOWN_PLACE",
                        json!({ "code": "UNKNOWN_PLACE", "place": name, "message": "a place is the id of a chat; leave it out to report here, and name a group to write to in the prompt" }),
                    );
                }
                // The private chat of one assistant is not where another one works.
                Some(place) if !is_chat_of_another(owner, place, &soul_id) => place.to_owned(),
                _ => format!("web:{soul_id}"),
            };
            let now = owner.handle().clock().now();
            let now_ms = now.as_millis();
            let (cron, next_due_ms) = match schedule_time(&args, now, &tz) {
                Ok(time) => time,
                Err((code, message)) => {
                    return refuse(code, json!({ "code": code, "message": message }));
                }
            };
            let existing = load_schedules_from_book(owner, Some(&soul_id)).await;
            let id = req_non_empty_str(&args, "schedule_id")
                .or_else(|| req_non_empty_str(&args, "id"))
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("sched-{now_ms}-{}", existing.len() + 1));
            if existing.iter().any(|(_, s)| s.id == id) {
                return refuse(
                    "DUPLICATE_SCHEDULE_ID",
                    json!({ "code": "DUPLICATE_SCHEDULE_ID", "schedule_id": id }),
                );
            }
            let sched = PersistedSchedule {
                id,
                soul_id: soul_id.clone(),
                place: place.clone(),
                prompt,
                label: req_non_empty_str(&args, "label").map(ToOwned::to_owned),
                cron,
                watch: req_non_empty_str(&args, "watch").map(ToOwned::to_owned),
                watched_seq: owner.handle().last_seq_for_soul(Some(&soul_id)).await.ok(),
                timezone: tz,
                status: "active".to_owned(),
                next_due_ms,
                last_run_ms: None,
                created_at_ms: now_ms,
                from_others: taint == Taint::Untrusted,
            };
            match open_schedule(owner, &sched).await {
                Ok(_) => done(
                    json!({ "ok": true, "action": "create", "schedule": sched, "at": local_day(&sched) }),
                ),
                Err(e) => failed("STORE_ERROR", e.to_string()),
            }
        }
        "update" => update_schedule(owner, &args, taint).await,
        "pause" | "resume" | "delete" => {
            let Some(id) = req_non_empty_str(&args, "schedule_id")
                .or_else(|| req_non_empty_str(&args, "id"))
                .map(ToOwned::to_owned)
            else {
                return refuse(
                    "MISSING_SCHEDULE_ID",
                    json!({ "code": "MISSING_SCHEDULE_ID", "message": format!("{action} requires 'schedule_id'") }),
                );
            };
            let Some((exp_id, mut sched)) = load_schedules_from_book(owner, None)
                .await
                .into_iter()
                .find(|(_, s)| s.id == id)
            else {
                return refuse(
                    "SCHEDULE_NOT_FOUND",
                    json!({ "code": "SCHEDULE_NOT_FOUND", "schedule_id": id }),
                );
            };
            if let Some(refusal) = unnamed_elsewhere(&args, &sched, taint) {
                return refusal;
            }
            let next_state = match action {
                "delete" => {
                    sched.status = "deleted".to_owned();
                    ExpectationLifecycleState::Cancelled
                }
                "pause" => {
                    sched.status = "paused".to_owned();
                    ExpectationLifecycleState::Released
                }
                _ => {
                    sched.status = "active".to_owned();
                    if let Some(expr) = sched.cron.as_deref()
                        && let Ok(ms) =
                            next_cron_ms(expr, owner.handle().clock().now(), &sched.timezone)
                    {
                        sched.next_due_ms = ms;
                    }
                    ExpectationLifecycleState::Open
                }
            };
            match commit_schedule_update(owner, exp_id, Some(next_state), &sched).await {
                Ok(true) => done(json!({ "ok": true, "action": action, "schedule": sched })),
                Ok(false) => refuse(
                    "SCHEDULE_NOT_FOUND",
                    json!({ "code": "SCHEDULE_NOT_FOUND", "schedule_id": id }),
                ),
                Err(e) => failed("STORE_ERROR", e.to_string()),
            }
        }
        other => refuse(
            "INVALID_ACTION",
            json!({ "code": "INVALID_ACTION", "action": other, "allowed": ["list", "create", "update", "pause", "resume", "delete"], "message": format!("unknown schedule_manage action '{other}'") }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_protocol::{
        Action, ActionId, ActorId, Audience, CapabilityId, OpaquePayload, OriginActor, Taint,
    };

    #[test]
    fn a_new_schedule_reports_to_the_conversation_that_asked() {
        let filled = |payload: Value| -> Value {
            let mut action = Action {
                protocol_version: monoharness_protocol::CURRENT_PROTOCOL_VERSION,
                action_id: ActionId::new("a"),
                capability_id: CapabilityId::new(CAP_SCHEDULE_MANAGE),
                places: Vec::new(),
                audience: Audience::new([ActorId::new("owner")]),
                origin_actor: OriginActor::new(ActorId::new("owner")),
                taint: Taint::Trusted,
                payload: OpaquePayload::from_bytes(payload.to_string()),
                correlation_id: None,
                expected_effect: None,
                h_act: None,
                timestamp_ms: Time::from_millis(1),
            };
            fill_place(&mut action, &PlaceId::new("web:soul:1"));
            serde_json::from_slice(action.payload.as_bytes()).expect("json")
        };
        assert_eq!(filled(json!({ "action": "create" }))["place"], "web:soul:1");
        let named = json!({ "action": "create", "place": "tg:7" });
        assert_eq!(filled(named.clone()), named);
        let list = json!({ "action": "list" });
        assert_eq!(filled(list.clone()), list);
    }

    #[test]
    fn a_watch_waits_until_the_chat_is_quiet_but_not_for_ever() {
        let seen = Seen {
            seq: 9,
            messages: 2,
            first_ms: 1_000,
            last_ms: 200_000,
        };
        assert!(!seen.is_due(230_000), "people still write");
        assert!(seen.is_due(260_000), "quiet for a minute");
        let busy = Seen {
            last_ms: 300_500,
            ..seen
        };
        assert!(
            busy.is_due(301_000),
            "the first message is five minutes old"
        );
        assert!(!Seen::default().is_due(u64::MAX));
    }
}
