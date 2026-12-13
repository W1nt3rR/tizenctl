//! tizenctl: command-line control of Samsung Tizen monitors' real backlight and settings.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Map, Value};
use tizen_core::config::{self, Config, Monitor};
use tizen_core::device::{Device, DEFAULT_PORT};
use tizen_core::discovery::{self, Sweep};
use tizen_core::power::{self, WakeOutcome};
use tizen_core::update::{self, Prepared, Version};
use tizen_core::{autostart, probe, Channel, Choice, Error, Setting, Target};

#[derive(Parser)]
#[command(
    name = "tizenctl",
    version,
    about = "Real backlight control for Samsung Tizen smart monitors (Odyssey G70D and relatives)",
    after_help = "Examples:\n  tizenctl setup                 find, name and pair your monitors\n  tizenctl b 30                  set brightness (backlight 0-50) on all monitors\n  tizenctl b 60%                 same, as a percentage\n  tizenctl -m Left b +5          brighter on one monitor\n  tizenctl status                everything at a glance\n  tizenctl set contrast 40\n  tizenctl power off"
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
    /// Get or set brightness (the real backlight, 0-50). Value: 30, 60%, +3 or -3.
    #[command(visible_alias = "b")]
    Brightness {
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
    },
    /// Brightness up by STEP (default from config, 3).
    Up { step: Option<i64> },
    /// Brightness down by STEP (default from config, 3).
    Down { step: Option<i64> },
    /// Read a setting, or all of them.
    Get {
        #[arg(value_parser = parse_setting)]
        setting: Option<Setting>,
    },
    /// Set a setting: backlight, contrast, sharpness, shadow, color, tint, volume.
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
    /// Show or switch the input source (e.g. HDMI1, HDMI2, "DISPLAY PORT").
    Input { name: Option<String> },
    /// Show or set speaker volume (0-100, +5, -5).
    Volume {
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
    },
    /// Show or set mute.
    Mute { state: Option<MuteArg> },
    /// Show or set the picture mode (see `probe --modes` for the accepted names).
    PictureMode { name: Option<String> },
    /// Show or set the colour tone.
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
    /// List configured monitors.
    List,
    /// Show which controls each monitor answers. --modes also finds the accepted
    /// picture modes and colour tones (the picture changes briefly) and saves them.
    Probe {
        #[arg(long)]
        modes: bool,
    },
    /// Send any IP Control method. PARAMS is a JSON object; the token is added for you.
    Raw { method: String, params: Option<String> },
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
        Cmd::Brightness { value: None } | Cmd::Get { setting: Some(Setting::Backlight) } => {
            each(cli, &cfg, |_, d| d.get(Setting::Backlight).map(|v| Out::new(format!("brightness {v}"), json!(v))))
        }
        Cmd::Brightness { value: Some(v) } => set_setting(cli, &cfg, Setting::Backlight, v),
        Cmd::Up { step } => step_backlight(cli, &cfg, step.unwrap_or(cfg.general.step).saturating_abs()),
        Cmd::Down { step } => step_backlight(cli, &cfg, -step.unwrap_or(cfg.general.step).saturating_abs()),
        Cmd::Get { setting: Some(s) } => {
            let s = *s;
            each(cli, &cfg, move |_, d| {
                d.get(s).map(|v| Out::new(format!("{} {v}", s.label().to_lowercase()), json!(v)))
            })
        }
        Cmd::Get { setting: None } => each(cli, &cfg, |_, d| {
            let all = d.read_all()?;
            let text = all.iter().map(|(s, v)| format!("{s} {v}")).collect::<Vec<_>>().join(", ");
            let obj: Map<String, Value> = all.iter().map(|(s, v)| (s.name().to_string(), json!(v))).collect();
            Ok(Out::new(text, Value::Object(obj)))
        }),
        Cmd::Set { setting, value } => set_setting(cli, &cfg, *setting, value),
        Cmd::Volume { value: None } => {
            each(cli, &cfg, |_, d| d.get(Setting::Volume).map(|v| Out::new(format!("volume {v}"), json!(v))))
        }
        Cmd::Volume { value: Some(v) } => set_setting(cli, &cfg, Setting::Volume, v),
        Cmd::Status => each(cli, &cfg, status),
        Cmd::Power { action } => power_cmd(cli, &cfg, action.unwrap_or(PowerAction::Status)),
        Cmd::Input { name } => choice_cmd(cli, &cfg, Choice::Input, name.as_deref(), "input"),
        Cmd::PictureMode { name } => choice_cmd(cli, &cfg, Choice::PictureMode, name.as_deref(), "picture mode"),
        Cmd::ColorTone { name } => choice_cmd(cli, &cfg, Choice::ColorTone, name.as_deref(), "colour tone"),
        Cmd::Mute { state } => {
            let state = *state;
            each(cli, &cfg, move |_, d| {
                let now = match state {
                    None => d.muted()?,
                    Some(MuteArg::On) => d.set_mute(true)?,
                    Some(MuteArg::Off) => d.set_mute(false)?,
                    Some(MuteArg::Toggle) => {
                        let m = d.muted()?;
                        d.set_mute(!m)?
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
            each(cli, &cfg, move |_, d| d.call(&method, params.clone()).map(|v| Out::new(v.to_string(), v)))
        }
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
            if cli.json {
                let v: Vec<Value> = cfg
                    .monitors
                    .iter()
                    .map(|m| json!({"name": m.name, "host": m.host, "paired": m.is_paired(), "model": m.model, "mac": m.mac}))
                    .collect();
                println!("{}", Value::Array(v));
            } else if cfg.monitors.is_empty() {
                println!("No monitors configured. Run `tizenctl setup`.");
            } else {
                for m in &cfg.monitors {
                    println!(
                        "{:<10} {:<16} {:<16} {}",
                        m.name,
                        m.host,
                        m.model,
                        if m.is_paired() { "paired" } else { "NOT PAIRED" }
                    );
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

/// Runs `f` on every selected monitor in parallel, prints results in config order.
fn each<F>(cli: &Cli, cfg: &Config, f: F) -> R<bool>
where
    F: Fn(&Monitor, &Device) -> R<Out> + Sync,
{
    let mons = cfg.select(&cli.monitors)?;
    let results: Vec<(String, R<Out>)> = std::thread::scope(|s| {
        let handles: Vec<_> = mons
            .iter()
            .map(|m| {
                let f = &f;
                s.spawn(move || (m.name.clone(), m.device().and_then(|d| f(m, &d))))
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("worker panicked")).collect()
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
        _ => e.to_string(),
    }
}

fn set_setting(cli: &Cli, cfg: &Config, s: Setting, value: &str) -> R<bool> {
    let t = Target::parse(value, s).map_err(Error::Other)?;
    each(cli, cfg, move |_, d| d.apply(s, t).map(|v| Out::new(format!("{} {v}", s.label().to_lowercase()), json!(v))))
}

fn step_backlight(cli: &Cli, cfg: &Config, delta: i64) -> R<bool> {
    each(cli, cfg, move |_, d| {
        d.apply(Setting::Backlight, Target::Rel(delta)).map(|v| Out::new(format!("brightness {v}"), json!(v)))
    })
}

fn status(m: &Monitor, d: &Device) -> R<Out> {
    let power = d.get_choice(Choice::Power)?;
    let (all, tv) = d.read_all_with_tv().unwrap_or_default();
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
    each(cli, cfg, move |m, d| {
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

fn choice_cmd(cli: &Cli, cfg: &Config, c: Choice, value: Option<&str>, label: &'static str) -> R<bool> {
    let value = value.map(str::to_string);
    each(cli, cfg, move |_, d| {
        let v = match &value {
            None => d.get_choice(c)?,
            Some(v) => d.set_choice(c, v)?,
        };
        Ok(Out::new(format!("{label} {}", probe::display_choice(c, &v)), json!(v)))
    })
}

fn prompt(q: &str, default: &str) -> String {
    if default.is_empty() {
        print!("{q}: ");
    } else {
        print!("{q} [{default}]: ");
    }
    let _ = io::stdout().flush();
    let mut s = String::new();
    let _ = io::stdin().lock().read_line(&mut s);
    let s = s.trim();
    if s.is_empty() {
        default.to_string()
    } else {
        s.to_string()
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
        let mut name = prompt("  Name", &discovery::suggest_name(&f.name, &taken));
        loop {
            let problem = if cfg.monitor(&name).is_some() {
                Some(format!("{name:?} is taken"))
            } else {
                config::check_name(&name).err()
            };
            match problem {
                None => break,
                Some(p) => name = prompt(&format!("  {p}. Another name"), ""),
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
    let names: Vec<String> = cfg.select(&cli.monitors)?.iter().map(|m| m.name.clone()).collect();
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
    if cli.json {
        println!("{}", Value::Object(report));
    }
    Ok(all_ok)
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
