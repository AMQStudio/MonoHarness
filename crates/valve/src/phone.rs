//! Phone numbers as people write them: `0812-3000-1111`, `62812…`, `+62 812…`, `+62 (0)812…`.

/// Shorter than this it is no phone number.
const SHORTEST: usize = 7;

/// Whether `code` is the calling code of a country or region. No code begins with another one, so
/// what stands in front of a number is a code or it is a part of the number.
fn is_country_code(code: &str) -> bool {
    if !matches!(code.len(), 1..=3) {
        return false;
    }
    match code.parse::<u16>() {
        Ok(n) if code.len() == 1 => matches!(n, 1 | 7),
        Ok(n) if code.len() == 2 => matches!(
            n,
            20 | 27 | 30..=34 | 36 | 39 | 40 | 41 | 43..=49 | 51..=58 | 60..=66 | 81 | 82 | 84 | 86 | 90..=95 | 98
        ),
        Ok(n) => matches!(
            n / 10,
            21..=26 | 29 | 35 | 37 | 38 | 42 | 50 | 59 | 67..=69 | 80 | 85 | 87 | 88 | 96 | 97 | 99
        ),
        Err(_) => false,
    }
}

/// The digits a number can have inside its country, from digits alone: without the zero in front,
/// and without a country code where one can be there.
#[must_use]
pub fn local_forms(digits: &str) -> Vec<&str> {
    let bare = digits.trim_start_matches('0');
    let mut forms = vec![bare];
    // `08…` is written inside the country; `00…` in front of a country code.
    if bare.len() == digits.len() || digits.starts_with("00") {
        forms.extend(
            (1..=3)
                .filter_map(|n| bare.split_at_checked(n))
                .filter(|(code, _)| is_country_code(code))
                .map(|(_, rest)| rest.trim_start_matches('0')),
        );
    }
    forms.retain(|form| form.len() >= SHORTEST);
    forms
}

/// Whether the number somebody wrote is the one in the id of an account
/// (`wa:user:62812…@s.whatsapp.net`), which has its country code.
#[must_use]
pub fn is_number_of(written: &str, account_id: &str) -> bool {
    let digits: String = written.chars().filter(char::is_ascii_digit).collect();
    let abroad = written.trim_start().starts_with('+') || digits.starts_with("00");
    let bare = digits.trim_start_matches('0');
    if bare.len() < SHORTEST {
        return false;
    }
    // `+62 0812…`: the zero does not belong behind a country code.
    let without_zero = (1..=3)
        .filter_map(|n| bare.split_at_checked(n))
        .find(|(code, rest)| is_country_code(code) && rest.starts_with('0'))
        .map(|(code, rest)| format!("{code}{}", rest.trim_start_matches('0')));
    let at_home = |id: &str, number: &str| id.strip_suffix(number).is_some_and(is_country_code);
    // The whole name of the account is the number; digits somewhere in a name are anybody's.
    let name = account_id.split('@').next().unwrap_or_default();
    let name = name.rsplit(':').next().unwrap_or_default();
    Some(name.trim_start_matches('+'))
        .filter(|id| id.len() >= SHORTEST && id.bytes().all(|b| b.is_ascii_digit()))
        .is_some_and(|id| {
            let whole = digits.len() == bare.len() || abroad;
            (whole && (id == bare || without_zero.as_deref() == Some(id)))
                || (!abroad && (at_home(id, bare) || at_home(id, &digits)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_known_however_long_it_is_and_however_it_is_written() {
        for local in ["811300011", "8113000111", "81130001111", "812300011112"] {
            let id = format!("wa:user:62{local}@s.whatsapp.net");
            for written in [
                format!("0{local}"),
                format!("62{local}"),
                format!("+62{local}"),
                format!("+62 0{local}"),
                format!("+62 (0){local}"),
                format!("0062{local}"),
                local.to_owned(),
                format!("0{}-{} {}", &local[..3], &local[3..6], &local[6..]),
            ] {
                assert!(is_number_of(&written, &id), "{written} is {id}");
            }
        }
    }

    #[test]
    fn digits_inside_a_name_are_no_number() {
        for id in [
            "matrix:user:@6281230001111:evil.org",
            "app:user:hasan-6281230001111",
            "app:user:6281230001111x",
        ] {
            assert!(!is_number_of("0812-3000-1111", id), "{id}");
        }
        assert!(is_number_of("0812-3000-1111", "app:user:+6281230001111"));
    }

    #[test]
    fn a_longer_number_with_the_same_end_is_somebody_else() {
        // 0881-2300-01111 ends like 0812-3000-1111.
        let other = "wa:user:62881230001111@s.whatsapp.net";
        for written in ["0812-3000-1111", "+62 812 3000 1111", "6281230001111"] {
            assert!(!is_number_of(written, other), "{written}");
        }
        assert!(!is_number_of(
            "08123000111",
            "wa:user:6281230001111@s.whatsapp.net"
        ));
        assert!(!is_number_of(
            "+65 81230001111",
            "wa:user:6281230001111@s.whatsapp.net"
        ));
        assert!(!is_number_of(
            "1111",
            "wa:user:6281230001111@s.whatsapp.net"
        ));
    }
}
