//! tizenctl: command-line control of monitors' real backlight and settings: Samsung
//! Tizen monitors over IP Control, others over DDC/CI, and a laptop's own screen.

mod mon;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Map, Value};
use tizen_core::config::{self, Config, Monitor};
use tizen_core::ddc::{self, Link, Vcp};
use tizen_core::device::{Device, DEFAULT_PORT};
use tizen_core::discovery::{self, Sweep};
use tizen_core::mccs::{self, Caps};
use tizen_core::power::{self, WakeOutcome};
use tizen_core::update::{self, Prepared, Version};
use tizen_core::{autostart, probe, Channel, Choice, Error, Setting};

use mon::{level_text, only_brightness, read_levels, Mon};

#[derive(Parser)]
#[command(
    name = "tizenctl",
    version,
    about = "Real backlight control for Samsung Tizen smart monitors (Odyssey G70D and relatives), DDC/CI monitors and laptop screens",
    after_help = "Examples:\n  tizenctl setup                 find, name and pair your Samsung monitors\n  tizenctl list                  every monitor, DDC/CI ones and laptop screens too\n  tizenctl b 60%                 brightness to 60% on all monitors\n  tizenctl b 30                  brightness 30 on each monitor's own scale (Samsung 0-50)\n  tizenctl -m Left b +5          brighter on one monitor\n  tizenctl status                everything at a glance\n  tizenctl set contrast 40\n  tizenctl power off"
)]
struct Cli {
    /// Monitor name(s) to act on (repeat or comma-separate). Default: all.
    #[arg(short = 'm', long = "monitor", global = true, value_delimiter = ',')]
    monitors: Vec<String>,
    /// Machine-readable output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Get or set brightness: the real backlight, 0-50 on Samsung monitors and the
    /// monitor's own scale (usually 0-100) on others. Value: 30, 60%, +3 or -3.
    #[command(visible_alias = "b")]
    Brightness {
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
    },
    /// Brightness up by STEP on the 0-50 scale (default from config, 5); DDC/CI
    /// monitors and laptop screens move by the same fraction of theirs.
    Up { step: Option<i64> },
    /// Brightness down by STEP (see `up`).
    Down { step: Option<i64> },
    /// Read a setting, or all of them.
    Get {
        #[arg(value_parser = parse_setting)]
        setting: Option<Setting>,
    },
    /// Set a setting: backlight, contrast, sharpness, shadow, color, tint, volume;
    /// over DDC/CI also red, green, blue (gains) and red-black, green-black, blue-black.
    Set {
        #[arg(value_parser = parse_setting)]
        setting: Setting,
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Power, input, picture mode, volume and everything else at a glance.
    Status,
    /// Turn monitors on/off, reboot, or show power state.
    Power { action: Option<PowerAction> },
    /// Show or switch the input source (e.g. HDMI1, HDMI2, "DISPLAY PORT"; DP1, USB-C over DDC/CI).
    Input { name: Option<String> },
    /// Show or set speaker volume (0-100, +5, -5).
    Volume {
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
    },
    /// Show or set mute.
    Mute { state: Option<MuteArg> },
    /// Show or set the picture mode (see `probe --modes` for the accepted names); over
    /// DDC/CI, the display mode (Standard, Movie, Games...).
    PictureMode { name: Option<String> },
    /// Show or set the colour tone; over DDC/CI, the colour preset (sRGB, 6500K, User1...).
    ColorTone { name: Option<String> },
    /// Find Samsung Tizen devices on the network (updates the IP of configured monitors that moved).
    Discover {
        /// Also sweep the local /24 subnet.
        #[arg(long)]
        scan: bool,
    },
    /// Interactive: find, name and pair monitors.
    Setup {
        #[arg(long)]
        scan: bool,
    },
    /// Add a monitor by address and pair it.
    Add {
        name: String,
        host: String,
        #[arg(long)]
        port: Option<u16>,
        /// Use an existing token from this file instead of pairing (keeps other pairings intact).
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    /// Remove a monitor from the config.
    Remove { name: String },
    /// Pair (or re-pair) monitors. Press Allow on the monitor when asked.
    Pair,
    /// List monitors: configured Samsung ones, and the DDC/CI ones and laptop screen
    /// found on this PC.
    List,
    /// Show which controls each monitor answers. --modes also finds the accepted
    /// picture modes and colour tones (the picture changes briefly) and saves them.
    Probe {
        #[arg(long)]
        modes: bool,
    },
    /// Send any IP Control method. PARAMS is a JSON object; the token is added for you.
    Raw { method: String, params: Option<String> },
    /// Read a DDC/CI VCP code (hex, e.g. 10 for brightness), or write one of the
    /// codes tizenctl knows.
    Vcp { code: String, value: Option<u32> },
    /// Start the tray app with Windows: on, off, or show.
    Autostart { state: Option<OnOff> },
    /// Install the newest release from GitHub, like the tray app's "Update and
    /// restart". Every file is checked against the release's SHA256SUMS.txt.
    Update {
        /// Only check for a newer release; download nothing.
        #[arg(long)]
        check: bool,
        /// Install the latest release even if this copy is the same version or newer.
        #[arg(long)]
        force: bool,
        /// `stable` or `beta` for this run. Default: `update_channel` in the config.
        #[arg(long)]
        channel: Option<Channel>,
    },
    /// Print the config file path.
    ConfigPath,
}

#[derive(Clone, Copy, ValueEnum)]
enum PowerAction {
    On,
    Off,
    Reboot,
    Status,
}

#[derive(Clone, Copy, ValueEnum)]
enum MuteArg {
    On,
    Off,
    Toggle,
}

#[derive(Clone, Copy, ValueEnum)]
enum OnOff {
    On,
    Off,
}

fn parse_setting(s: &str) -> Result<Setting, String> {
    s.parse()
}

/// One monitor's result: text for humans, a JSON value for scripts.
struct Out {
    text: String,
    json: Value,
}

impl Out {
    fn new(text: impl Into<String>, json: Value) -> Self {
        Out { text: text.into(), json }
    }
}

type R<T> = Result<T, Error>;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            if cli.json {
                println!("{}", json!({"ok": false, "error": e.to_string()}));
            } else {
                eprintln!("error: {e}");
            }
            ExitCode::from(2)
        }
    }
}

fn run(cli: &Cli) -> R<bool> {
    // Needs no config, so a broken config file can't block an update.
    if let Cmd::Update { check, force, channel } = cli.cmd {
        return update_cmd(cli, check, force, channel);
    }
    let mut cfg = Config::load()?;
    match &cli.cmd {
        Cmd::Brightness { value: None } => get_setting(cli, &cfg, Setting::Backlight),
        Cmd::Brightness { value: Some(v) } => set_setting(cli, &cfg, Setting::Backlight, v),
        Cmd::Up { step } => step_backlight(cli, &cfg, step.unwrap_or(cfg.general.step).saturating_abs()),
        Cmd::Down { step } => step_backlight(cli, &cfg, -step.unwrap_or(cfg.general.step).saturating_abs()),
        Cmd::Get { setting: Some(s) } => get_setting(cli, &cfg, *s),
        Cmd::Get { setting: None } => each(cli, &cfg, |m| {
            let all = m.read_all()?;
            let text = all
                .iter()
                .map(|(s, v, r)| if m.own_scale() { format!("{s} {v}/{}", r.1) } else { format!("{s} {v}") })
                .collect::<Vec<_>>()
                .join(", ");
            let obj: Map<String, Value> = all.iter().map(|(s, v, _)| (s.name().to_string(), json!(v))).collect();
            Ok(Out::new(text, Value::Object(obj)))
        }),
        Cmd::Set { setting, value } => set_setting(cli, &cfg, *setting, value),
        Cmd::Volume { value: None } => get_setting(cli, &cfg, Setting::Volume),
        Cmd::Volume { value: Some(v) } => set_setting(cli, &cfg, Setting::Volume, v),
        Cmd::Status => each(cli, &cfg, status),
        Cmd::Power { action } => power_cmd(cli, &cfg, action.unwrap_or(PowerAction::Status)),
        Cmd::Input { name } => choice_cmd(cli, &cfg, Choice::Input, name.as_deref(), "input"),
        Cmd::PictureMode { name } => choice_cmd(cli, &cfg, Choice::PictureMode, name.as_deref(), "picture mode"),
        Cmd::ColorTone { name } => choice_cmd(cli, &cfg, Choice::ColorTone, name.as_deref(), "colour tone"),
        Cmd::Mute { state } => {
            let state = *state;
            each(cli, &cfg, move |m| {
                let now = match state {
                    None => m.muted()?,
                    Some(MuteArg::On) => m.set_mute(true)?,
                    Some(MuteArg::Off) => m.set_mute(false)?,
                    Some(MuteArg::Toggle) => {
                        let was = m.muted()?;
                        m.set_mute(!was)?
                    }
                };
                Ok(Out::new(if now { "muted" } else { "not muted" }, json!(now)))
            })
        }
        Cmd::Raw { method, params } => {
            let params: Map<String, Value> = match params {
                None => Map::new(),
                Some(p) => match serde_json::from_str::<Value>(p) {
                    Ok(Value::Object(m)) => m,
                    _ => return Err(Error::Other("PARAMS must be a JSON object, e.g. '{\"backlight\":30}'".into())),
                },
            };
            let method = method.clone();
            each(cli, &cfg, move |m| match m {
                Mon::Tizen(_, d) => d.call(&method, params.clone()).map(|v| Out::new(v.to_string(), v)),
                Mon::Ddc(_) => Err(Error::Unsupported("`raw` is for Samsung monitors; use `tizenctl vcp`".into())),
                Mon::Panel(_) => Err(only_brightness()),
            })
        }
        Cmd::Vcp { code, value } => vcp_cmd(cli, &cfg, code, *value),
        Cmd::Discover { scan } => discover_cmd(cli, &mut cfg, *scan),
        Cmd::Setup { scan } => setup(&mut cfg, *scan),
        Cmd::Add { name, host, port, token_file } => add(&mut cfg, name, host, *port, token_file.as_ref()),
        Cmd::Remove { name } => {
            Config::update(|c| {
                let before = c.monitors.len();
                c.monitors.retain(|m| !m.name.eq_ignore_ascii_case(name));
                if c.monitors.len() == before {
                    return Err(Error::Config(format!("no monitor named {name:?}")));
                }
                Ok(())
            })?;
            println!("Removed {name}.");
            Ok(true)
        }
        Cmd::Pair => {
            let names: Vec<String> = cfg.select(&cli.monitors)?.iter().map(|m| m.name.clone()).collect();
            let mut ok = true;
            for n in names {
                ok &= pair_one(&mut cfg, &n)?;
            }
            Ok(ok)
        }
        Cmd::List => {
            let mut displays = ddc::displays(&cfg, false);
            displays.retain(|d| d.answered());
            if cli.json {
                let v: Vec<Value> = cfg
                    .monitors
                    .iter()
                    .map(|m| json!({"name": m.name, "kind": "tizen", "host": m.host, "paired": m.is_paired(), "model": m.model, "mac": m.mac}))
                    .chain(displays.iter().map(|d| json!({"name": d.info.name, "kind": link_name(d).1, "id": d.info.id, "model": d.info.model})))
                    .collect();
                println!("{}", Value::Array(v));
            } else if cfg.monitors.is_empty() && displays.is_empty() {
                println!("No monitors. Run `tizenctl setup` for Samsung monitors; no monitor answers DDC/CI.");
            } else {
                let width = cfg
                    .monitors
                    .iter()
                    .map(|m| m.name.chars().count())
                    .chain(displays.iter().map(|d| d.info.name.chars().count()))
                    .max()
                    .unwrap_or(0)
                    .max(10);
                for m in &cfg.monitors {
                    println!(
                        "{:<width$} {:<16} {:<16} {}",
                        m.name,
                        m.host,
                        m.model,
                        if m.is_paired() { "paired" } else { "NOT PAIRED" }
                    );
                }
                for d in &displays {
                    println!("{:<width$} {:<16} {:<16} id {}", d.info.name, link_name(d).0, d.info.model, d.info.id);
                }
            }
            Ok(true)
        }
        Cmd::Probe { modes } => probe_cmd(cli, &mut cfg, *modes),
        Cmd::Autostart { state } => autostart_cmd(*state),
        Cmd::Update { .. } => unreachable!("handled before loading the config"),
        Cmd::ConfigPath => {
            println!("{}", config::path().display());
            Ok(true)
        }
    }
}

/// How a display is reached, for people and for JSON.
fn link_name(d: &ddc::Display) -> (&'static str, &'static str) {
    match d.info.link {
        Link::Ddc => ("DDC/CI", "ddc"),
        Link::Panel => ("built in", "laptop"),
    }
}

/// Runs `f` on every selected monitor in parallel, prints results in order:
/// Samsung monitors as configured, then DDC/CI ones and a laptop's own screen.
///
/// A laptop screen only has brightness. A command for all monitors skips it when it
/// can't do it, so that `tizenctl set contrast 40` doesn't fail on every laptop.
fn each<F>(cli: &Cli, cfg: &Config, f: F) -> R<bool>
where
    F: Fn(&Mon) -> R<Out> + Sync,
{
    let mons = mon::select(cfg, &cli.monitors)?;
    let others = mons.iter().any(|(_, m)| !m.as_ref().is_ok_and(Mon::is_panel));
    let skippable = others && mon::all_meant(&cli.monitors);
    let results: Vec<(String, R<Out>)> = std::thread::scope(|s| {
        let handles: Vec<_> = mons
            .into_iter()
            .map(|(name, m)| {
                let f = &f;
                s.spawn(move || {
                    let panel = m.as_ref().is_ok_and(Mon::is_panel);
                    let r = m.and_then(|m| f(&m));
                    let skip = skippable && panel && matches!(r, Err(Error::Unsupported(_)));
                    (!skip).then_some((name, r))
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().expect("worker panicked")).collect()
    });
    let ok = results.iter().all(|(_, r)| r.is_ok());
    if cli.json {
        let arr: Vec<Value> = results
            .iter()
            .map(|(n, r)| match r {
                Ok(o) => json!({"monitor": n, "ok": true, "value": o.json}),
                Err(e) => json!({"monitor": n, "ok": false, "error": e.to_string()}),
            })
            .collect();
        println!("{}", Value::Array(arr));
    } else {
        // In characters, as `{:<width$}` pads: names may have non-ASCII letters.
        let width = results.iter().map(|(n, _)| n.chars().count()).max().unwrap_or(0);
        for (n, r) in &results {
            match r {
                Ok(o) => println!("{n:<width$}  {}", o.text),
                Err(e) => println!("{n:<width$}  error: {}", explain(e)),
            }
        }
    }
    Ok(ok)
}

fn explain(e: &Error) -> String {
    match e {
        Error::Unreachable { .. } | Error::Timeout { .. } => {
            format!("{e} (is the monitor on, on the network, with IP Remote enabled?)")
        }
        Error::Ddc { .. } => format!("{e} (is it on, with DDC/CI turned on in its menu?)"),
        _ => e.to_string(),
    }
}

fn get_setting(cli: &Cli, cfg: &Config, s: Setting) -> R<bool> {
    each(cli, cfg, move |m| m.get(s).map(|(v, r)| Out::new(level_text(s, v, r, m.own_scale()), json!(v))))
}

fn set_setting(cli: &Cli, cfg: &Config, s: Setting, value: &str) -> R<bool> {
    // Checked once up front, so a typo isn't reported once per monitor.
    tizen_core::Target::parse(value, s.range()).map_err(Error::Other)?;
    each(cli, cfg, move |m| m.apply(s, value).map(|(v, r)| Out::new(level_text(s, v, r, m.own_scale()), json!(v))))
}

fn step_backlight(cli: &Cli, cfg: &Config, delta: i64) -> R<bool> {
    each(cli, cfg, move |m| {
        m.step(delta).map(|(v, r)| Out::new(level_text(Setting::Backlight, v, r, m.own_scale()), json!(v)))
    })
}

fn status(m: &Mon) -> R<Out> {
    match m {
        Mon::Tizen(m, d) => tizen_status(m, d),
        Mon::Ddc(_) => ddc_status(m),
        Mon::Panel(d) => {
            let (v, r) = m.get(Setting::Backlight)?;
            let text = format!("built in {}  {}", d.info.model, level_text(Setting::Backlight, v, r, true));
            Ok(Out::new(text, json!({ Setting::Backlight.name(): {"value": v, "max": r.1} })))
        }
    }
}

/// A DDC/CI monitor: model, power, input, preset and mode, then every level.
fn ddc_status(m: &Mon) -> R<Out> {
    let Mon::Ddc(d) = m else { unreachable!("only for DDC/CI monitors") };
    let caps = m.caps();
    let listed = caps.is_ok();
    let caps = caps.unwrap_or_default();
    let levels = read_levels(d, &caps)?;
    let mut obj = Map::new();
    let mut head = vec![format!("DDC/CI {}", d.info.model)];
    for (c, label, key) in [
        (Choice::Power, "power", "power"),
        (Choice::Input, "input", "input"),
        (Choice::ColorTone, "preset", "colorPreset"),
        (Choice::PictureMode, "mode", "displayMode"),
    ] {
        if caps.supports(mccs::choice_code(c).expect("listed")) {
            if let Ok(v) = m.get_choice(c) {
                head.push(format!("{label} {}", m.choice_label(c, &v)));
                obj.insert(key.into(), json!(v));
            }
        }
    }
    let mut lines = vec![head.join("  ")];
    lines.push(format!(
        "    {}",
        levels.iter().map(|(s, v, r)| level_text(*s, *v, *r, true)).collect::<Vec<_>>().join(", ")
    ));
    for (s, v, r) in &levels {
        obj.insert(s.name().into(), json!({"value": v, "max": r.1}));
    }
    if caps.supports(mccs::MUTE) {
        if let Ok(muted) = m.muted() {
            lines.push(format!("    mute {}", if muted { "on" } else { "off" }));
            obj.insert("mute".into(), json!(muted));
        }
    }
    if !listed {
        lines.push("    note: it didn't say what else it has, so only brightness is shown".into());
    }
    Ok(Out::new(lines.join("\n"), Value::Object(obj)))
}

fn tizen_status(m: &Monitor, d: &Device) -> R<Out> {
    let power = d.get_choice(Choice::Power)?;
    let (all, tv) = d.read_all_with_tv(&|| false).ok().flatten().unwrap_or_default();
    let ess = d.get_choice(Choice::EnergySaving).ok();
    let tone = d.get_choice(Choice::ColorTone).ok();
    let s = |k: &str| {
        tv.get(k).map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())).unwrap_or_default()
    };
    let mut lines = vec![format!(
        "{} @ {}  power {}  input {}  picture {}",
        if m.model.is_empty() { "monitor" } else { &m.model },
        m.host,
        power,
        s("inputSource"),
        s("pictureMode")
    )];
    let settings = all.iter().map(|(s, v)| format!("{} {v}", s.label().to_lowercase())).collect::<Vec<_>>().join(", ");
    lines.push(format!("    {settings}"));
    lines.push(format!(
        "    mute {}, sound {}, colour tone {}, energy saving {}",
        s("mute").trim_start_matches("mute").to_lowercase(),
        s("soundMode"),
        tone.as_deref().map(|t| probe::display_choice(Choice::ColorTone, t)).unwrap_or_default(),
        ess.clone().unwrap_or_default()
    ));
    if ess.as_deref() == Some("On") {
        lines.push("    note: Energy Saving Solution is on, so brightness changes will be refused".into());
    }
    let mut obj: Map<String, Value> = all.iter().map(|(s, v)| (s.name().to_string(), json!(v))).collect();
    obj.insert("power".into(), json!(power));
    obj.insert("tv".into(), Value::Object(tv.clone()));
    obj.insert("colorTone".into(), json!(tone));
    obj.insert("energySaving".into(), json!(ess));
    Ok(Out::new(lines.join("\n"), Value::Object(obj)))
}

fn power_cmd(cli: &Cli, cfg: &Config, a: PowerAction) -> R<bool> {
    let wol = cfg.general.wake_on_lan;
    each(cli, cfg, move |m| {
        let (m, d) = match m {
            Mon::Tizen(m, d) => (*m, d),
            Mon::Ddc(_) => return ddc_power(m, a),
            Mon::Panel(_) => return Err(only_brightness()),
        };
        match a {
        PowerAction::Status => match d.get_choice(Choice::Power) {
            Ok(p) => Ok(Out::new(p.clone(), json!(p))),
            Err(e) if e.is_offline() => Ok(Out::new("off or unreachable", json!("unreachable"))),
            Err(e) => Err(e),
        },
        PowerAction::Off => d.power_off().map(|_| Out::new("powering off", json!("powerOff"))),
        PowerAction::Reboot => d.reboot().map(|_| Out::new("rebooting", json!("reboot"))),
        PowerAction::On => match power::power_on(m, wol, Duration::from_secs(60), &|| false)? {
            WakeOutcome::Direct => Ok(Out::new("on", json!("powerOn"))),
            WakeOutcome::RemoteKey => Ok(Out::new("on (woken from standby with the remote power key)", json!("powerOn"))),
            WakeOutcome::AfterWait => Ok(Out::new("on (after it rejoined the network)", json!("powerOn"))),
            WakeOutcome::NoAnswer => Err(Error::Other(
                "did not come back on the network within 60 s; press its power button (or enable Power On with Mobile in Expert Settings)".into(),
            )),
        },
    }
    })
}

/// Power over DDC/CI. Some monitors stop answering it once off, so "on" may need
/// their power button.
fn ddc_power(m: &Mon, a: PowerAction) -> R<Out> {
    let Mon::Ddc(d) = m else { unreachable!("only for DDC/CI monitors") };
    match a {
        PowerAction::Status => match m.get_choice(Choice::Power) {
            Ok(p) => Ok(Out::new(m.choice_label(Choice::Power, &p).to_lowercase(), json!(p))),
            Err(e) if e.is_offline() => Ok(Out::new("off or not answering", json!("unreachable"))),
            Err(e) => Err(e),
        },
        // Which "off" it has is all that capabilities are needed for.
        PowerAction::On => ddc::set_power(d, true, &Caps::default()).map(|_| Out::new("on", json!("powerOn"))),
        PowerAction::Off => ddc::set_power(d, false, &m.caps().unwrap_or_default()).map(|_| {
            Out::new("powering off (some monitors only come back with their power button)", json!("powerOff"))
        }),
        PowerAction::Reboot => Err(Error::Unsupported("DDC/CI monitors can't be restarted".into())),
    }
}

fn choice_cmd(cli: &Cli, cfg: &Config, c: Choice, value: Option<&str>, label: &'static str) -> R<bool> {
    let value = value.map(str::to_string);
    each(cli, cfg, move |m| {
        let v = match &value {
            None => m.get_choice(c)?,
            Some(v) => m.set_choice(c, v)?,
        };
        Ok(Out::new(format!("{label} {}", m.choice_label(c, &v)), json!(v)))
    })
}

/// `tizenctl vcp 10` reads a code; `tizenctl vcp 10 50` writes one tizenctl knows.
fn vcp_cmd(cli: &Cli, cfg: &Config, code: &str, value: Option<u32>) -> R<bool> {
    let hex = code.trim().trim_start_matches("0x").trim_start_matches("0X");
    let code = u8::from_str_radix(hex, 16)
        .map_err(|_| Error::Other(format!("bad VCP code {code:?}: give it in hex, e.g. 10 for brightness")))?;
    if value.is_some() && mccs::kind(code).is_none() {
        return Err(Error::Unsupported(format!(
            "tizenctl only writes the VCP codes it knows: {}",
            mccs::CODES.iter().map(|(c, _)| format!("{c:02X}")).collect::<Vec<_>>().join(" ")
        )));
    }
    each(cli, cfg, move |m| {
        let d = match m {
            Mon::Ddc(d) => d,
            Mon::Tizen(..) => return Err(Error::Unsupported("not a DDC/CI monitor".into())),
            Mon::Panel(_) => return Err(Error::Unsupported("a laptop screen has no DDC/CI; use `tizenctl b`".into())),
        };
        vcp_out(d, code, value)
    })
}

/// Writes `value` if there is one, then reads the code back. A monitor may stop
/// answering this PC once it is off or on another input, and that isn't a failure:
/// then the value sent is the result.
fn vcp_out(d: &dyn Vcp, code: u8, value: Option<u32>) -> R<Out> {
    let name = mccs::code_name(code);
    let set = value.map(|v| d.set(code, v)).transpose()?;
    let read = match set {
        Some(_) if matches!(code, mccs::INPUT | mccs::POWER) => None,
        Some(_) => d.get(code).ok(),
        None => Some(d.get(code)?),
    };
    Ok(match (read, set) {
        (Some((cur, max)), _) => {
            Out::new(format!("{code:02X} ({name}) {cur} of {max}"), json!({"code": code, "value": cur, "max": max}))
        }
        (None, v) => Out::new(
            format!("{code:02X} ({name}) set to {}", v.unwrap_or_default()),
            json!({"code": code, "value": v, "max": null}),
        ),
    })
}

/// Asks for a line of text. An empty answer means `default`, and so does the end of
/// the input, unless there is no default: then it is None.
fn prompt(q: &str, default: &str) -> Option<String> {
    if default.is_empty() {
        print!("{q}: ");
    } else {
        print!("{q} [{default}]: ");
    }
    let _ = io::stdout().flush();
    answer(&mut io::stdin().lock(), default)
}

fn answer(input: &mut dyn BufRead, default: &str) -> Option<String> {
    let mut s = String::new();
    let ended = matches!(input.read_line(&mut s), Ok(0) | Err(_));
    match s.trim() {
        "" if ended && default.is_empty() => None,
        "" => Some(default.to_string()),
        s => Some(s.to_string()),
    }
}

fn yes(q: &str, default_yes: bool) -> bool {
    print!("{q} [{}]: ", if default_yes { "Y/n" } else { "y/N" });
    let _ = io::stdout().flush();
    let mut s = String::new();
    let _ = io::stdin().lock().read_line(&mut s);
    let a = s.trim().to_ascii_lowercase();
    if a.is_empty() {
        default_yes
    } else {
        a.starts_with('y')
    }
}

fn sweep(scan: bool) -> Sweep {
    if scan {
        Sweep::Always
    } else {
        Sweep::IfNothingFound
    }
}

/// Points configured monitors at their new address when they moved; saves if any did.
fn update_moved(cfg: &mut Config, found: &[discovery::Found]) -> R<Vec<String>> {
    if cfg.clone().update_hosts(found).is_empty() {
        return Ok(Vec::new());
    }
    let (fresh, moved) = Config::update(|c| Ok(c.update_hosts(found)))?;
    *cfg = fresh;
    Ok(moved)
}

fn discover_cmd(cli: &Cli, cfg: &mut Config, scan: bool) -> R<bool> {
    if !cli.json {
        println!("Searching...");
    }
    let found = discovery::discover(Duration::from_millis(2500), sweep(scan));
    let moved = update_moved(cfg, &found)?;
    if cli.json {
        let v: Vec<Value> = found
            .iter()
            .map(|f| {
                json!({"host": f.host, "name": f.name, "model": f.model, "duid": f.duid, "mac": f.mac,
                       "configured_as": cfg.find_found(f).map(|m| m.name.clone())})
            })
            .collect();
        println!("{}", Value::Array(v));
        return Ok(true);
    }
    if found.is_empty() {
        println!("Nothing found. Try `tizenctl discover --scan`, or add by address with `tizenctl add NAME IP`.");
        return Ok(false);
    }
    for f in &found {
        let ipc = port_open(&f.host);
        println!(
            "{:<16} {:<28} {:<16} {}{}",
            f.host,
            f.name,
            f.model,
            if ipc { "IP Remote on" } else { "IP Remote OFF" },
            cfg.find_found(f).map(|m| format!("  (configured as {})", m.name)).unwrap_or_default()
        );
    }
    for m in moved {
        println!("Updated address: {m}");
    }
    Ok(true)
}

/// Whether a found monitor's IP Control port is open. Waits for any call the tray
/// app has in flight, because the monitor resets overlapping connections.
fn port_open(host: &str) -> bool {
    Device::new(host, DEFAULT_PORT).port_open()
}

const ENABLE_IP_REMOTE: &str =
    "On the monitor: Settings > All Settings > Connection > Network > Expert Settings > IP Remote > On";

fn setup(cfg: &mut Config, scan: bool) -> R<bool> {
    let before = cfg.clone();
    println!("Searching for Samsung Tizen monitors...");
    let found = discovery::discover(Duration::from_millis(2500), sweep(scan));
    for m in update_moved(cfg, &found)? {
        println!("Updated address: {m}");
    }
    if found.is_empty() {
        println!("No monitors found. Make sure they are on and on the same network, then try `tizenctl setup --scan`.");
        println!("You can also add one by address: tizenctl add NAME IP");
        return Ok(false);
    }
    let mut all_ok = true;
    for f in &found {
        println!();
        println!("{}  {}  ({})", f.host, f.name, f.model);
        if let Some(existing) = cfg.find_found(f) {
            let name = existing.name.clone();
            // Pairing again signs out every other app paired with the monitor, so it
            // is only the answer when the token is missing or was rejected.
            let offer = match existing.device().and_then(|d| d.get(Setting::Backlight)) {
                Ok(_) => {
                    println!("  already set up as {name}, working");
                    continue;
                }
                Err(e) if e.needs_pairing() => {
                    Some((format!("  {name} is configured but has no working token ({e}). Pair it again?"), true))
                }
                Err(e @ Error::CertMismatch { .. }) => {
                    println!("  {name}: {e}");
                    Some(("  Pair it again?".to_string(), false))
                }
                Err(e) => {
                    println!("  already set up as {name}, but reading it failed: {}", explain(&e));
                    println!("  Its token was not rejected, so it is not paired again.");
                    all_ok = false;
                    None
                }
            };
            if let Some((q, default_yes)) = offer {
                if yes(&q, default_yes) {
                    all_ok &= pair_one(cfg, &name)?;
                }
            }
            continue;
        }
        if !yes("  Add this monitor?", true) {
            continue;
        }
        if !port_open(&f.host) {
            println!("  IP Remote is off. {ENABLE_IP_REMOTE}");
            if !yes("  Done? Check again", true) || !port_open(&f.host) {
                println!("  Skipped (port 1516 still closed).");
                all_ok = false;
                continue;
            }
        }
        let taken: Vec<String> = cfg.monitors.iter().map(|m| m.name.clone()).collect();
        let no_name = || Error::Other("setup needs a name for the monitor, but the input ended".into());
        let mut name = prompt("  Name", &discovery::suggest_name(&f.name, &taken)).ok_or_else(no_name)?;
        loop {
            let problem = if cfg.monitor(&name).is_some() {
                Some(format!("{name:?} is taken"))
            } else {
                config::check_name(&name).err()
            };
            match problem {
                None => break,
                Some(p) => name = prompt(&format!("  {p}. Another name"), "").ok_or_else(no_name)?,
            }
        }
        let mut m = Monitor::new(&name, &f.host);
        m.duid = f.duid.clone();
        m.mac = f.mac.clone();
        m.model = f.model.clone();
        add_monitor(cfg, m)?;
        all_ok &= pair_one(cfg, &name)?;
    }
    println!();
    if *cfg != before {
        println!("Config saved to {}", config::path().display());
    }
    if !cfg.monitors.is_empty() {
        println!("Try: tizenctl status   |   tizenctl b 30   |   start tizenctl-tray.exe for the tray app");
    }
    Ok(all_ok)
}

/// Pairs one configured monitor and saves the token. Returns false if the user did not allow it.
fn pair_one(cfg: &mut Config, name: &str) -> R<bool> {
    let m = cfg.monitor(name).ok_or_else(|| Error::Config(format!("no monitor named {name:?}")))?.clone();
    println!("  Pairing {name}: an Allow prompt will appear on that monitor. Press Allow (60 s).");
    println!("  (The prompt only shows while a PC/HDMI input is on screen, not the Samsung Home screen.)");
    let dev = Device::new(&m.host, m.effective_port());
    match dev.pair() {
        Ok((token, fp)) => {
            let mut paired = m.clone();
            paired.store_pairing(&token, fp)?;
            let mut info = None;
            if let Ok(d) = paired.device() {
                match d.get(Setting::Backlight) {
                    Ok(v) => println!("  Paired. Current brightness: {v}"),
                    Err(e) => println!("  Paired, but reading brightness failed: {e}"),
                }
                info = d.info().ok();
            }
            // Pairing waited up to a minute: save into the file as it is now, so
            // changes the tray made meanwhile are kept.
            *cfg = Config::update(|c| {
                let mm = c
                    .monitor_mut(name)
                    .ok_or_else(|| Error::Config(format!("{name:?} was removed from the config while pairing")))?;
                mm.token = paired.token.clone();
                mm.cert_sha256 = paired.cert_sha256.clone();
                if let Some(i) = &info {
                    mm.firmware = i.firmware.clone();
                    if mm.model.is_empty() {
                        mm.model = i.model.clone();
                    }
                }
                Ok(())
            })?
            .0;
            Ok(true)
        }
        Err(Error::Unauthorized) => {
            println!("  Not allowed (denied or timed out).");
            Ok(false)
        }
        Err(e) => {
            println!("  Pairing failed: {}", explain(&e));
            Ok(false)
        }
    }
}

/// Adds a monitor to the config file (as it is on disk now) and to `cfg`.
fn add_monitor(cfg: &mut Config, m: Monitor) -> R<()> {
    *cfg = Config::update(|c| {
        if c.monitor(&m.name).is_some() {
            return Err(Error::Config(format!("a monitor named {:?} already exists", m.name)));
        }
        c.monitors.push(m);
        Ok(())
    })?
    .0;
    Ok(())
}

fn add(cfg: &mut Config, name: &str, host: &str, port: Option<u16>, token_file: Option<&PathBuf>) -> R<bool> {
    config::check_name(name).map_err(Error::Config)?;
    if cfg.monitor(name).is_some() {
        return Err(Error::Config(format!("a monitor named {name:?} already exists")));
    }
    let mut m = Monitor::new(name, host);
    if let Some(p) = port {
        m.port = p;
    }
    if let Some(f) = discovery::identify(host) {
        m.duid = f.duid;
        m.mac = f.mac;
        m.model = f.model;
    }
    match token_file {
        None => {
            add_monitor(cfg, m)?;
            pair_one(cfg, name)
        }
        Some(path) => {
            let raw = std::fs::read_to_string(path).map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
            let token = extract_token(&raw).ok_or_else(|| Error::Config("no token found in that file".into()))?;
            let probe_dev = Device::new(host, m.effective_port());
            let fp = probe_dev.fetch_fingerprint()?;
            let dev = probe_dev.with_token(Some(token.clone()), fp);
            let v = dev.get(Setting::Backlight)?;
            m.store_pairing(&token, fp)?;
            if let Ok(i) = dev.info() {
                m.firmware = i.firmware;
            }
            add_monitor(cfg, m)?;
            println!("Added {name} with the existing token. Current brightness: {v}");
            Ok(true)
        }
    }
}

/// Accepts a bare token or a `createAccessToken` JSON reply.
fn extract_token(raw: &str) -> Option<String> {
    for line in raw.lines() {
        if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
            if let Some(t) = v.pointer("/result/AccessToken").or_else(|| v.get("AccessToken")).and_then(Value::as_str) {
                return Some(t.to_string());
            }
        }
    }
    let t = raw.trim();
    (!t.is_empty() && !t.contains(char::is_whitespace) && !t.starts_with('{')).then(|| t.to_string())
}

fn probe_cmd(cli: &Cli, cfg: &mut Config, modes: bool) -> R<bool> {
    // Owned, because finding modes saves them to the config as it goes.
    let mut names = Vec::new();
    let mut displays = Vec::new();
    for (name, m) in mon::select(cfg, &cli.monitors)? {
        match m {
            Ok(Mon::Ddc(d) | Mon::Panel(d)) => displays.push(d),
            _ => names.push(name),
        }
    }
    let mut report = Map::new();
    let mut all_ok = true;
    for name in &names {
        let dev = cfg.monitor(name).unwrap().device()?;
        let mut entry = Map::new();
        if !cli.json {
            println!("== {name}");
        }
        let mut fatal = None;
        for (method, r) in probe::read_all(&dev) {
            match r {
                Ok(v) => {
                    if !cli.json {
                        println!("  {method:<30} {v}");
                    }
                    entry.insert(method.into(), v);
                }
                Err(e) => {
                    if !cli.json {
                        println!("  {method:<30} -- {e}");
                    }
                    entry.insert(method.into(), json!({"error": e.to_string()}));
                    if probe::is_fatal(&e) {
                        fatal = Some(e);
                    }
                }
            }
        }
        if let Some(e) = fatal {
            // Unreachable or not paired: the remaining calls would fail the same way.
            if !cli.json {
                println!("  stopped: {}", explain(&e));
            }
            all_ok = false;
            report.insert(name.clone(), Value::Object(entry));
            continue;
        }
        if modes {
            if !cli.json {
                println!("  Finding picture modes (the picture will change briefly)...");
            }
            let quiet = cli.json;
            let show = |m: &str, ok: bool| {
                if ok && !quiet {
                    println!("    accepted: {m}");
                }
            };
            let mut failed = |what: &str, e: &Error| {
                if !quiet {
                    println!("  {what}: {e}");
                }
                // A skip (current value cannot be restored) is expected; anything else is a failure.
                if !probe::is_skip(e) {
                    all_ok = false;
                }
            };
            let pm = probe::discover_picture_modes(&dev, show);
            if let Err(e) = &pm {
                failed("picture modes", e);
            }
            if !cli.json {
                println!("  Finding colour tones...");
            }
            let ct = probe::discover_color_tones(&dev, show);
            if let Err(e) = &ct {
                failed("colour tones", e);
            }
            let (pm, ct) = (pm.ok(), ct.ok());
            if let Some(pm) = &pm {
                entry.insert("pictureModes".into(), json!(pm));
            }
            if let Some(ct) = &ct {
                entry.insert("colorTones".into(), json!(ct));
            }
            if pm.is_some() || ct.is_some() {
                *cfg = Config::update(|c| {
                    let mm = c
                        .monitor_mut(name)
                        .ok_or_else(|| Error::Config(format!("{name:?} was removed from the config")))?;
                    if let Some(pm) = pm {
                        mm.picture_modes = pm;
                    }
                    if let Some(ct) = ct {
                        mm.color_tones = ct;
                    }
                    Ok(())
                })?
                .0;
                if !cli.json {
                    println!("  Saved to config.");
                }
            }
        }
        report.insert(name.clone(), Value::Object(entry));
    }
    for d in displays {
        let name = d.info.name.clone();
        if !cli.json {
            println!("== {name} ({} {}, id {})", link_name(&d).0, d.info.model, d.info.id);
        }
        let m = Mon::from(d);
        match m.caps() {
            Ok(caps) => {
                let entry = probe_ddc(&m, &caps, cli.json);
                report.insert(name, Value::Object(entry));
            }
            Err(e) => {
                if !cli.json {
                    println!("  stopped: {}", explain(&e));
                }
                all_ok = false;
                report.insert(name, json!({"error": e.to_string()}));
            }
        }
        if modes && !cli.json && !m.is_panel() {
            println!("  (--modes is for Samsung monitors: DDC/CI monitors list their modes themselves)");
        }
    }
    if cli.json {
        println!("{}", Value::Object(report));
    }
    Ok(all_ok)
}

/// Prints what a DDC/CI monitor (or a laptop screen) says it has, with the current
/// values.
fn probe_ddc(m: &Mon, caps: &Caps, quiet: bool) -> Map<String, Value> {
    let (Mon::Ddc(d) | Mon::Panel(d)) = m else { unreachable!("not for Samsung monitors") };
    let mut entry = Map::new();
    if !m.is_panel() {
        entry.insert("model".into(), json!(caps.model));
        entry.insert("mccsVersion".into(), json!(caps.mccs_version));
        if !quiet {
            println!("  model {}, MCCS {}", caps.model, caps.mccs_version);
        }
    }
    let mut other = Vec::new();
    for (&code, values) in &caps.vcp {
        let Some(kind) = mccs::kind(code) else {
            other.push(format!("{code:02X}"));
            continue;
        };
        let read = d.get(code);
        let text = match (&read, kind) {
            (Ok((cur, max)), mccs::Kind::Level(_)) => format!("{cur} of {max}"),
            (Ok((cur, _)), mccs::Kind::List(_)) => {
                let options =
                    values.iter().map(|&v| mccs::value_label(d.maker(), code, v)).collect::<Vec<_>>().join(", ");
                format!("{} (of {options})", mccs::value_label(d.maker(), code, (cur & 0xFF) as u16))
            }
            (Err(e), _) => format!("-- {e}"),
        };
        if !quiet {
            println!("  {code:02X} {:<18} {text}", mccs::code_name(code));
        }
        let value = match read {
            Ok((cur, max)) => json!({"value": cur, "max": max, "values": values}),
            Err(e) => json!({"error": e.to_string()}),
        };
        entry.insert(format!("{code:02X}"), value);
    }
    if !quiet && !other.is_empty() {
        println!("  other codes (not used by tizenctl): {}", other.join(" "));
    }
    entry
}

fn autostart_cmd(state: Option<OnOff>) -> R<bool> {
    let tray = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("tizenctl-tray.exe")))
        .ok_or_else(|| Error::Other("cannot locate tizenctl-tray.exe".into()))?;
    match state {
        None => match autostart::get() {
            Some(cmd) => println!("on: {cmd}"),
            None => println!("off"),
        },
        Some(OnOff::On) => {
            if !tray.exists() {
                return Err(Error::Other(format!("{} not found next to tizenctl.exe", tray.display())));
            }
            autostart::enable(&autostart::tray_command(&tray))?;
            println!("on: the tray app starts when you sign in");
        }
        Some(OnOff::Off) => {
            autostart::disable()?;
            println!("off");
        }
    }
    Ok(true)
}

/// `tizenctl update`: the command-line side of the tray app's "Update and restart".
fn update_cmd(cli: &Cli, check_only: bool, force: bool, channel: Option<Channel>) -> R<bool> {
    update::cleanup();
    // A broken config file must not block updating: fall back to stable.
    let channel = channel.unwrap_or_else(|| Config::load().map(|c| c.general.update_channel).unwrap_or_default());
    let current = Version::current();
    let release = update::latest(channel)?;
    let newer = release.is_newer();
    let report = |action: &str| {
        json!({
            "current": current.to_string(),
            "channel": channel.name(),
            "latest": release.version.to_string(),
            "update_available": newer,
            "page": release.page,
            "action": action,
        })
    };
    if check_only || !(newer || force) {
        if cli.json {
            println!("{}", report("none"));
        } else if newer {
            println!(
                "tizenctl {} is available on the {} channel (you have {current}).",
                release.version,
                channel.name()
            );
            println!("Release notes: {}", release.page);
            println!("Run `tizenctl update` to install it.");
        } else {
            println!(
                "tizenctl {current} is up to date (the latest on the {} channel is {}).",
                channel.name(),
                release.version
            );
        }
        return Ok(true);
    }

    let install = update::install_kind()?;
    if !cli.json {
        println!("Downloading tizenctl {}…", release.version);
    }
    let mut shown = None;
    let prepared = update::prepare(&release, &install, &mut |done, total| {
        if cli.json || total == 0 {
            return;
        }
        let pct = done.saturating_mul(100) / total;
        if shown != Some(pct) {
            shown = Some(pct);
            eprint!("\r{pct:>3}%");
        }
    });
    if shown.is_some() {
        eprintln!();
    }
    let action = match prepared? {
        Prepared::Installer { setup, all_users } => {
            update::run_installer(&setup, all_users)?;
            if !cli.json {
                println!("Checked against SHA256SUMS.txt. The installer is running.");
                if all_users {
                    println!("This copy is installed for all users, so Windows asks for administrator rights.");
                }
                println!("It closes the tray app while it works and starts it again when it's done.");
            }
            "installer"
        }
        Prepared::Portable { dir, files } => {
            update::swap(&files)?;
            let restarted = update::restart_tray(&dir);
            if !cli.json {
                println!("Checked against SHA256SUMS.txt and updated to {}.", release.version);
                if restarted {
                    println!("The tray app is restarting.");
                }
            }
            "replaced"
        }
    };
    if cli.json {
        println!("{}", report(action));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_extraction() {
        assert_eq!(extract_token("abc123\n"), Some("abc123".into()));
        assert_eq!(
            extract_token("{\"jsonrpc\":\"2.0\",\"id\":\"1\",\"result\":{\"AccessToken\":\"XYZ\"}}\n[http=200]"),
            Some("XYZ".into())
        );
        assert_eq!(extract_token("   "), None);
    }

    #[test]
    fn a_question_without_an_answer_ends() {
        let ask = |input: &str, default| answer(&mut input.as_bytes(), default);
        assert_eq!(ask("Left\r\n", "Monitor"), Some("Left".into()));
        assert_eq!(ask("\n", "Monitor"), Some("Monitor".into()));
        assert_eq!(ask("", "Monitor"), Some("Monitor".into()));
        // Asked again after a name that can't be used: only the end of the input stops it.
        assert_eq!(ask("\n", ""), Some("".into()));
        assert_eq!(ask("", ""), None);
        assert_eq!(ask("Left", ""), Some("Left".into()));
    }

    #[test]
    fn vcp_reports_what_it_wrote_when_the_monitor_goes_silent() {
        use tizen_core::ddc::FakeDisplay;
        /// Stops answering after a write, like a monitor that switched input.
        struct GoesSilent(FakeDisplay);
        impl Vcp for GoesSilent {
            fn get(&self, code: u8) -> R<(u32, u32)> {
                self.0.get(code)
            }
            fn set(&self, code: u8, value: u32) -> R<u32> {
                let r = self.0.set(code, value);
                self.0.offline.store(true, std::sync::atomic::Ordering::Relaxed);
                r
            }
            fn capabilities(&self) -> R<String> {
                self.0.capabilities()
            }
        }
        for (code, value, text) in [(0x60, 17, "60 (input) set to 17"), (0x10, 40, "10 (brightness) set to 40")] {
            let d = GoesSilent(FakeDisplay::new());
            assert_eq!(vcp_out(&d, code, Some(value)).unwrap().text, text);
            // A read, or a write that fails, is still an error.
            assert!(vcp_out(&d, code, None).is_err());
            assert!(vcp_out(&d, code, Some(value)).is_err());
        }
        let d = FakeDisplay::new();
        assert_eq!(vcp_out(&d, 0x10, Some(40)).unwrap().text, "10 (brightness) 40 of 100");
        assert_eq!(vcp_out(&d, 0x10, None).unwrap().json, json!({"code": 0x10, "value": 40, "max": 100}));
    }

    #[test]
    fn cli_parses() {
        Cli::try_parse_from(["tizenctl", "b", "-3"]).unwrap();
        Cli::try_parse_from(["tizenctl", "-m", "Left,Right", "set", "tint", "-5"]).unwrap();
        Cli::try_parse_from(["tizenctl", "set", "brightness", "60%"]).unwrap();
        assert!(Cli::try_parse_from(["tizenctl", "set", "nonsense", "1"]).is_err());
        Cli::try_parse_from(["tizenctl", "update", "--check", "--json"]).unwrap();
        Cli::try_parse_from(["tizenctl", "update", "--channel", "beta"]).unwrap();
        assert!(Cli::try_parse_from(["tizenctl", "update", "--channel", "nightly"]).is_err());
    }
}
