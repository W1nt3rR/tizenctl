//! A monitor the CLI acts on: a Samsung one over IP Control, or any other over
//! DDC/CI. Both answer the same questions, each on its own scale.

use tizen_core::config::{Config, Monitor};
use tizen_core::ddc::{self, Display};
use tizen_core::device::Device;
use tizen_core::mccs::{self, Caps};
use tizen_core::settings::{scale_step, Range};
use tizen_core::{probe, Choice, Error, Setting, Target};

type R<T> = Result<T, Error>;

pub enum Mon<'a> {
    Tizen(&'a Monitor, Device),
    Ddc(Display),
}

/// The monitors `-m` names (all of them when it names none, or `all`), in order:
/// Samsung ones as configured, then DDC/CI ones. A Samsung monitor whose config
/// entry is broken comes with its error. DDC/CI displays are only looked for
/// when they could be meant.
pub fn select<'a>(cfg: &'a Config, names: &[String]) -> R<Vec<(String, R<Mon<'a>>)>> {
    let all = names.is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case("all"));
    let want = |n: &str| all || names.iter().any(|x| x.eq_ignore_ascii_case(n));
    let need_ddc = all || names.iter().any(|n| cfg.monitor(n).is_none());
    let displays = if need_ddc { ddc::displays(cfg, true) } else { Vec::new() };
    if !all {
        for n in names {
            if cfg.monitor(n).is_none() && !displays.iter().any(|d| d.info.name.eq_ignore_ascii_case(n)) {
                let known: Vec<&str> = cfg
                    .monitors
                    .iter()
                    .map(|m| m.name.as_str())
                    .chain(displays.iter().map(|d| d.info.name.as_str()))
                    .collect();
                return Err(Error::Config(format!("no monitor named {n:?} (there are: {})", known.join(", "))));
            }
        }
    }
    let mut out: Vec<(String, R<Mon>)> = cfg
        .monitors
        .iter()
        .filter(|m| want(&m.name))
        .map(|m| (m.name.clone(), m.device().map(|d| Mon::Tizen(m, d))))
        .collect();
    out.extend(displays.into_iter().filter(|d| want(&d.info.name)).map(|d| (d.info.name.clone(), Ok(Mon::Ddc(d)))));
    if out.is_empty() {
        return Err(Error::Config(
            "no monitors: none are configured (run `tizenctl setup` for Samsung monitors) and none answer DDC/CI"
                .into(),
        ));
    }
    Ok(out)
}

/// `brightness 31` on a Samsung monitor; `brightness 62 of 100` on a DDC/CI one,
/// whose scale is its own.
pub fn level_text(s: Setting, v: i64, range: Range, ddc: bool) -> String {
    let name = s.label().to_lowercase();
    if ddc {
        format!("{name} {v} of {}", range.1)
    } else {
        format!("{name} {v}")
    }
}

impl Mon<'_> {
    pub fn is_ddc(&self) -> bool {
        matches!(self, Mon::Ddc(_))
    }

    /// A setting's value and range.
    pub fn get(&self, s: Setting) -> R<(i64, Range)> {
        match self {
            Mon::Tizen(_, d) => Ok((d.get(s)?, s.range())),
            Mon::Ddc(d) => ddc::get_level(d, s),
        }
    }

    /// Sets a setting from `30`, `60%`, `+3` or `-3`, on this monitor's scale.
    /// Returns the new value and the range.
    pub fn apply(&self, s: Setting, value: &str) -> R<(i64, Range)> {
        match self {
            Mon::Tizen(_, d) => {
                let t = Target::parse(value, s.range()).map_err(Error::Other)?;
                Ok((d.apply(s, t)?, s.range()))
            }
            Mon::Ddc(d) => {
                let (cur, range) = ddc::get_level(d, s)?;
                let t = Target::parse(value, range).map_err(Error::Other)?;
                let v = t.resolve(range, Some(cur)).expect("the current value is known");
                if v == cur {
                    return Ok((v, range));
                }
                Ok((ddc::set_level(d, s, v, range)?, range))
            }
        }
    }

    /// Brightness up or down by `delta` on the 0-50 scale: the same fraction of a
    /// DDC/CI monitor's own scale.
    pub fn step(&self, delta: i64) -> R<(i64, Range)> {
        let s = Setting::Backlight;
        match self {
            Mon::Tizen(_, d) => Ok((d.apply(s, Target::Rel(delta))?, s.range())),
            Mon::Ddc(d) => {
                let (cur, range) = ddc::get_level(d, s)?;
                let v = Target::Rel(scale_step(delta, s.range(), range)).resolve(range, Some(cur)).unwrap_or(cur);
                if v == cur {
                    return Ok((v, range));
                }
                Ok((ddc::set_level(d, s, v, range)?, range))
            }
        }
    }

    /// Every setting the monitor has, with its value and range.
    pub fn read_all(&self) -> R<Vec<(Setting, i64, Range)>> {
        match self {
            Mon::Tizen(_, d) => Ok(d.read_all()?.into_iter().map(|(s, v)| (s, v, s.range())).collect()),
            Mon::Ddc(d) => {
                let caps = self.caps()?;
                let mut out = Vec::new();
                for s in caps.settings() {
                    // One unreadable setting shouldn't hide the others.
                    if let Ok((v, range)) = ddc::get_level(d, s) {
                        out.push((s, v, range));
                    }
                }
                Ok(out)
            }
        }
    }

    pub fn caps(&self) -> R<Caps> {
        match self {
            Mon::Ddc(d) => Ok(Caps::parse(&tizen_core::ddc::Vcp::capabilities(d)?)),
            Mon::Tizen(..) => Err(Error::Unsupported("capabilities are a DDC/CI thing".into())),
        }
    }

    pub fn get_choice(&self, c: Choice) -> R<String> {
        match self {
            Mon::Tizen(_, d) => d.get_choice(c),
            Mon::Ddc(d) => ddc::get_choice(d, c),
        }
    }

    pub fn set_choice(&self, c: Choice, v: &str) -> R<String> {
        match self {
            Mon::Tizen(_, d) => d.set_choice(c, v),
            Mon::Ddc(d) => ddc::set_choice(d, c, v),
        }
    }

    /// How a value reads in a sentence: `Warm 1`, `DisplayPort 1`.
    pub fn choice_label(&self, c: Choice, v: &str) -> String {
        match (self, mccs::choice_code(c)) {
            (Mon::Ddc(_), Some(code)) => {
                mccs::value_for(code, v).map(|x| mccs::value_label(code, x)).unwrap_or_else(|| v.to_string())
            }
            _ => probe::display_choice(c, v),
        }
    }

    pub fn muted(&self) -> R<bool> {
        match self {
            Mon::Tizen(_, d) => d.muted(),
            Mon::Ddc(d) => ddc::muted(d),
        }
    }

    pub fn set_mute(&self, on: bool) -> R<bool> {
        match self {
            Mon::Tizen(_, d) => d.set_mute(on),
            Mon::Ddc(d) => ddc::set_mute(d, on),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ddc_levels_say_their_scale() {
        assert_eq!(level_text(Setting::Backlight, 31, (0, 50), false), "brightness 31");
        assert_eq!(level_text(Setting::Backlight, 62, (0, 100), true), "brightness 62 of 100");
    }
}
