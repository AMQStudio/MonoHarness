//! Messages of connected apps that wait for an answer because the AI provider or the app itself was
//! away. People there have no button to try again, so the assistant is asked again by itself.

use std::path::PathBuf;

use monoharness_protocol::{Percept, PlaceId, Time};
use serde::{Deserialize, Serialize};

/// How long to wait before each further try.
const WAITS_MS: [u64; 4] = [60_000, 4 * 60_000, 10 * 60_000, 30 * 60_000];
/// What nobody answered and nothing went wrong with is forgotten after this time.
const REMEMBERED_MS: u64 = 2 * 60 * 60_000;
const MOST: usize = 100;
/// How long to wait for the app of a chat that is not connected at the time of the next try.
const APP_WAIT_MS: u64 = 30_000;
/// An answer that could not be tried for this long would only surprise people.
const TOO_LATE_MS: u64 = 24 * 60 * 60_000;

#[derive(Serialize, Deserialize)]
struct Question {
    soul: String,
    percept: Percept,
    heard: Time,
    tries: usize,
    again_at: Option<Time>,
    #[serde(default)]
    budget_hold: bool,
}

/// What a failed answer means for the people who wait for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Failed {
    /// It comes later: say so.
    ComesLater,
    /// They know already.
    StillWaiting,
    /// Nothing more is tried.
    GivenUp,
}

#[derive(Default)]
pub(super) struct Owed {
    questions: Vec<Question>,
    /// Where the questions with a time for the next try are kept, so that a restart forgets none.
    path: Option<PathBuf>,
}

impl Owed {
    /// Goes on with what is kept at `path`; a file that cannot be read counts as empty.
    pub(super) fn open(path: PathBuf) -> Self {
        let kept = std::fs::read(&path).ok();
        let questions = kept.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self {
            questions: questions.unwrap_or_default(),
            path: Some(path),
        }
    }

    fn keep(&self) {
        let Some(path) = &self.path else { return };
        let waiting: Vec<_> = (self.questions.iter())
            .filter(|q| q.again_at.is_some())
            .collect();
        let kept = serde_json::to_string(&waiting)
            .map_err(std::io::Error::other)
            .and_then(|text| crate::provider_presets::write_file_atomic(path, &text));
        if let Err(err) = kept {
            eprintln!("what still has to be answered was not kept: {err}");
        }
    }

    /// A message to `soul` that asks for an answer. One that is asked again keeps its count.
    pub(super) fn heard(&mut self, soul: &str, percept: &Percept, now: Time) {
        self.questions.retain(|q| {
            q.again_at.is_some()
                || now.as_millis().saturating_sub(q.heard.as_millis()) < REMEMBERED_MS
        });
        let same = |q: &&mut Question| {
            q.soul == soul
                && q.percept.place == percept.place
                && q.percept.actor == percept.actor
                && q.percept.payload == percept.payload
        };
        if let Some(known) = self.questions.iter_mut().find(same) {
            known.again_at = None;
            return;
        }
        if self.questions.len() >= MOST {
            // One that is asked again soon stays: somebody was told that the answer comes later.
            let oldest = self.questions.iter().position(|q| q.again_at.is_none());
            self.questions.remove(oldest.unwrap_or(0));
        }
        self.questions.push(Question {
            soul: soul.to_owned(),
            percept: percept.clone(),
            heard: now,
            tries: 0,
            again_at: None,
            budget_hold: false,
        });
    }

    /// `soul` answered at `place`, or its turn there ended in silence.
    pub(super) fn settled(&mut self, soul: &str, place: &PlaceId) {
        (self.questions)
            .retain(|q| q.soul != soul || q.percept.place != *place || q.again_at.is_some());
    }

    /// The turn of `soul` at `place` failed.
    pub(super) fn failed(&mut self, soul: &str, place: &PlaceId, now: Time) -> Failed {
        self.comes_later(soul, place, now, None)
    }

    /// Holds waiting guest messages at `place` until the daily token budget resets (`reset_ms`)
    /// or [`Self::wake_budget_waiters`] fires after the owner raises the limit.
    pub(super) fn hold_for_budget(&mut self, soul: &str, place: &PlaceId, reset_ms: u64) -> Failed {
        let mut found = Failed::GivenUp;
        let reset_at = Time::from_millis(reset_ms);
        for q in &mut self.questions {
            if q.soul != soul || q.percept.place != *place {
                continue;
            }
            if q.budget_hold {
                if found == Failed::GivenUp {
                    found = Failed::StillWaiting;
                }
                continue;
            }
            q.budget_hold = true;
            q.again_at = Some(reset_at);
            found = Failed::ComesLater;
        }
        if found == Failed::ComesLater {
            self.keep();
        }
        found
    }

    /// Wakes every message held for daily budget exhaustion once the limit has room again.
    pub(super) fn wake_budget_waiters(&mut self, soul: &str, now: Time) {
        let mut changed = false;
        for q in &mut self.questions {
            if q.soul == soul && q.budget_hold {
                q.budget_hold = false;
                q.again_at = Some(now);
                changed = true;
            }
        }
        if changed {
            self.keep();
        }
    }

    /// The answer of `soul` was ready, and the app of `place` was not connected.
    pub(super) fn app_was_away(&mut self, soul: &str, place: &PlaceId, now: Time) {
        self.comes_later(soul, place, now, Some(APP_WAIT_MS));
    }

    fn comes_later(
        &mut self,
        soul: &str,
        place: &PlaceId,
        now: Time,
        after_ms: Option<u64>,
    ) -> Failed {
        let mut found = Failed::GivenUp;
        self.questions.retain_mut(|q| {
            if q.soul != soul || q.percept.place != *place || q.again_at.is_some() {
                return true;
            }
            let Some(wait) = WAITS_MS.get(q.tries) else {
                return false;
            };
            if q.tries == 0 {
                found = Failed::ComesLater;
            } else if found == Failed::GivenUp {
                found = Failed::StillWaiting;
            }
            q.tries += 1;
            q.again_at = Some(now.saturating_add_ms(after_ms.unwrap_or(*wait)));
            true
        });
        if found != Failed::GivenUp {
            self.keep();
        }
        found
    }

    /// What has to be asked again now, with the assistant it is for. It waits while `can_answer`
    /// says that the app of its chat is away, as it is for a moment after a start.
    pub(super) fn due(
        &mut self,
        now: Time,
        can_answer: impl Fn(&str, &PlaceId) -> bool,
    ) -> Vec<(String, Percept)> {
        let before = self.questions.len();
        let mut due = Vec::new();
        self.questions.retain_mut(|q| {
            if q.again_at.is_none_or(|at| at > now) {
                return true;
            }
            if can_answer(&q.soul, &q.percept.place) {
                q.again_at = None;
                q.budget_hold = false;
                due.push((q.soul.clone(), q.percept.clone()));
                return true;
            }
            q.again_at = Some(now.saturating_add_ms(APP_WAIT_MS));
            now.as_millis().saturating_sub(q.heard.as_millis()) < TOO_LATE_MS
        });
        if !due.is_empty() || self.questions.len() != before {
            self.keep();
        }
        due
    }

    pub(super) fn next(&self) -> Option<Time> {
        self.questions.iter().filter_map(|q| q.again_at).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_protocol::{ActorId, Audience, OpaquePayload};

    fn asks(who: &str, text: &str) -> Percept {
        Percept::minimal(
            ActorId::new(who),
            PlaceId::new("wa:group:1"),
            Audience::new([ActorId::new(who)]),
            Time::from_millis(1),
            OpaquePayload(text.as_bytes().to_vec()),
        )
    }

    #[test]
    fn a_question_waits_for_the_app_of_its_chat() {
        let at = Time::from_millis;
        let place = PlaceId::new("wa:group:1");
        let mut owed = Owed::default();
        owed.heard("mia", &asks("sum", "kapan setor?"), at(0));
        owed.failed("mia", &place, at(0));
        assert!(owed.due(at(60_000), |_, _| false).is_empty());
        assert_eq!(owed.next(), Some(at(90_000)));
        assert_eq!(owed.due(at(90_000), |soul, _| soul == "mia").len(), 1);

        owed.failed("mia", &place, at(90_000));
        assert!(owed.due(at(TOO_LATE_MS), |_, _| false).is_empty());
        assert_eq!(owed.next(), None, "nobody expects it any more");
    }

    #[test]
    fn a_question_is_asked_again_until_it_is_answered_or_given_up() {
        let at = Time::from_millis;
        let place = PlaceId::new("wa:group:1");
        let mut owed = Owed::default();
        assert_eq!(
            owed.failed("soul", &place, at(0)),
            Failed::GivenUp,
            "nobody asked"
        );

        owed.heard("soul", &asks("sum", "kapan setor?"), at(0));
        assert_eq!(owed.failed("soul", &place, at(0)), Failed::ComesLater);
        assert_eq!(owed.next(), Some(at(60_000)));
        assert!(owed.due(at(59_999), |_, _| true).is_empty());

        owed.heard("soul", &asks("tono", "di mana?"), at(1_000));
        owed.settled("soul", &place);
        let again = owed.due(at(60_000), |_, _| true);
        assert_eq!(again.len(), 1, "only what was not answered");
        assert_eq!(again[0].0, "soul");

        let mut now = 60_000;
        for wait in &WAITS_MS[1..] {
            owed.heard("soul", &again[0].1, at(now));
            assert_eq!(owed.failed("soul", &place, at(now)), Failed::StillWaiting);
            now += wait;
            assert_eq!(owed.due(at(now), |_, _| true).len(), 1);
        }
        assert_eq!(owed.failed("soul", &place, at(now)), Failed::GivenUp);
        assert_eq!(owed.next(), None);
    }

    #[test]
    fn what_was_answered_is_not_asked_again() {
        let place = PlaceId::new("wa:group:1");
        let mut owed = Owed::default();
        owed.heard("soul", &asks("sum", "halo"), Time::from_millis(0));
        owed.settled("soul", &place);
        assert_eq!(
            owed.failed("soul", &place, Time::from_millis(5)),
            Failed::GivenUp
        );
    }

    #[test]
    fn each_assistant_owes_its_own_answers_and_a_restart_forgets_none() {
        let at = Time::from_millis;
        let place = PlaceId::new("wa:group:1");
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("owed.json");
        let mut owed = Owed::open(path.clone());
        owed.heard("soul", &asks("sum", "halo"), at(0));
        owed.heard("mia", &asks("sum", "halo"), at(0));
        owed.settled("mia", &place);
        assert_eq!(owed.failed("mia", &place, at(1)), Failed::GivenUp);
        assert_eq!(owed.failed("soul", &place, at(1)), Failed::ComesLater);
        // Whatever comes in meanwhile, what was promised stays.
        for n in 0..=MOST {
            owed.heard("soul", &asks("tono", &n.to_string()), at(2));
        }

        let mut owed = Owed::open(path.clone());
        assert_eq!(owed.next(), Some(at(60_001)));
        assert_eq!(
            owed.due(at(60_001), |_, _| true),
            [("soul".to_owned(), asks("sum", "halo"))]
        );
        assert_eq!(Owed::open(path).next(), None);
    }

    #[test]
    fn budget_hold_queues_guest_until_reset_or_early_limit_raise() {
        let at = Time::from_millis;
        let place = PlaceId::new("wa:group:1");
        let mut owed = Owed::default();
        owed.heard("soul", &asks("guest", "ada promo?"), at(100));
        assert_eq!(
            owed.hold_for_budget("soul", &place, 86_400_000),
            Failed::ComesLater
        );
        // Second call while already held stays silent.
        assert_eq!(
            owed.hold_for_budget("soul", &place, 86_400_000),
            Failed::StillWaiting
        );
        assert!(owed.due(at(60_000), |_, _| true).is_empty());

        // Raising the budget wakes held messages immediately.
        owed.wake_budget_waiters("soul", at(60_000));
        let due = owed.due(at(60_000), |_, _| true);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1.actor.as_str(), "guest");
    }
}
