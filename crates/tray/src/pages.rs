//! The panel's pages, built from `ui.rs` widgets: the brightness sliders, a page
//! per monitor, Settings and About.

use tizen_core::probe::display_choice;
use tizen_core::{autostart, update, Channel, Choice, FollowPower, Setting};

use crate::app::{Action, App, Kind as MonKind, MonState};
use crate::flyout::{Flyout, Hit, Page, Section};
use crate::ui::{glyph, Below, Button, Kind, Notice, Opt, Row, Size, Slider, Tone, Trailing, Ui};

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
    update_notice(app, ui);
    match page {
        Page::Main => main_page(app, ui),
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

/// The update card ("Update and restart", progress, the outcome of a check).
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
        let mut rows: Vec<Row> = mons.iter().enumerate().map(|(i, m)| brightness_row(i, m)).collect();
        if mons.len() > 1 {
            rows.push(
                Row::new("Sync brightness")
                    .icon(glyph::LINK)
                    .sub("Moving one moves them all")
                    .trailing(Trailing::Switch(app.cfg.borrow().general.link))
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

/// A monitor's name, value and brightness slider. The name leads to its page.
fn brightness_row(i: usize, m: &MonState) -> Row<'static> {
    let value = m.values.get(&Setting::Backlight).copied();
    let slider = Slider {
        value,
        range: m.range(Setting::Backlight),
        enabled: m.usable() && value.is_some(),
        mon: i,
        setting: Setting::Backlight,
        size: Size::M,
        icon: Some(glyph::SUN),
    };
    let row = Row::new(m.name.clone()).title().below(Below::Slider(slider));
    if m.kind == MonKind::Panel {
        // Brightness is all it has, so there is no page behind it.
        return if m.online == Some(false) {
            row.trailing(Trailing::Value("Offline".into())).sub("Windows can't read its brightness")
        } else {
            row.trailing(Trailing::Value(value.map_or_else(|| "…".into(), |v| v.to_string())))
        };
    }
    let row = row.hit(Hit::Page(Page::Monitor(i)));
    if m.needs_pair {
        row.trailing(Trailing::Button(Button::new("Pair", Kind::Tonal, Hit::Pair(i)))).sub("Needs pairing").error()
    } else if m.online == Some(false) && !m.is_tizen() {
        row.trailing(Trailing::Next("Offline".into())).sub("Not answering over DDC/CI")
    } else if m.online == Some(false) {
        row.trailing(Trailing::Next("Offline".into())).sub("Turned off or out of reach")
    } else if m.standby() {
        row.trailing(Trailing::Next("Off".into())).sub("In standby")
    } else {
        let row = row.trailing(Trailing::Next(value.map_or_else(|| "…".into(), |v| v.to_string())));
        match (&m.error, m.energy_saving.as_deref()) {
            (Some(e), _) => row.sub(e.clone()).error(),
            (None, Some("On")) => row.sub("Energy Saving Solution is on, so brightness is locked").error(),
            _ => row,
        }
    }
}

/// Schedule or hotkey status, and this build's version.
fn footer(app: &App, ui: &mut Ui) {
    let (status, error) = match app.hotkey_problem.borrow().clone() {
        Some(pr) => (format!("Hotkey problem: {pr}"), true),
        None => (
            app.schedule_status().unwrap_or_else(|| {
                let cfg = app.cfg.borrow();
                let (up, down) = (cfg.general.hotkey_up.trim(), cfg.general.hotkey_down.trim());
                match (up.is_empty(), down.is_empty()) {
                    (true, true) => "Hotkeys off".to_string(),
                    (false, true) => format!("Hotkey: {up}"),
                    (true, false) => format!("Hotkey: {down}"),
                    (false, false) => format!("Hotkeys: {up} / {down}"),
                }
            }),
            false,
        ),
    };
    ui.footer(&status, error, &format!("v{VERSION}"));
}

// ---------- a monitor's page ----------

/// Why a monitor's settings can't be changed right now.
fn unusable_notice(ui: &mut Ui, i: usize, m: &MonState) {
    if m.needs_pair {
        ui.notice(&Notice {
            icon: glyph::ERROR,
            title: format!("{} needs pairing", m.name),
            detail: Some("tizenctl has no token for it, or the monitor rejected it.".into()),
            tone: Tone::Error,
            progress: None,
            button: Some(Button::new("Pair", Kind::Danger, Hit::Pair(i))),
        });
    } else if m.online == Some(false) {
        let detail = if !m.is_tizen() {
            "It is turned off, or DDC/CI is off in its menu. Its settings come back when it answers."
        } else {
            "It is turned off or out of reach. Its settings come back when it does."
        };
        ui.notice(&Notice {
            icon: glyph::MONITOR,
            title: format!("{} is offline", m.name),
            detail: Some(detail.into()),
            tone: Tone::Neutral,
            progress: None,
            button: None,
        });
    } else if m.standby() {
        let detail = if !m.is_tizen() {
            "Its settings can be changed once it is on. Some monitors only come back on with their power button."
        } else {
            "It is in standby. Its settings can be changed once it is on."
        };
        ui.notice(&Notice {
            icon: glyph::POWER,
            title: format!("{} is turned off", m.name),
            detail: Some(detail.into()),
            tone: Tone::Neutral,
            progress: None,
            button: Some(Button::new("Turn on", Kind::Filled, Hit::Act(Action::PowerOn(i)))),
        });
    }
}

fn slider_row(i: usize, m: &MonState, s: Setting) -> Row<'static> {
    let v = m.values.get(&s).copied();
    let slider = Slider {
        value: v,
        range: m.range(s),
        enabled: m.usable() && v.is_some(),
        mon: i,
        setting: s,
        size: Size::Xs,
        icon: None,
    };
    // Over DDC/CI, "colour" and "tint" are saturation and hue.
    let label = match (m.is_tizen(), s) {
        (false, Setting::Color) => "Saturation",
        (false, Setting::Tint) => "Hue",
        _ => s.label(),
    };
    Row::new(label)
        .trailing(Trailing::Value(v.map(|v| v.to_string()).unwrap_or_default()))
        .below(Below::Slider(slider))
        .enabled(m.usable())
}

fn picture_section(app: &App, ui: &mut Ui, i: usize) {
    let mons = app.mons.borrow();
    let m = &mons[i];
    unusable_notice(ui, i, m);
    if !m.is_tizen() {
        return ddc_picture(ui, i, m);
    }
    let rows: Vec<Row> = PICTURE.iter().map(|&s| slider_row(i, m, s)).collect();
    ui.group(&rows);
    ui.subheader("Sound");
    ui.group(&[
        slider_row(i, m, Setting::Volume),
        Row::new("Mute")
            .trailing(Trailing::Switch(m.mute == Some(true)))
            .enabled(m.usable())
            .hit(Hit::Act(Action::MuteToggle(i))),
    ]);
}

/// A DDC/CI monitor's picture tab: the levels it has, its colour gains and black
/// levels, and sound.
fn ddc_picture(ui: &mut Ui, i: usize, m: &MonState) {
    let has = |s: &Setting| m.settings.contains(s);
    let picture: Vec<Row> = PICTURE.iter().filter(|s| has(s)).map(|&s| slider_row(i, m, s)).collect();
    let colour: Vec<Row> = COLOUR.iter().filter(|s| has(s)).map(|&s| slider_row(i, m, s)).collect();
    let mut sound: Vec<Row> = has(&Setting::Volume).then(|| slider_row(i, m, Setting::Volume)).into_iter().collect();
    if m.has(Choice::Mute) {
        sound.push(
            Row::new("Mute")
                .trailing(Trailing::Switch(m.mute == Some(true)))
                .enabled(m.usable())
                .hit(Hit::Act(Action::MuteToggle(i))),
        );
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
    unusable_notice(ui, i, m);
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
                .map(|(k, it)| Opt::new(&it.label, it.current, Hit::Act(Action::Choose(i, *c, k))).enabled(m.usable()))
                .collect();
            let note = match c {
                _ if !m.is_tizen() => String::new(),
                Choice::PictureMode if items.len() <= 1 => "Other modes are locked (is Game Mode on?)".to_string(),
                Choice::ColorTone if !items.iter().any(|it| it.current) => m
                    .color_tone
                    .as_deref()
                    .map(|cur| format!("Now {} (set on the monitor)", display_choice(*c, cur)))
                    .unwrap_or_default(),
                _ => String::new(),
            };
            Row::new(*title).sub(note).below(Below::Chips(chips)).enabled(m.usable())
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
    let state = match (m.online, m.power.as_deref()) {
        (Some(false), _) => "Off or out of reach",
        (_, Some("powerOn")) => "On",
        (_, Some("powerOff")) => "Off",
        (_, Some(other)) => other,
        _ => "Unknown",
    };
    let on = m.power.as_deref() == Some("powerOn") && m.online != Some(false);
    ui.group(&[Row::new("Power").icon(glyph::POWER).trailing(Trailing::Value(state.into())).below(Below::Buttons(
        vec![
            Button::new("Turn on", Kind::Tonal, Hit::Act(Action::PowerOn(i))).enabled(!on && !m.needs_pair),
            Button::new("Turn off", Kind::Tonal, Hit::Act(Action::PowerOff(i))).enabled(m.usable()),
            Button::new("Restart", Kind::Outlined, Hit::Act(Action::Reboot(i))).enabled(m.usable()),
        ],
    ))]);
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
    let state = match (m.online, m.power.as_deref()) {
        (Some(false), _) => "Not answering",
        (_, Some("powerOn")) => "On",
        (_, Some("powerOff")) => "Off",
        (_, Some("standby" | "suspend")) => "Standby",
        _ => "Unknown",
    };
    let on = m.power.as_deref() == Some("powerOn") && m.online != Some(false);
    ui.group(&[Row::new("Power")
        .icon(glyph::POWER)
        .sub("Some monitors only come back on with their own power button")
        .trailing(Trailing::Value(state.into()))
        .below(Below::Buttons(vec![
            Button::new("Turn on", Kind::Tonal, Hit::Act(Action::PowerOn(i))).enabled(!on),
            Button::new("Turn off", Kind::Tonal, Hit::Act(Action::PowerOff(i))).enabled(m.usable()),
        ]))]);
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
        Row::new("Schedule")
            .sub(if has_schedule {
                app.schedule_status().unwrap_or_default()
            } else {
                "Add entries in the settings file to use it".into()
            })
            .trailing(Trailing::Switch(schedule_on))
            .enabled(has_schedule)
            .hit(Hit::Act(Action::ToggleSchedule)),
    ];
    if schedule_on {
        rows.push(if app.schedule_paused() {
            Row::new("Resume the schedule").icon(glyph::PLAY).hit(Hit::Act(Action::ResumeSchedule))
        } else {
            Row::new("Pause until the next change").icon(glyph::PAUSE).hit(Hit::Act(Action::PauseSchedule))
        });
    }
    ui.group(&rows);

    ui.subheader("Power");
    let follow = cfg.general.follow_power;
    let opt = |label, v| Opt::new(label, follow == v, Hit::Act(Action::Follow(v)));
    let mut rows = vec![Row::new("Turn monitors off and on with the PC").below(Below::Segments(vec![
        opt("Never", FollowPower::Off),
        opt("Sleep", FollowPower::Sleep),
        opt("Sleep and display", FollowPower::Display),
    ]))];
    if monitors > 1 {
        rows.push(Row::new("All monitors").below(Below::Buttons(vec![
            Button::new("Turn on", Kind::Tonal, Hit::Act(Action::AllOn)),
            Button::new("Turn off", Kind::Tonal, Hit::Act(Action::AllOff)),
        ])));
    }
    ui.group(&rows);

    ui.subheader("Updates");
    let ch = cfg.general.update_channel;
    let (status, detail) = app.updater.status();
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
        Row::new(status).sub(detail.unwrap_or_default()).trailing(Trailing::Button(
            Button::new("Check now", Kind::Tonal, Hit::Act(Action::CheckUpdates)).enabled(!app.updater.busy()),
        )),
    ]);

    ui.subheader("Monitors");
    ui.group(&[
        Row::new("Find and pair Samsung monitors")
            .sub("Opens a console window. DDC/CI monitors and laptop screens are found by themselves.")
            .trailing(Trailing::Launch)
            .hit(Hit::Setup),
        Row::new("Refresh")
            .sub("Read every monitor's settings again")
            .enabled(monitors > 0)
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
    let (status, detail) = app.updater.status();
    let icon = if app.updater.available().is_some() { glyph::DOWNLOAD } else { glyph::CHECK_CIRCLE };
    ui.group(&[
        Row::new(status).sub(detail.unwrap_or_default()).icon(icon).trailing(Trailing::Button(
            Button::new("Check now", Kind::Tonal, Hit::Act(Action::CheckUpdates)).enabled(!app.updater.busy()),
        )),
        Row::new("Release notes").icon(glyph::DOCUMENT).trailing(Trailing::Launch).hit(Hit::Act(Action::ReleaseNotes)),
        Row::new("Source code")
            .sub(update::PROJECT_PAGE.trim_start_matches("https://"))
            .icon(glyph::CODE)
            .trailing(Trailing::Launch)
            .hit(Hit::Act(Action::Website)),
    ]);
    ui.caption("MIT licence");
}
