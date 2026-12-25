//! Messages of connected apps that wait for an answer because the AI provider was away. People
//! there have no button to try again, so the assistant is asked again by itself.

use monoharness_protocol::{Percept, PlaceId, Time};

/// How long to wait before each further try.
const WAITS_MS: [u64; 4] = [60_000, 4 * 60_000, 10 * 60_000, 30 * 60_000];
/// What nobody answered and nothing went wrong with is forgotten after this time.
const REMEMBERED_MS: u64 = 2 * 60 * 60_000;
const MOST: usize = 100;

struct Question {
    soul: String,
    percept: Percept,
    heard: Time,
    tries: usize,
    again_at: Option<Time>,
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
}

impl Owed {
    /// A message to `soul` that asks for an answer. One that is asked again keeps its count.
    pub(super) fn heard(&mut self, soul: &str, percept: &Percept, now: Time) {
        self.questions.retain(|q| {
            q.again_at.is_some()
                || now.as_millis().saturating_sub(q.heard.as_millis()) < REMEMBERED_MS
        });
        let same = |q: &&mut Question| {
            q.percept.place == percept.place
                && q.percept.actor == percept.actor
                && q.percept.payload == percept.payload
        };
        if let Some(known) = self.questions.iter_mut().find(same) {
            known.again_at = None;
            return;
        }
        if self.questions.len() >= MOST {
            self.questions.remove(0);
        }
        self.questions.push(Question {
            soul: soul.to_owned(),
            percept: percept.clone(),
            heard: now,
            tries: 0,
            again_at: None,
        });
    }

    /// The turn at `place` ended by itself, with words or in silence.
    pub(super) fn settled(&mut self, place: &PlaceId) {
        (self.questions).retain(|q| q.percept.place != *place || q.again_at.is_some());
    }

    /// The turn at `place` failed.
    pub(super) fn failed(&mut self, place: &PlaceId, now: Time) -> Failed {
        let mut found = Failed::GivenUp;
        self.questions.retain_mut(|q| {
            if q.percept.place != *place || q.again_at.is_some() {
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
            q.again_at = Some(now.saturating_add_ms(*wait));
            true
        });
        found
    }

    /// What has to be asked again now, with the assistant it is for.
    pub(super) fn due(&mut self, now: Time) -> Vec<(String, Percept)> {
        let due = (self.questions.iter_mut()).filter(|q| q.again_at.is_some_and(|at| at <= now));
        due.map(|q| {
            q.again_at = None;
            (q.soul.clone(), q.percept.clone())
        })
        .collect()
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
    fn a_question_is_asked_again_until_it_is_answered_or_given_up() {
        let at = Time::from_millis;
        let place = PlaceId::new("wa:group:1");
        let mut owed = Owed::default();
        assert_eq!(owed.failed(&place, at(0)), Failed::GivenUp, "nobody asked");

        owed.heard("soul", &asks("sum", "kapan setor?"), at(0));
        assert_eq!(owed.failed(&place, at(0)), Failed::ComesLater);
        assert_eq!(owed.next(), Some(at(60_000)));
        assert!(owed.due(at(59_999)).is_empty());

        owed.heard("soul", &asks("tono", "di mana?"), at(1_000));
        owed.settled(&place);
        let again = owed.due(at(60_000));
        assert_eq!(again.len(), 1, "only what was not answered");
        assert_eq!(again[0].0, "soul");

        let mut now = 60_000;
        for wait in &WAITS_MS[1..] {
            owed.heard("soul", &again[0].1, at(now));
            assert_eq!(owed.failed(&place, at(now)), Failed::StillWaiting);
            now += wait;
            assert_eq!(owed.due(at(now)).len(), 1);
        }
        assert_eq!(owed.failed(&place, at(now)), Failed::GivenUp);
        assert_eq!(owed.next(), None);
    }

    #[test]
    fn what_was_answered_is_not_asked_again() {
        let place = PlaceId::new("wa:group:1");
        let mut owed = Owed::default();
        owed.heard("soul", &asks("sum", "halo"), Time::from_millis(0));
        owed.settled(&place);
        assert_eq!(owed.failed(&place, Time::from_millis(5)), Failed::GivenUp);
    }
}
