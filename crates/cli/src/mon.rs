//! A monitor the CLI acts on: a Samsung one over IP Control, any other over DDC/CI,
//! or a laptop's own screen. They answer the same questions, each on its own scale.

use tizen_core::config::{Config, Monitor};
use tizen_core::ddc::{self, Display, Link, Vcp};
use tizen_core::device::Device;
use tizen_core::mccs::{self, Caps};
use tizen_core::settings::{scale_step, Range};
use tizen_core::{probe, Choice, Error, Setting, Target};

type R<T> = Result<T, Error>;

pub enum Mon<'a> {
    Tizen(&'a Monitor, Device),
    Ddc(Display),
    /// A laptop's own screen, which only has brightness.
    Panel(Display),
}

/// The monitors `-m` names (all of them when it names none, or `all`), in order:
/// Samsung ones as configured, then DDC/CI ones and a laptop's own screen. A Samsung
/// monitor whose config entry is broken comes with its error. The others are only
/// looked for when they could be meant, and one that doesn't answer is only picked by
/// its name: the command then tries it properly and says what is wrong.
pub fn select<'a>(cfg: &'a Config, names: &[String]) -> R<Vec<(String, R<Mon<'a>>)>> {
    let all = all_meant(names);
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
                    .chain(displays.iter().filter(|d| d.answered()).map(|d| d.info.name.as_str()))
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
    let picked = displays.into_iter().filter(|d| if all { d.answered() } else { want(&d.info.name) });
    out.extend(picked.map(|d| (d.info.name.clone(), Ok(Mon::from(d)))));
    if out.is_empty() {
        return Err(Error::Config(
            "no monitors: none are configured (run `tizenctl setup` for Samsung monitors) and none answer DDC/CI"
                .into(),
        ));
    }
    Ok(out)
}

/// Whether `-m` picks every monitor: it names none, or `all`.
pub fn all_meant(names: &[String]) -> bool {
    names.is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case("all"))
}

/// `brightness 31` on a Samsung monitor; `brightness 62 of 100` on any other, whose
/// scale is its own.
pub fn level_text(s: Setting, v: i64, range: Range, own_scale: bool) -> String {
    let name = s.label().to_lowercase();
    if own_scale {
        format!("{name} {v} of {}", range.1)
    } else {
        format!("{name} {v}")
    }
}

impl From<Display> for Mon<'_> {
    fn from(d: Display) -> Self {
        match d.info.link {
            Link::Ddc => Mon::Ddc(d),
            Link::Panel => Mon::Panel(d),
        }
    }
}

/// What a laptop screen answers to anything but brightness.
pub fn only_brightness() -> Error {
    Error::Unsupported("a laptop screen only has brightness".into())
}

impl Mon<'_> {
    /// Its values are on its own scale, not Samsung's.
    pub fn own_scale(&self) -> bool {
        !matches!(self, Mon::Tizen(..))
    }

    pub fn is_panel(&self) -> bool {
        matches!(self, Mon::Panel(_))
    }

    /// A setting's value and range.
    pub fn get(&self, s: Setting) -> R<(i64, Range)> {
        match self {
            Mon::Tizen(_, d) => Ok((d.get(s)?, s.range())),
            Mon::Ddc(d) | Mon::Panel(d) => ddc::get_level(d, s),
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
            Mon::Ddc(d) | Mon::Panel(d) => {
                let (cur, range) = ddc::get_level(d, s)?;
                let t = Target::parse(value, range).map_err(Error::Other)?;
                let v = t.resolve(range, Some(cur)).expect("the current value is known");
                if v == cur {
                    return Ok((v, range));
                }
                Ok((ddc::set_level(d, s, t, v, range)?, range))
            }
        }
    }

    /// Brightness up or down by `delta` on the 0-50 scale: the same fraction of a
    /// monitor's own scale if it has one.
    pub fn step(&self, delta: i64) -> R<(i64, Range)> {
        let s = Setting::Backlight;
        match self {
            Mon::Tizen(_, d) => Ok((d.apply(s, Target::Rel(delta))?, s.range())),
            Mon::Ddc(d) | Mon::Panel(d) => {
                let (cur, range) = ddc::get_level(d, s)?;
                let t = Target::Rel(scale_step(delta, s.range(), range));
                let v = t.resolve(range, Some(cur)).unwrap_or(cur);
                if v == cur {
                    return Ok((v, range));
                }
                Ok((ddc::set_level(d, s, t, v, range)?, range))
            }
        }
    }

    /// Every setting the monitor has, with its value and range.
    pub fn read_all(&self) -> R<Vec<(Setting, i64, Range)>> {
        match self {
            Mon::Tizen(_, d) => Ok(d.read_all()?.into_iter().map(|(s, v)| (s, v, s.range())).collect()),
            Mon::Ddc(d) | Mon::Panel(d) => read_levels(d, &self.caps().unwrap_or_default()),
        }
    }

    /// What it says it has. Some monitors never manage to, though their brightness
    /// works: commands that can do without carry on.
    pub fn caps(&self) -> R<Caps> {
        match self {
            Mon::Ddc(d) | Mon::Panel(d) => Ok(Caps::parse(&d.capabilities()?)),
            Mon::Tizen(..) => Err(Error::Unsupported("capabilities are a DDC/CI thing".into())),
        }
    }

    pub fn get_choice(&self, c: Choice) -> R<String> {
        match self {
            Mon::Tizen(_, d) => d.get_choice(c),
            Mon::Ddc(d) => ddc::get_choice(d, c),
            Mon::Panel(_) => Err(only_brightness()),
        }
    }

    pub fn set_choice(&self, c: Choice, v: &str) -> R<String> {
        match self {
            Mon::Tizen(_, d) => d.set_choice(c, v),
            Mon::Ddc(d) => ddc::set_choice(d, c, v),
            Mon::Panel(_) => Err(only_brightness()),
        }
    }

    /// How a value reads in a sentence: `Warm 1`, `DisplayPort 1`.
    pub fn choice_label(&self, c: Choice, v: &str) -> String {
        match (self, mccs::choice_code(c)) {
            (Mon::Ddc(d), Some(code)) => {
                let value = mccs::value_for(d.maker(), code, v);
                value.map(|x| mccs::value_label(d.maker(), code, x)).unwrap_or_else(|| v.to_string())
            }
            _ => probe::display_choice(c, v),
        }
    }

    pub fn muted(&self) -> R<bool> {
        match self {
            Mon::Tizen(_, d) => d.muted(),
            Mon::Ddc(d) => ddc::muted(d),
            Mon::Panel(_) => Err(only_brightness()),
        }
    }

    pub fn set_mute(&self, on: bool) -> R<bool> {
        match self {
            Mon::Tizen(_, d) => d.set_mute(on),
            Mon::Ddc(d) => ddc::set_mute(d, on),
            Mon::Panel(_) => Err(only_brightness()),
        }
    }
}

/// Every setting `caps` lists, with its value and range. Brightness must answer;
/// another one that doesn't is left out, so that it doesn't hide the others.
pub fn read_levels(d: &dyn Vcp, caps: &Caps) -> R<Vec<(Setting, i64, Range)>> {
    let mut out = Vec::new();
    for s in ddc::settings_of(caps) {
        match ddc::get_level(d, s) {
            Ok((v, range)) => out.push((s, v, range)),
            Err(e) if s == Setting::Backlight => return Err(e),
            Err(_) => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tizen_core::ddc::FakeDisplay;

    #[test]
    fn brightness_is_read_without_capabilities() {
        let d = FakeDisplay::new();
        assert_eq!(read_levels(&d, &Caps::default()).unwrap(), [(Setting::Backlight, 70, (0, 100))]);
        // It lists sharpness here but has no saturation to read.
        let caps = Caps::parse("(vcp(10 87 8A))");
        let names: Vec<Setting> = read_levels(&d, &caps).unwrap().into_iter().map(|(s, ..)| s).collect();
        assert_eq!(names, [Setting::Backlight, Setting::Sharpness]);
        d.offline.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(read_levels(&d, &caps).unwrap_err().is_offline());
    }

    #[test]
    fn levels_on_their_own_scale_say_it() {
        assert_eq!(level_text(Setting::Backlight, 31, (0, 50), false), "brightness 31");
        assert_eq!(level_text(Setting::Backlight, 62, (0, 100), true), "brightness 62 of 100");
    }
}
