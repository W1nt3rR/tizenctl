//! Time-of-day backlight schedule (pure logic, generic over time zone for tests).

use std::collections::HashMap;

use chrono::{DateTime, Days, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};

use crate::settings::Setting;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Schedule {
    pub enabled: bool,
    /// Fade from the previous entry's value over this many minutes (0 = jump).
    pub fade_minutes: u32,
    #[serde(rename = "entry", skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<Entry>,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule { enabled: true, fade_minutes: 0, entries: Vec::new() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    /// `HH:MM`, `sunrise`, `sunset`, optionally with an offset like `sunset-30m` or `07:00+1h`.
    pub at: String,
    pub backlight: i64,
    /// Monitor names; empty = all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub monitors: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Anchor {
    Clock(NaiveTime),
    Sunrise,
    Sunset,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeSpec {
    pub anchor: Anchor,
    pub offset_min: i64,
}

/// The largest offset an entry may have, either way: a day. [`Schedule::plan`]
/// looks two days back and ahead, which covers every entry within this.
pub const MAX_OFFSET_MIN: i64 = 24 * 60;

impl TimeSpec {
    pub fn parse(s: &str) -> Result<TimeSpec, String> {
        let s = s.trim().to_ascii_lowercase();
        let bad = || {
            format!("bad schedule time {s:?}: use HH:MM, sunrise or sunset, optionally +/-NNm or +/-Nh (at most 24h)")
        };
        let split = s.char_indices().skip(1).find(|&(_, c)| c == '+' || c == '-').map(|(i, _)| i);
        let (base, off) = match split {
            Some(i) => (&s[..i], Some(&s[i..])),
            None => (s.as_str(), None),
        };
        let anchor = match base.trim() {
            "sunrise" => Anchor::Sunrise,
            "sunset" => Anchor::Sunset,
            t => Anchor::Clock(NaiveTime::parse_from_str(t, "%H:%M").map_err(|_| bad())?),
        };
        let offset_min = match off {
            None => 0,
            Some(o) => {
                let (sign, rest) = o.split_at(1);
                let sign = if sign == "-" { -1 } else { 1 };
                let rest = rest.trim();
                let (num, mult) = if let Some(n) = rest.strip_suffix('h') {
                    (n, 60)
                } else if let Some(n) = rest.strip_suffix('m') {
                    (n, 1)
                } else {
                    (rest, 1)
                };
                // Hand-edited configs can hold anything: no overflow, and no offset
                // so large that adding it to a date fails later.
                num.trim()
                    .parse::<i64>()
                    .ok()
                    .and_then(|n| n.checked_mul(mult))
                    .and_then(|n| n.checked_mul(sign))
                    .filter(|n| n.abs() <= MAX_OFFSET_MIN)
                    .ok_or_else(bad)?
            }
        };
        Ok(TimeSpec { anchor, offset_min })
    }

    pub fn needs_location(&self) -> bool {
        !matches!(self.anchor, Anchor::Clock(_))
    }

    /// When this spec fires on `date` in `tz`, or None (no sun event / nonexistent local time).
    pub fn on<Tz: TimeZone>(&self, date: NaiveDate, tz: &Tz, loc: Option<(f64, f64)>) -> Option<DateTime<Tz>> {
        let base = match self.anchor {
            Anchor::Clock(t) => tz.from_local_datetime(&date.and_time(t)).earliest()?,
            Anchor::Sunrise | Anchor::Sunset => {
                let (lat, lon) = loc?;
                let (rise, set) = sun_times(date, lat, lon)?;
                let t = if self.anchor == Anchor::Sunrise { rise } else { set };
                t.with_timezone(tz)
            }
        };
        base.checked_add_signed(Duration::try_minutes(self.offset_min)?)
    }
}

impl Schedule {
    pub fn validate(&self) -> Result<(), String> {
        for e in &self.entries {
            TimeSpec::parse(&e.at)?;
            let (lo, hi) = Setting::Backlight.range();
            if !(lo..=hi).contains(&e.backlight) {
                return Err(format!("schedule entry {:?}: backlight {} is outside {lo}-{hi}", e.at, e.backlight));
            }
        }
        Ok(())
    }

    pub fn needs_location(&self) -> bool {
        self.entries.iter().any(|e| TimeSpec::parse(&e.at).map(|t| t.needs_location()).unwrap_or(false))
    }

    fn applies(e: &Entry, monitor: &str) -> bool {
        e.monitors.is_empty() || e.monitors.iter().any(|m| m.eq_ignore_ascii_case(monitor))
    }

    /// The schedule's target for `monitor` at `now`.
    pub fn plan<Tz: TimeZone>(&self, now: &DateTime<Tz>, loc: Option<(f64, f64)>, monitor: &str) -> Option<Plan<Tz>> {
        let tz = now.timezone();
        let today = now.date_naive();
        let mut events: Vec<(DateTime<Tz>, i64)> = Vec::new();
        // An entry's offset is at most a day, so the event in force came from at most
        // two days ago, and the next one from at most two days ahead.
        let first = today.checked_sub_days(Days::new(2))?;
        for day in first.iter_days().take(5) {
            for e in self.entries.iter().filter(|e| Self::applies(e, monitor)) {
                if let Some(t) = TimeSpec::parse(&e.at).ok().and_then(|s| s.on(day, &tz, loc)) {
                    events.push((t, e.backlight));
                }
            }
        }
        events.sort_by(|a, b| a.0.cmp(&b.0));
        let idx = events.iter().rposition(|(t, _)| t <= now)?;
        let (since, value) = events[idx].clone();
        let next = events.get(idx + 1).map(|(t, _)| t.clone());

        let fade = Duration::minutes(self.fade_minutes as i64);
        let mut target = value;
        let mut fading = false;
        // Fade from the value in force before `since`: the last earlier event, not
        // a same-time entry that this one overrides.
        let before = events[..idx].iter().rev().find(|(t, _)| *t < since).map(|(_, v)| *v);
        if let (true, Some(from)) = (self.fade_minutes > 0 && *now < since.clone() + fade, before) {
            let frac = (now.clone() - since.clone()).num_seconds() as f64 / fade.num_seconds() as f64;
            target = (from as f64 + (value as f64 - from as f64) * frac.clamp(0.0, 1.0)).round() as i64;
            fading = target != value;
        }
        Some(Plan { value: target, target: value, since, next, fading })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan<Tz: TimeZone> {
    /// The value now: part way through a fade, between the previous entry's value
    /// and `target`.
    pub value: i64,
    /// The value of the entry in force.
    pub target: i64,
    /// Start of the entry currently in force.
    pub since: DateTime<Tz>,
    pub next: Option<DateTime<Tz>>,
    pub fading: bool,
}

/// Decides when to apply schedule values without fighting manual changes:
/// a manual change pauses the schedule for that monitor until its next entry.
#[derive(Debug, Default)]
pub struct Runner {
    applied: HashMap<String, (i64, i64)>,
    paused_until: HashMap<String, i64>,
}

impl Runner {
    /// Values to apply now. Marks them applied; call `forget` if applying fails.
    pub fn due<Tz: TimeZone>(
        &mut self,
        sched: &Schedule,
        now: &DateTime<Tz>,
        loc: Option<(f64, f64)>,
        monitors: &[String],
    ) -> Vec<(String, i64)> {
        if !sched.enabled {
            return Vec::new();
        }
        let ts = now.timestamp();
        let mut out = Vec::new();
        for m in monitors {
            let key = m.to_ascii_lowercase();
            if let Some(&until) = self.paused_until.get(&key) {
                if ts < until {
                    continue;
                }
                self.paused_until.remove(&key);
            }
            let Some(plan) = sched.plan(now, loc, m) else { continue };
            let stamp = (plan.since.timestamp(), plan.value);
            if self.applied.get(&key) != Some(&stamp) {
                self.applied.insert(key, stamp);
                out.push((m.clone(), plan.value));
            }
        }
        out
    }

    pub fn manual_change<Tz: TimeZone>(
        &mut self,
        sched: &Schedule,
        now: &DateTime<Tz>,
        loc: Option<(f64, f64)>,
        monitor: &str,
    ) {
        let key = monitor.to_ascii_lowercase();
        let until =
            sched.plan(now, loc, monitor).and_then(|p| p.next).map(|n| n.timestamp()).unwrap_or(now.timestamp() + 3600);
        self.paused_until.insert(key, until);
    }

    pub fn forget(&mut self, monitor: &str) {
        self.applied.remove(&monitor.to_ascii_lowercase());
    }

    /// Re-apply everything on the next tick (after resume, reload, or "resume schedule").
    pub fn reset(&mut self) {
        self.applied.clear();
        self.paused_until.clear();
    }

    pub fn is_paused(&self, monitor: &str, now_ts: i64) -> bool {
        self.paused_until.get(&monitor.to_ascii_lowercase()).is_some_and(|&u| now_ts < u)
    }
}

/// Sunrise and sunset (UTC) for a date, using the standard sunrise equation.
/// Accurate to a minute or two, which is plenty for dimming a monitor.
/// None during polar day/night.
pub fn sun_times(date: NaiveDate, lat: f64, lon: f64) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1)?;
    let jd_noon = 2440587.5 + (date - epoch).num_days() as f64 + 0.5;
    let n = (jd_noon - 2451545.0 + 0.0008).round();
    let j_star = n - lon / 360.0;
    let m = (357.5291 + 0.98560028 * j_star).rem_euclid(360.0);
    let mr = m.to_radians();
    let c = 1.9148 * mr.sin() + 0.02 * (2.0 * mr).sin() + 0.0003 * (3.0 * mr).sin();
    let lambda = (m + c + 180.0 + 102.9372).rem_euclid(360.0).to_radians();
    let j_transit = 2451545.0 + j_star + 0.0053 * mr.sin() - 0.0069 * (2.0 * lambda).sin();
    let sin_d = lambda.sin() * 23.4397f64.to_radians().sin();
    let cos_d = sin_d.asin().cos();
    let phi = lat.to_radians();
    let cos_w = ((-0.833f64).to_radians().sin() - phi.sin() * sin_d) / (phi.cos() * cos_d);
    if !(-1.0..=1.0).contains(&cos_w) {
        return None;
    }
    let w = cos_w.acos().to_degrees();
    let to_utc = |jd: f64| Utc.timestamp_opt(((jd - 2440587.5) * 86400.0).round() as i64, 0).single();
    Some((to_utc(j_transit - w / 360.0)?, to_utc(j_transit + w / 360.0)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Timelike};

    const LONDON: (f64, f64) = (51.48, 0.0);

    fn bst() -> FixedOffset {
        FixedOffset::east_opt(3600).unwrap()
    }

    fn at(h: u32, m: u32) -> DateTime<FixedOffset> {
        bst().with_ymd_and_hms(2026, 6, 21, h, m, 0).unwrap()
    }

    fn sched(entries: &[(&str, i64)]) -> Schedule {
        Schedule {
            enabled: true,
            fade_minutes: 0,
            entries: entries
                .iter()
                .map(|(a, b)| Entry { at: a.to_string(), backlight: *b, monitors: vec![] })
                .collect(),
        }
    }

    #[test]
    fn parse_specs() {
        assert_eq!(TimeSpec::parse("07:30").unwrap().offset_min, 0);
        assert_eq!(TimeSpec::parse("sunset-30m").unwrap(), TimeSpec { anchor: Anchor::Sunset, offset_min: -30 });
        assert_eq!(TimeSpec::parse("Sunrise+1h").unwrap(), TimeSpec { anchor: Anchor::Sunrise, offset_min: 60 });
        assert_eq!(TimeSpec::parse("22:00-15").unwrap().offset_min, -15);
        assert!(TimeSpec::parse("25:00").is_err());
        assert!(TimeSpec::parse("noon").is_err());
    }

    #[test]
    fn offsets_are_bounded() {
        assert_eq!(TimeSpec::parse("12:00+24h").unwrap().offset_min, MAX_OFFSET_MIN);
        assert_eq!(TimeSpec::parse("12:00-1440m").unwrap().offset_min, -MAX_OFFSET_MIN);
        for bad in ["12:00+25h", "sunset-1441", "sunrise+200000000000000000h", "07:00+9223372036854775807m"] {
            assert!(TimeSpec::parse(bad).is_err(), "{bad}");
            assert!(sched(&[(bad, 10)]).validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn day_long_offsets_leave_no_gaps() {
        // 23:00+24h from the day before yesterday is in force at noon today.
        let s = sched(&[("23:00+24h", 30)]);
        let p = s.plan(&at(12, 0), None, "x").unwrap();
        assert_eq!(p.value, 30);
        assert_eq!(p.since, at(23, 0) - Duration::days(1));
        assert_eq!(p.next.unwrap(), at(23, 0));
        // Tomorrow's 00:30-24h fired at 00:30 today.
        let s = sched(&[("00:30-24h", 5)]);
        assert_eq!(s.plan(&at(12, 0), None, "x").unwrap().since, at(0, 30));
    }

    #[test]
    fn london_solstice() {
        let (rise, set) = sun_times(NaiveDate::from_ymd_opt(2026, 6, 21).unwrap(), LONDON.0, LONDON.1).unwrap();
        let rise = rise.with_timezone(&bst());
        let set = set.with_timezone(&bst());
        // Published (Greenwich): about 04:43 and 21:21 BST.
        let rise_min = rise.hour() * 60 + rise.minute();
        let set_min = set.hour() * 60 + set.minute();
        assert!((rise_min as i64 - (4 * 60 + 43)).abs() <= 4, "sunrise {rise}");
        assert!((set_min as i64 - (21 * 60 + 21)).abs() <= 4, "sunset {set}");
    }

    #[test]
    fn polar_night() {
        assert!(sun_times(NaiveDate::from_ymd_opt(2026, 12, 21).unwrap(), 80.0, 0.0).is_none());
    }

    #[test]
    fn picks_latest_past_entry_including_yesterday() {
        let s = sched(&[("08:00", 40), ("21:00", 10)]);
        assert_eq!(s.plan(&at(12, 0), None, "x").unwrap().value, 40);
        assert_eq!(s.plan(&at(22, 0), None, "x").unwrap().value, 10);
        // Before 08:00 yesterday's 21:00 entry is still in force.
        let p = s.plan(&at(3, 0), None, "x").unwrap();
        assert_eq!(p.value, 10);
        assert_eq!(p.next.unwrap(), at(8, 0));
    }

    #[test]
    fn sun_entries_need_location() {
        let s = sched(&[("sunset", 10)]);
        assert!(s.needs_location());
        assert!(s.plan(&at(23, 0), None, "x").is_none());
        assert_eq!(s.plan(&at(23, 0), Some(LONDON), "x").unwrap().value, 10);
    }

    #[test]
    fn per_monitor_entries() {
        let mut s = sched(&[("08:00", 40)]);
        s.entries.push(Entry { at: "08:00".into(), backlight: 20, monitors: vec!["Right".into()] });
        assert_eq!(s.plan(&at(9, 0), None, "left").unwrap().value, 40);
        // Same time: the later entry in the list wins for the monitors it names.
        assert_eq!(s.plan(&at(9, 0), None, "right").unwrap().value, 20);
    }

    #[test]
    fn fade_interpolates() {
        let mut s = sched(&[("08:00", 40), ("20:00", 10)]);
        s.fade_minutes = 30;
        let p = s.plan(&at(20, 15), None, "x").unwrap();
        assert_eq!(p.value, 25);
        assert_eq!(p.target, 10);
        assert!(p.fading);
        // Just after an entry starts its fade, the value is still the old one.
        assert_eq!(s.plan(&at(20, 0), None, "x").unwrap().value, 40);
        assert_eq!(s.plan(&at(20, 0), None, "x").unwrap().target, 10);
        assert_eq!(s.plan(&at(20, 45), None, "x").unwrap().value, 10);
    }

    #[test]
    fn fade_starts_from_previous_period_not_overridden_entry() {
        let mut s = sched(&[("21:00", 10), ("08:00", 40)]);
        s.entries.push(Entry { at: "08:00".into(), backlight: 20, monitors: vec!["Right".into()] });
        s.fade_minutes = 30;
        // Right glides 10 -> 20, never touching the general entry's 40.
        assert_eq!(s.plan(&at(8, 0), None, "right").unwrap().value, 10);
        assert_eq!(s.plan(&at(8, 15), None, "right").unwrap().value, 15);
        assert_eq!(s.plan(&at(8, 30), None, "right").unwrap().value, 20);
        // Left still glides 10 -> 40.
        assert_eq!(s.plan(&at(8, 15), None, "left").unwrap().value, 25);
    }

    #[test]
    fn runner_applies_once_and_respects_manual() {
        let s = sched(&[("08:00", 40), ("20:00", 10)]);
        let mons = vec!["L".to_string(), "R".to_string()];
        let mut r = Runner::default();
        assert_eq!(r.due(&s, &at(12, 0), None, &mons), vec![("L".into(), 40), ("R".into(), 40)]);
        assert!(r.due(&s, &at(12, 1), None, &mons).is_empty());
        r.manual_change(&s, &at(13, 0), None, "L");
        assert_eq!(r.due(&s, &at(20, 0), None, &mons), vec![("L".into(), 10), ("R".into(), 10)]);
        r.manual_change(&s, &at(20, 30), None, "R");
        assert!(r.due(&s, &at(23, 0), None, &mons).is_empty());
        r.forget("L");
        assert_eq!(r.due(&s, &at(23, 0), None, &mons), vec![("L".into(), 10)]);
    }

    #[test]
    fn disabled_does_nothing() {
        let mut s = sched(&[("08:00", 40)]);
        s.enabled = false;
        assert!(Runner::default().due(&s, &at(12, 0), None, &["L".into()]).is_empty());
    }

    #[test]
    fn validation() {
        assert!(sched(&[("08:00", 51)]).validate().is_err());
        assert!(sched(&[("8am", 10)]).validate().is_err());
        assert!(sched(&[("08:00", 0)]).validate().is_ok());
    }
}
