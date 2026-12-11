//! The watermark of a staging's journal (PRD §7.2, §7.4): when the newest
//! command admitted for it was issued, so that an older one, redelivered
//! late, never replaces it.
//!
//! A command's time is its `issued_at` to the second: a comment's
//! `created_at` as GitHub gave it, else the clock when its receipt was
//! written. Within one second, comments are ordered by their ids, which
//! GitHub gives in the order it creates them; a command of another surface
//! has no place among them.

use std::{fmt, time::Duration};

use serde::{Deserialize, Serialize};

use crate::staging::rfc3339;

/// The newest second a command was admitted in, and its greatest comment id.
///
/// The comment id is the greatest admitted in that second (none while only
/// other surfaces' commands were); a command's own watermark is its second
/// and, for a comment, its id.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watermark {
    /// Seconds since the epoch.
    pub second: u64,
    pub comment: Option<u64>,
}

impl Watermark {
    /// Whether the command `issued` is older than the watermark: of an
    /// older second, or a comment of the same second whose id is below the
    /// kept comment id. A command of another surface in the same second,
    /// or a comment beside one, is not.
    #[must_use]
    pub const fn stale(&self, issued: &Self) -> bool {
        issued.second < self.second
            || issued.second == self.second
                && matches!((issued.comment, self.comment), (Some(c), Some(kept)) if c < kept)
    }

    /// Moves the watermark to the admitted command `issued`: a newer
    /// second replaces it, comment id included; the same second keeps the
    /// greatest comment id, which another surface's command leaves as it is.
    pub fn admit(&mut self, issued: &Self) {
        if issued.second > self.second {
            *self = *issued;
        } else if issued.second == self.second {
            self.comment = self.comment.max(issued.comment);
        }
    }
}

impl fmt::Display for Watermark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&rfc3339(Duration::from_secs(self.second)))?;
        self.comment
            .map_or(Ok(()), |id| write!(f, " (comment {id})"))
    }
}

/// The second since the epoch of an RFC 3339 UTC time from 1970 on,
/// `2026-12-07T10:00:00Z`, a fraction of a second (`…:00.5Z`) dropped;
/// `None` for anything else (another offset, a date that does not exist).
#[must_use]
pub fn second(at: &str) -> Option<u64> {
    let (civil, fraction) = (at.get(..19)?, at.get(19..)?.strip_suffix('Z')?);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !(fraction.is_empty() || fraction.strip_prefix('.').is_some_and(digits)) {
        return None;
    }
    let field = |from: usize, to: usize| civil.get(from..to).filter(|s| digits(s))?.parse().ok();
    let (year, month, day): (u64, u64, u64) = (field(0, 4)?, field(5, 7)?, field(8, 10)?);
    let clock: (u64, u64, u64) = (field(11, 13)?, field(14, 16)?, field(17, 19)?);
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days since the epoch (H. Hinnant's `days_from_civil`), years from March.
    let year = if month <= 2 { year - 1 } else { year };
    let (era, yoe) = (year / 400, year % 400);
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = (era * 146_097 + doe).checked_sub(719_468)?;
    let second = days * 86_400 + clock.0 * 3_600 + clock.1 * 60 + clock.2;
    // what does not exist (Feb 30, 24:00) does not come back the same
    rfc3339(Duration::from_secs(second))
        .starts_with(civil)
        .then_some(second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_to_the_second() {
        for t in [0, 951_782_400, 1_800_000_000, 4_102_444_799] {
            assert_eq!(second(&rfc3339(Duration::from_secs(t))), Some(t));
        }
        assert_eq!(second("2027-01-15T08:02:00.5Z"), Some(1_800_000_120));
        for bad in [
            "",
            "2027-01-15T08:02:00",
            "2027-01-15T08:02:00+00:00",
            "2027-01-15 08:02:00Z",
            "2027-01-15T08:02:00.Z",
            "2027-02-30T08:02:00Z",
            "2027-01-15T24:00:00Z",
            "1969-12-31T23:59:59Z",
            "2027-1-15T08:02:00Z",
            "+027-01-15T08:02:00Z",
        ] {
            assert_eq!(second(bad), None, "{bad}");
        }
    }

    #[test]
    fn an_older_second_or_a_lower_comment_of_the_same_second_is_stale() {
        let at = |second, comment| Watermark { second, comment };
        let mut mark = Watermark::default();
        mark.admit(&at(10, Some(200)));
        assert!(!mark.stale(&at(10, None)));
        mark.admit(&at(10, None));
        assert_eq!(mark, at(10, Some(200)));
        assert!(mark.stale(&at(10, Some(199))));
        assert!(mark.stale(&at(9, None)));
        assert!(!mark.stale(&at(10, Some(201))));
        assert!(!mark.stale(&at(11, Some(1))));
        mark.admit(&at(11, None));
        assert_eq!(mark, at(11, None));
        assert!(!mark.stale(&at(11, Some(1))));
        mark.admit(&at(11, Some(1)));
        assert_eq!(mark.to_string(), "1970-01-01T00:00:11Z (comment 1)");
    }
}
