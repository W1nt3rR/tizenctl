//! Step and clamp arithmetic for setting levels (backlight 0-50, tint -15..15, ...).
//!
//! The values come from the command line, the config file and the monitor, so
//! nothing here may assume they are small. Plain `+` wraps in release builds:
//! `tizenctl b +9223372036854775807` once set the backlight to 0 instead of 50.
//!
//! This crate is kept to plain integer arithmetic with no dependencies so that
//! it can be formally verified with Google's Anneal; the specification and
//! proofs are in `verify/`. They show, for every possible input, that nothing
//! here panics or wraps and that `step` always lands inside its range.

#![no_std]

/// `a + b`, stopping at `i64::MIN` / `i64::MAX` instead of wrapping.
///
/// The same as `i64::saturating_add`, written out because Anneal's stable MIR
/// profile does not model that call yet.
pub fn add(a: i64, b: i64) -> i64 {
    if b > 0 && a > i64::MAX - b {
        i64::MAX
    } else if b < 0 && a < i64::MIN - b {
        i64::MIN
    } else {
        a + b
    }
}

/// `v` limited to `lo..=hi`. The same as `Ord::clamp` when `lo <= hi`, but it
/// never panics.
pub fn clamp(v: i64, lo: i64, hi: i64) -> i64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// `current` moved by `delta`, kept within `lo..=hi`.
pub fn step(current: i64, delta: i64, lo: i64, hi: i64) -> i64 {
    clamp(add(current, delta), lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_saturates() {
        assert_eq!(add(2, 3), 5);
        assert_eq!(add(i64::MAX, 1), i64::MAX);
        assert_eq!(add(i64::MIN, -1), i64::MIN);
        assert_eq!(add(i64::MAX, i64::MIN), -1);
    }

    #[test]
    fn add_matches_std_saturating_add() {
        let edges = [i64::MIN, i64::MIN + 1, -50, -1, 0, 1, 50, i64::MAX - 1, i64::MAX];
        for a in edges {
            for b in edges {
                assert_eq!(add(a, b), a.saturating_add(b), "{a} + {b}");
            }
        }
    }

    #[test]
    fn clamp_matches_ord_clamp() {
        for v in [i64::MIN, -16, -15, 0, 15, 16, i64::MAX] {
            assert_eq!(clamp(v, -15, 15), v.clamp(-15, 15));
        }
    }

    #[test]
    fn step_stays_in_range() {
        assert_eq!(step(48, 5, 0, 50), 50);
        assert_eq!(step(2, -5, 0, 50), 0);
        assert_eq!(step(50, i64::MAX, 0, 50), 50);
        assert_eq!(step(0, i64::MIN, 0, 50), 0);
        assert_eq!(step(i64::MAX, i64::MAX, -15, 15), 15);
    }
}
