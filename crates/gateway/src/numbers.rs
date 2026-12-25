//! Phone numbers a model copied wrongly: `0812-3000-1111` easily loses one of its repeated digits.
use monoharness_valve::phone::local_forms;
use std::collections::VecDeque;

/// How many of the numbers people wrote last are remembered.
const KEPT: usize = 200;
/// The digits a phone number can have, its country code included.
const LENGTH: std::ops::RangeInclusive<usize> = 9..=15;

/// The phone numbers people wrote, as digits only.
#[derive(Debug, Default)]
pub(crate) struct WrittenNumbers(VecDeque<String>);

impl WrittenNumbers {
    pub(crate) fn note(&mut self, text: &str) {
        for number in numbers_in(text) {
            self.0.retain(|known| *known != number);
            self.0.push_back(number);
            if self.0.len() > KEPT {
                self.0.pop_front();
            }
        }
    }

    /// A number in `text` that nobody wrote but that is one digit off a number somebody did: the
    /// number as it stands there, and as it was written.
    pub(crate) fn mistyped(&self, text: &str) -> Option<(String, &str)> {
        numbers_in(text).into_iter().find_map(|given| {
            let forms = local_forms(&given);
            let any = |same: fn(&str, &str) -> bool| {
                (self.0.iter().rev()).find(|known| {
                    let known = local_forms(known);
                    forms.iter().any(|a| known.iter().any(|b| same(a, b)))
                })
            };
            if any(|a, b| a == b).is_some() {
                return None;
            }
            let meant = any(|a, b| lacks_one(a, b) || lacks_one(b, a))?;
            Some((given, meant.as_str()))
        })
    }
}

/// Runs of digits as long as a phone number, whatever single sign people put between them.
fn numbers_in(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut digits = String::new();
    let mut gap = 0;
    for c in text.chars().chain(['\n']) {
        if c.is_ascii_digit() {
            digits.push(c);
            gap = 0;
        } else if gap == 0 && matches!(c, ' ' | '-' | '.') {
            gap = 1;
        } else {
            if LENGTH.contains(&digits.len()) {
                found.push(std::mem::take(&mut digits));
            }
            digits.clear();
            gap = 0;
        }
    }
    found
}

/// Whether `short` is `long` with one digit left out.
fn lacks_one(short: &str, long: &str) -> bool {
    let (short, long) = (short.as_bytes(), long.as_bytes());
    if short.len() + 1 != long.len() {
        return false;
    }
    let same = short.iter().zip(long).take_while(|(a, b)| a == b).count();
    short[same..] == long[same + 1..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_with_a_digit_lost_or_added_is_told_from_the_one_written() {
        let mut written = WrittenNumbers::default();
        written.note("istri saya lina 0812-3000-1111 sama teknisi dodik 0813-3000-2222.");
        let wrong = written.mistyped(r#"{"phones":["08123000111"]}"#);
        assert_eq!(wrong, Some(("08123000111".to_owned(), "081230001111")));
        assert!(written.mistyped("+62 813 3000 22222").is_some());
        for right in [
            r#"["081230001111","6281330002222"]"#,
            "+62 812-3000-1111",
            "+62 0812-3000-1111",
            "(+62) 812 3000 1111",
            // Somebody else, and no phone number at all.
            "0857-0001-0001",
            "cuci 75.000 per unit",
        ] {
            assert_eq!(written.mistyped(right), None, "{right}");
        }
    }

    #[test]
    fn two_people_with_neighbouring_numbers_stay_two() {
        let mut written = WrittenNumbers::default();
        written.note("Ratna 085700010001");
        assert_eq!(written.mistyped("085700010002"), None);
        // Numbers have 10 to 13 digits; one that was written is right, whatever its length.
        written.note("0857-0001-00012");
        assert_eq!(written.mistyped("+62 857 0001 0001"), None);
        assert_eq!(written.mistyped("+62 857 0001 00012"), None);
    }
}
