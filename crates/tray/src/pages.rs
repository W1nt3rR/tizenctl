//! The panel's pages, built from `ui.rs` widgets: the brightness sliders, a page
//! per monitor, Settings and About.

use tizen_core::probe::display_choice;
use tizen_core::{autostart, update, Channel, Choice, FollowPower, Setting};

use crate::app::{Action, App, Doing, Kind as MonKind, MonState, LOCKED};
use crate::flyout::{self, Flyout, Hit, Knob, Page, Section, HUES};
use crate::theme::tint;
use crate::ui::{glyph, Below, Button, Kind, Link, Notice, Opt, Row, Size, Slider, Swatch, Tone, Trailing, Ui};
use crate::updater;
use crate::worker::{Field, POWER};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PICTURE: [Setting; 5] = [Setting::Contrast, Setting::Sharpness, Setting::Shadow, Setting::Color, Setting::Tint];
/// DDC/CI's colour gains and black levels, shown in their own group.
const COLOUR: [Setting; 6] = [
    Setting::RedGain,
    Setting::GreenGain,
    Setting::BlueGain,
    Setting::RedBlack,
    Setting::GreenBlack,
    Setting::BlueBlack,
];

/// The app colours to pick from, besides the Windows accent colour and any other hue.
const COLOURS: [(&str, u16); 8] = [
    ("Red", 25),
    ("Orange", 55),
    ("Yellow", 95),
    ("Green", 145),
    ("Teal", 190),
    ("Blue", 255),
    ("Purple", 300),
    ("Pink", 350),
];

/// The pinned part: the top bar, and a monitor page's tabs.
pub fn header(f: &Flyout, app: &App, ui: &mut Ui, page: Page, scrolled: bool) {
    match page {
        Page::Main => ui.top_bar("Brightness", None, Some((glyph::SETTINGS, Hit::Page(Page::Settings))), scrolled),
        Page::Monitor(i) => {
            let name = app.mons.borrow()[i].name.clone();
            ui.top_bar(&name, Some(Hit::Back), None, false);
            let s = f.section();
            ui.tabs(&[
                Opt::new("Picture", s == Section::Picture, Hit::Section(Section::Picture)),
                Opt::new("Mode and input", s == Section::Modes, Hit::Section(Section::Modes)),
                Opt::new("Power", s == Section::Power, Hit::Section(Section::Power)),
            ]);
        }
        Page::Settings => ui.top_bar("Settings", Some(Hit::Back), None, scrolled),
        Page::About => ui.top_bar("About", Some(Hit::Back), None, scrolled),
    }
}

pub fn content(app: &App, ui: &mut Ui, page: Page) {
    ui.space(4.0);
    match page {
        Page::Main => {
            update_notice(app, ui);
            main_page(app, ui);
        }
        Page::Monitor(i) => match app.flyout.section() {
            Section::Picture => picture_section(app, ui, i),
            Section::Modes => modes_section(app, ui, i),
            Section::Power => power_section(app, ui, i),
        },
        Page::Settings => settings_page(app, ui),
        Page::About => about_page(app, ui),
    }
    ui.space(4.0);
}

/// The update card ("Update and restart", progress, what went wrong).
fn update_notice(app: &App, ui: &mut Ui) {
    let Some(b) = app.updater.banner() else { return };
    ui.notice(&Notice {
        icon: b.icon,
        title: b.text,
        detail: b.detail,
        tone: if b.error { Tone::Error } else { Tone::Info },
        progress: b.progress,
        button: b.button.map(|label| Button::new(label, Kind::Filled, Hit::Update)),
    });
}

/// The updates row of the Settings and About pages.
fn update_row(app: &App) -> Row<'static> {
    let s = app.updater.status();
    let row = Row::new(s.title).sub(s.detail).progress(s.progress);
    let row = if s.error { row.error() } else { row };
    match s.button {
        Some((label, kind)) => row.trailing(Trailing::Button(Button::new(label, kind, Hit::Update))),
        None => row,
    }
}

// ---------- main page ----------

fn main_page(app: &App, ui: &mut Ui) {
    let mons = app.mons.borrow();
    if mons.is_empty() {
        ui.hero(
            glyph::MONITOR,
            "No monitors yet",
            "No monitor answers DDC/CI. Find your Samsung monitors on the network and pair them with tizenctl.",
        );
        ui.center_button(Button::new("Set up Samsung monitors", Kind::Filled, Hit::Setup));
    } else {
        let link = app.cfg.borrow().general.link;
        let mut rows: Vec<Row> = mons.iter().enumerate().map(|(i, m)| brightness_row(i, m, link)).collect();
        if mons.len() > 1 {
            rows.push(
                Row::new("Sync brightness")
                    .icon(glyph::LINK)
                    .sub("Moving one moves them all")
                    .trailing(Trailing::Switch(link))
                    .hit(Hit::Act(Action::ToggleLink)),
            );
        }
        ui.group(&rows);
        // Only the laptop's own screen: the way to add a Samsung monitor stays in sight.
        if mons.iter().all(|m| m.kind == MonKind::Panel) {
            ui.center_button(Button::new("Set up Samsung monitors", Kind::Tonal, Hit::Setup));
        }
    }
    drop(mons);
    footer(app, ui);
}

/// A monitor's name, value and brightness slider. The name leads to its page. One that
/// can't be changed now has no slider, but the way to get it back.
fn brightness_row(i: usize, m: &MonState, link: bool) -> Row<'static> {
    let row = Row::new(m.name.clone()).title();
    // Brightness is all a laptop's screen has, so there is no page behind it.
    let page = m.kind != MonKind::Panel;
    let row = if page { row.hit(Hit::Page(Page::Monitor(i))) } else { row };
    let state = |s: &str| if page { Trailing::Next(s.into()) } else { Trailing::Value(s.into()) };
    // One lost request mustn't take the slider away from under the pointer.
    let dragged = flyout::dragging().is_some_and(|d| matches!(d.knob, Knob::Level { mon, .. } if mon == i));
    if !m.usable() && !dragged {
        let turn_on = || Trailing::Button(Button::new("Turn on", Kind::Tonal, Hit::Act(Action::PowerOn(i))));
        return if let Some(doing) = m.doing() {
            row.sub(doing.label()).trailing(state(""))
        } else if m.needs_pair {
            row.trailing(Trailing::Button(Button::new("Pair", Kind::Tonal, Hit::Pair(i)))).sub("Needs pairing").error()
        } else if m.standby() {
            let row = row.sub("In standby").problem(m.problem(POWER));
            row.trailing(if m.has(Choice::Power) { turn_on() } else { state("Off") })
        } else {
            match m.kind {
                MonKind::Tizen => row.sub("Turned off or out of reach").problem(m.problem(POWER)).trailing(turn_on()),
                MonKind::Ddc => row.sub("Not answering over DDC/CI").trailing(state("Offline")),
                MonKind::Panel => row.sub("Windows can't read its brightness").trailing(state("Offline")),
            }
        };
    }
    let value = m.values.get(&Setting::Backlight).copied();
    let slider = Slider {
        value,
        range: m.range(Setting::Backlight),
        enabled: value.is_some(),
        knob: Knob::Level { mon: i, setting: Setting::Backlight },
        size: Size::M,
        synced: link,
        icon: Some(glyph::SUN),
    };
    let problem = m.problem(Field::Level(Setting::Backlight)).or(m.problem(POWER)).or(m.problem(None));
    let locked = (m.energy_saving.as_deref() == Some("On")).then_some(LOCKED);
    row.trailing(state(&value.map_or_else(|| "…".into(), |v| v.to_string())))
        .problem(problem.or(locked))
        .below(Below::Slider(slider))
}

/// The hotkeys as the settings file has them. None when there are none.
fn hotkeys(app: &App) -> Option<String> {
    let cfg = app.cfg.borrow();
    let keys: Vec<&str> = [&cfg.general.hotkey_up, &cfg.general.hotkey_down]
        .map(|k| k.trim())
        .into_iter()
        .filter(|k| !k.is_empty())
        .collect();
    (!keys.is_empty()).then(|| keys.join(" / "))
}

/// Schedule or hotkey status, and this build's version. Clicking that looks for a new
/// one, and it says there what came of it.
fn footer(app: &App, ui: &mut Ui) {
    let version = format!("v{VERSION}");
    let mut labels = vec![version.as_str()];
    labels.extend(updater::WORDS);
    let (label, quiet) = app.updater.word().unwrap_or((&version, true));
    let right = Link { label, hit: Hit::Update, quiet, labels: &labels };

    // Moving a slider pauses the schedule: the way back is right there.
    let on_hold = app.schedule_on_hold();
    let bad_hotkeys = app.hotkey_problem.borrow().is_some() && !on_hold;
    let link = if bad_hotkeys {
        Some(Link::new("Details", Hit::Page(Page::Settings)))
    } else {
        on_hold.then(|| Link::new("Resume", Hit::Act(Action::ResumeSchedule)))
    };
    if app.updater.check_failed() {
        // There is no room for the reason, but Settings has it.
        return ui.footer("Couldn't check for updates", true, link, right);
    }
    if bad_hotkeys {
        return ui.footer("The hotkeys don't work", true, link, right);
    }
    let hotkeys = || hotkeys(app).map_or_else(|| "Hotkeys off".into(), |k| format!("Hotkeys: {k}"));
    ui.footer(&app.schedule_status().unwrap_or_else(hotkeys), false, link, right);
}

// ---------- a monitor's page ----------

/// Why a monitor's settings can't be changed right now, and what to do about it. True
/// if it says so: then there is nothing else to show, as they can't be read either.
fn unusable_notice(ui: &mut Ui, i: usize, m: &MonState) -> bool {
    if m.usable() {
        return false;
    }
    let turn_on = || Some(Button::new("Turn on", Kind::Filled, Hit::Act(Action::PowerOn(i))));
    let (icon, title, detail, button) = if let Some(doing) = m.doing() {
        let detail = match doing {
            Doing::TurningOff => "",
            _ => "This can take up to a minute.",
        };
        (glyph::POWER, doing.label().to_string(), detail, None)
    } else if m.needs_pair {
        let pair = Button::new("Pair", Kind::Danger, Hit::Pair(i));
        let detail = "tizenctl has no token for it, or the monitor rejected it.";
        (glyph::ERROR, format!("{} needs pairing", m.name), detail, Some(pair))
    } else if m.standby() {
        let detail = if m.is_tizen() {
            "It is in standby. Its settings can be changed once it is on."
        } else {
            "Its settings can be changed once it is on. Some monitors only come back on with their power button."
        };
        (glyph::POWER, format!("{} is turned off", m.name), detail, turn_on().filter(|_| m.has(Choice::Power)))
    } else if m.is_tizen() {
        let detail = "It is turned off or out of reach. Its settings come back when it does.";
        (glyph::MONITOR, format!("{} is offline", m.name), detail, turn_on())
    } else {
        let detail = "It is turned off, or DDC/CI is off in its menu. Its settings come back when it answers.";
        (glyph::MONITOR, format!("{} is offline", m.name), detail, None)
    };
    let problem = m.problem(POWER);
    ui.notice(&Notice {
        icon,
        title,
        detail: Some(problem.unwrap_or(detail).to_string()).filter(|d| !d.is_empty()),
        tone: if m.needs_pair || problem.is_some() { Tone::Error } else { Tone::Neutral },
        progress: None,
        button,
    });
    true
}

fn slider_row(i: usize, m: &MonState, s: Setting) -> Row<'static> {
    let v = m.values.get(&s).copied();
    let slider = Slider {
        value: v,
        range: m.range(s),
        enabled: v.is_some(),
        knob: Knob::Level { mon: i, setting: s },
        size: Size::Xs,
        synced: false,
        icon: None,
    };
    // Over DDC/CI, "colour" and "tint" are saturation and hue.
    let label = match (m.is_tizen(), s) {
        (false, Setting::Color) => "Saturation",
        (false, Setting::Tint) => "Hue",
        _ => s.label(),
    };
    Row::new(label)
        .problem(m.problem(Field::Level(s)))
        .trailing(Trailing::Value(v.map(|v| v.to_string()).unwrap_or_default()))
        .below(Below::Slider(slider))
}

fn mute_row(i: usize, m: &MonState) -> Row<'static> {
    Row::new("Mute")
        .problem(m.problem(Field::Choice(Choice::Mute)))
        .trailing(Trailing::Switch(m.mute == Some(true)))
        .hit(Hit::Act(Action::MuteToggle(i)))
}

fn picture_section(app: &App, ui: &mut Ui, i: usize) {
    let mons = app.mons.borrow();
    let m = &mons[i];
    if unusable_notice(ui, i, m) {
        return;
    }
    if !m.is_tizen() {
        return ddc_picture(ui, i, m);
    }
    let rows: Vec<Row> = PICTURE.iter().map(|&s| slider_row(i, m, s)).collect();
    ui.group(&rows);
    ui.subheader("Sound");
    ui.group(&[slider_row(i, m, Setting::Volume), mute_row(i, m)]);
}

/// A DDC/CI monitor's picture tab: the levels it has, its colour gains and black
/// levels, and sound.
fn ddc_picture(ui: &mut Ui, i: usize, m: &MonState) {
    let has = |s: &Setting| m.settings.contains(s);
    let picture: Vec<Row> = PICTURE.iter().filter(|s| has(s)).map(|&s| slider_row(i, m, s)).collect();
    let colour: Vec<Row> = COLOUR.iter().filter(|s| has(s)).map(|&s| slider_row(i, m, s)).collect();
    let mut sound: Vec<Row> = has(&Setting::Volume).then(|| slider_row(i, m, Setting::Volume)).into_iter().collect();
    if m.has(Choice::Mute) {
        sound.push(mute_row(i, m));
    }
    if picture.is_empty() && colour.is_empty() && sound.is_empty() {
        ui.caption("Brightness is all it offers");
        return;
    }
    let mut first = true;
    for (title, rows) in [("Picture", picture), ("Colour", colour), ("Sound", sound)] {
        if rows.is_empty() {
            continue;
        }
        if !first {
            ui.subheader(title);
        }
        first = false;
        ui.group(&rows);
    }
}

fn modes_section(app: &App, ui: &mut Ui, i: usize) {
    let mons = app.mons.borrow();
    let m = &mons[i];
    if unusable_notice(ui, i, m) {
        return;
    }
    // Over DDC/CI: colour presets and display modes, only the lists it has.
    let titles = if !m.is_tizen() {
        [(Choice::ColorTone, "Colour preset"), (Choice::PictureMode, "Display mode"), (Choice::Input, "Input")]
    } else {
        [(Choice::PictureMode, "Picture mode"), (Choice::ColorTone, "Colour tone"), (Choice::Input, "Input")]
    };
    let lists: Vec<(Choice, &str, Vec<_>)> = titles
        .into_iter()
        .map(|(c, title)| (c, title, app.choices(i, c)))
        .filter(|(_, _, items)| m.is_tizen() || !items.is_empty())
        .collect();
    if lists.is_empty() {
        ui.caption("It has no modes or inputs to choose from");
        return;
    }
    let rows: Vec<Row> = lists
        .iter()
        .map(|(c, title, items)| {
            let chips = items
                .iter()
                .enumerate()
                .map(|(k, it)| Opt::new(&it.label, it.current, Hit::Act(Action::Choose(i, *c, k))))
                .collect();
            let note = match c {
                Choice::Input if items.len() > 1 => "Another input takes the PC off this screen".to_string(),
                _ if !m.is_tizen() => String::new(),
                Choice::PictureMode if items.len() <= 1 => "Other modes are locked (is Game Mode on?)".to_string(),
                Choice::ColorTone if !items.iter().any(|it| it.current) => m
                    .color_tone
                    .as_deref()
                    .map(|cur| format!("Now {} (set on the monitor)", display_choice(*c, cur)))
                    .unwrap_or_default(),
                _ => String::new(),
            };
            Row::new(*title).sub(note).problem(m.problem(Field::Choice(*c))).below(Below::Chips(chips))
        })
        .collect();
    ui.group(&rows);
}

fn power_section(app: &App, ui: &mut Ui, i: usize) {
    let mons = app.mons.borrow();
    let m = &mons[i];
    if !m.is_tizen() {
        return ddc_power(ui, i, m);
    }
    let state = match (m.doing(), m.online, m.power.as_deref()) {
        (Some(doing), ..) => doing.label(),
        (_, Some(false), _) => "Off or out of reach",
        (_, _, Some("powerOn")) => "On",
        (_, _, Some("powerOff")) => "Off",
        (_, _, Some(other)) => other,
        _ => "Unknown",
    };
    let idle = m.doing().is_none();
    let on = m.power.as_deref() == Some("powerOn") && m.online != Some(false);
    ui.group(&[Row::new("Power")
        .icon(glyph::POWER)
        .problem(m.problem(POWER))
        .trailing(Trailing::Value(state.into()))
        .below(Below::Buttons(vec![
            Button::new("Turn on", Kind::Tonal, Hit::Act(Action::PowerOn(i))).enabled(!on && idle && !m.needs_pair),
            Button::new("Turn off", Kind::Tonal, Hit::Act(Action::PowerOff(i))).enabled(m.usable()),
            Button::new("Restart", Kind::Outlined, Hit::Act(Action::Reboot(i))).enabled(m.usable()),
        ]))]);
    ui.group(&[Row::new("Pair again")
        .sub("Only if it stopped accepting tizenctl. Other apps paired with this monitor get signed out.")
        .trailing(Trailing::Launch)
        .hit(Hit::Pair(i))]);
}

/// On and off over DDC/CI, when the monitor has them. No restart, no pairing.
fn ddc_power(ui: &mut Ui, i: usize, m: &MonState) {
    if !m.has(Choice::Power) {
        ui.caption("It can't be turned on or off from here");
        return;
    }
    let state = match (m.doing(), m.online, m.power.as_deref()) {
        (Some(doing), ..) => doing.label(),
        (_, Some(false), _) => "Not answering",
        (_, _, Some("powerOn")) => "On",
        (_, _, Some("powerOff")) => "Off",
        (_, _, Some("standby" | "suspend")) => "Standby",
        _ => "Unknown",
    };
    let on = m.power.as_deref() == Some("powerOn") && m.online != Some(false);
    ui.group(&[Row::new("Power")
        .icon(glyph::POWER)
        .problem(m.problem(POWER))
        .trailing(Trailing::Value(state.into()))
        .below(Below::Buttons(vec![
            Button::new("Turn on", Kind::Tonal, Hit::Act(Action::PowerOn(i))).enabled(!on && m.doing().is_none()),
            Button::new("Turn off", Kind::Tonal, Hit::Act(Action::PowerOff(i))).enabled(m.usable()),
        ]))]);
    ui.note("Some monitors only come back on with their own power button.");
}

// ---------- settings ----------

fn settings_page(app: &App, ui: &mut Ui) {
    let cfg = app.cfg.borrow().clone();
    let monitors = app.mons.borrow().len();

    ui.subheader("General");
    let has_schedule = !cfg.schedule.entries.is_empty();
    let schedule_on = cfg.schedule.enabled && has_schedule;
    let mut rows = vec![
        Row::new("Start with Windows")
            .trailing(Trailing::Switch(autostart::get().is_some()))
            .hit(Hit::Act(Action::Autostart)),
        Row::new("Brightness hotkeys")
            .sub(hotkeys(app).unwrap_or_else(|| "None. Set them in the settings file.".into()))
            .problem(app.hotkey_problem.borrow().as_deref())
            .trailing(Trailing::Launch)
            .hit(Hit::Act(Action::OpenConfig)),
        if has_schedule {
            Row::new("Schedule")
                .sub(app.schedule_status().unwrap_or_default())
                .trailing(Trailing::Switch(schedule_on))
                .hit(Hit::Act(Action::ToggleSchedule))
        } else {
            Row::new("Schedule")
                .sub("None. Add times and levels in the settings file.")
                .trailing(Trailing::Launch)
                .hit(Hit::Act(Action::OpenConfig))
        },
    ];
    if schedule_on {
        rows.push(if app.schedule_paused() {
            Row::new("Resume the schedule").icon(glyph::PLAY).hit(Hit::Act(Action::ResumeSchedule))
        } else {
            Row::new("Pause until the next change").icon(glyph::PAUSE).hit(Hit::Act(Action::PauseSchedule))
        });
    }
    ui.group(&rows);

    ui.subheader("Appearance");
    let (own, hue) = (cfg.general.hue, app.hue());
    let name = match own {
        None => "From Windows",
        Some(h) => COLOURS.iter().find(|c| c.1 == h).map_or("Custom", |c| c.0),
    };
    let dark = ui.t.dark;
    let swatches =
        COLOURS.map(|(_, h)| Swatch { color: tint(h, dark), selected: own == Some(h), hit: Hit::Act(Action::Hue(h)) });
    let slider = Slider {
        value: Some(hue.into()),
        range: HUES,
        enabled: true,
        knob: Knob::Hue,
        size: Size::Xs,
        synced: false,
        icon: None,
    };
    ui.group(&[
        Row::new("Use the Windows accent colour")
            .trailing(Trailing::Switch(own.is_none()))
            .hit(Hit::Act(Action::ToggleAccent)),
        Row::new("Colour").trailing(Trailing::Value(name.into())).below(Below::Swatches(swatches.to_vec())),
        Row::new("Hue").trailing(Trailing::Value(format!("{hue}°"))).below(Below::Slider(slider)),
    ]);

    ui.subheader("Power");
    let follow = cfg.general.follow_power;
    let opt = |label, v| Opt::new(label, follow == v, Hit::Act(Action::Follow(v)));
    let mut rows = vec![Row::new("Turn monitors off and on with the PC").below(Below::Segments(vec![
        opt("Never", FollowPower::Off),
        opt("Sleep", FollowPower::Sleep),
        opt("Sleep and display", FollowPower::Display),
    ]))];
    if monitors > 1 {
        let doing = app.mons.borrow().iter().find_map(|m| m.doing());
        rows.push(Row::new("All monitors").sub(doing.map_or("", |d| d.label())).below(Below::Buttons(vec![
            Button::new("Turn on", Kind::Tonal, Hit::Act(Action::AllOn)),
            Button::new("Turn off", Kind::Tonal, Hit::Act(Action::AllOff)),
        ])));
    }
    ui.group(&rows);

    ui.subheader("Updates");
    let ch = cfg.general.update_channel;
    ui.group(&[
        Row::new("Check automatically")
            .sub("Twice a day, from GitHub")
            .trailing(Trailing::Switch(cfg.general.check_updates))
            .hit(Hit::Act(Action::ToggleCheckUpdates)),
        Row::new("Release channel")
            .sub(match ch {
                Channel::Stable => "Finished releases only",
                Channel::Beta => "Pre-releases too: new features sooner, less tested",
            })
            .below(Below::Segments(vec![
                Opt::new("Stable", ch == Channel::Stable, Hit::Act(Action::Channel(Channel::Stable))),
                Opt::new("Beta", ch == Channel::Beta, Hit::Act(Action::Channel(Channel::Beta))),
            ])),
        update_row(app),
    ]);

    ui.subheader("Monitors");
    let read = match app.read_at() {
        _ if app.reading() => Trailing::Value("Reading…".into()),
        Some(t) => Trailing::Value(t.format("%H:%M:%S").to_string()),
        None => Trailing::None,
    };
    ui.group(&[
        Row::new("Find and pair Samsung monitors")
            .sub("Opens a console window. DDC/CI monitors and laptop screens are found by themselves.")
            .trailing(Trailing::Launch)
            .hit(Hit::Setup),
        Row::new("Refresh")
            .sub("Read every monitor again, and look for new DDC/CI ones")
            .trailing(read)
            .hit(Hit::Act(Action::Refresh)),
    ]);

    ui.subheader("More");
    ui.group(&[
        Row::new("Edit the settings file")
            .sub("Hotkeys, schedule and monitors")
            .trailing(Trailing::Launch)
            .hit(Hit::Act(Action::OpenConfig)),
        Row::new("Open the log").trailing(Trailing::Launch).hit(Hit::Act(Action::OpenLog)),
        Row::new("About tizenctl").trailing(Trailing::Chevron).hit(Hit::Page(Page::About)),
    ]);
}

// ---------- about ----------

fn about_page(app: &App, ui: &mut Ui) {
    let channel = match app.cfg.borrow().general.update_channel {
        Channel::Stable => "Stable",
        Channel::Beta => "Beta",
    };
    ui.hero(
        glyph::SUN,
        "tizenctl",
        &format!(
            "Version {VERSION} · {channel} channel\nReal brightness control for Samsung Tizen and DDC/CI monitors, and laptop screens."
        ),
    );
    let icon = if app.updater.available().is_some() { glyph::DOWNLOAD } else { glyph::CHECK_CIRCLE };
    ui.group(&[
        update_row(app).icon(icon),
        Row::new("Release notes").icon(glyph::DOCUMENT).trailing(Trailing::Launch).hit(Hit::Act(Action::ReleaseNotes)),
        Row::new("Source code")
            .sub(update::PROJECT_PAGE.trim_start_matches("https://"))
            .icon(glyph::CODE)
            .trailing(Trailing::Launch)
            .hit(Hit::Act(Action::Website)),
    ]);
    ui.caption("MIT licence");
}
