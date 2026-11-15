//! Latest-wins request coalescing for one monitor.
//!
//! While a request is in flight, new slider positions or hotkey steps for the
//! same setting are merged, so a fast drag sends a handful of requests instead
//! of hundreds and always ends on the final value.

use std::collections::BTreeMap;

use crate::settings::{Setting, Target};

#[derive(Debug, Default, Clone)]
pub struct Pending {
    sets: BTreeMap<Setting, Target>,
}

impl Pending {
    pub fn push(&mut self, s: Setting, t: Target) {
        let merged = match self.sets.get(&s) {
            Some(old) => old.merge(t),
            None => t,
        };
        self.sets.insert(s, merged);
    }

    /// Backlight first: it is what the user is watching.
    pub fn take(&mut self) -> Option<(Setting, Target)> {
        let key = *self.sets.keys().next()?;
        self.sets.remove(&key).map(|t| (key, t))
    }

    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    pub fn clear(&mut self) {
        self.sets.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_coalesces_to_last_value() {
        let mut p = Pending::default();
        for v in 0..=40 {
            p.push(Setting::Backlight, Target::Abs(v));
        }
        assert_eq!(p.take(), Some((Setting::Backlight, Target::Abs(40))));
        assert!(p.is_empty());
    }

    #[test]
    fn held_hotkey_accumulates_steps() {
        let mut p = Pending::default();
        for _ in 0..5 {
            p.push(Setting::Backlight, Target::Rel(-3));
        }
        assert_eq!(p.take(), Some((Setting::Backlight, Target::Rel(-15))));
    }

    #[test]
    fn settings_are_independent_and_backlight_first() {
        let mut p = Pending::default();
        p.push(Setting::Volume, Target::Abs(10));
        p.push(Setting::Backlight, Target::Abs(20));
        assert_eq!(p.take().unwrap().0, Setting::Backlight);
        assert_eq!(p.take().unwrap().0, Setting::Volume);
        assert_eq!(p.take(), None);
    }
}
