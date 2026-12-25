//! Update checks and "Update and restart" for the tray app (`tizen_core::update`
//! does the work).
//!
//! With `check_updates` on, the first check runs a minute after start and then
//! twice a day. A newer release shows a notification once, an "Update and
//! restart" item at the top of the menu and a banner in the panel. "Check for
//! updates now" opens the panel, whose banner shows the outcome.

use std::cell::{Cell, RefCell};
use std::time::{Duration, SystemTime};

use tizen_core::update::{self, Prepared, Release, Version};
use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

use crate::app::{App, BalloonAction};
use crate::bus;
use crate::ui::glyph;

/// The update timer first fires this long after start, then every `TICK_MS`.
pub const FIRST_TICK_MS: u32 = 60_000;
pub const TICK_MS: u32 = 60 * 60_000;
/// Time between automatic checks.
const EVERY: Duration = Duration::from_secs(12 * 3600);

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Phase {
    #[default]
    Idle,
    Checking,
    Downloading(u8),
    Installing,
}

/// Results from the background thread, sent to the app through [`bus`].
pub enum Event {
    Checked { result: Result<Release, String>, manual: bool },
    Progress(u8),
    Installing,
    InstallerExited(Option<i32>),
    Replaced,
    Failed(String),
}

/// The panel's update banner.
pub struct Banner {
    pub icon: &'static str,
    pub text: String,
    /// A second, smaller line.
    pub detail: Option<String>,
    pub button: Option<&'static str>,
    pub error: bool,
    /// Download progress in percent.
    pub progress: Option<u8>,
}

/// The outcome of a check from the menu, shown in the panel until it closes:
/// Windows can hide the notification (Do not disturb, notification settings).
#[derive(Clone)]
enum Note {
    UpToDate,
    CheckFailed(String),
}

#[derive(Default)]
pub struct Updater {
    phase: Cell<Phase>,
    /// The running check was started from the menu.
    manual: Cell<bool>,
    /// The latest release, when it is newer than this build.
    available: RefCell<Option<Release>>,
    last_check: Cell<Option<SystemTime>>,
    notified: Cell<Option<Version>>,
    failed: Cell<bool>,
    note: RefCell<Option<Note>>,
    /// The release channel changed during a check or an update: what that finds is
    /// for the old one, so look again once it is over.
    recheck: Cell<bool>,
}

impl Updater {
    pub fn available(&self) -> Option<Version> {
        self.available.borrow().as_ref().map(|r| r.version)
    }

    pub fn busy(&self) -> bool {
        self.phase.get() != Phase::Idle
    }

    /// The new release's page, or the list of releases.
    pub fn page(&self) -> String {
        self.available.borrow().as_ref().map(|r| r.page.clone()).unwrap_or_else(|| update::RELEASES_PAGE.into())
    }

    /// From the timer: checks when automatic checks are on and one is due.
    pub fn tick(&self, app: &App) {
        if !app.cfg.borrow().general.check_updates || self.busy() {
            return;
        }
        let due = self.last_check.get().is_none_or(|t| t.elapsed().map_or(true, |e| e >= EVERY));
        if due {
            self.check(app, false);
        }
    }

    /// Looks for a new release in the background. A manual check always reports
    /// back: in the panel, or with a notification when the panel is closed.
    pub fn check(&self, app: &App, manual: bool) {
        if self.busy() {
            return;
        }
        self.phase.set(Phase::Checking);
        self.manual.set(manual);
        if manual {
            *self.note.borrow_mut() = None;
        }
        let channel = app.cfg.borrow().general.update_channel;
        std::thread::spawn(move || {
            let result = update::latest(channel).map_err(|e| e.to_string());
            post(Event::Checked { result, manual });
        });
    }

    /// The release channel changed: forget what the old one offered and look again.
    /// An update already under way carries on.
    pub fn channel_changed(&self, app: &App) {
        if self.busy() {
            self.recheck.set(true);
            if self.phase.get() == Phase::Checking {
                self.forget();
                // The check it turns into was asked for: show it.
                self.manual.set(true);
            }
            return;
        }
        self.forget();
        self.check(app, true);
    }

    fn forget(&self) {
        *self.available.borrow_mut() = None;
        self.failed.set(false);
    }

    /// Checks the new channel, if it changed while the updater was busy.
    fn recheck(&self, app: &App) -> bool {
        let due = self.recheck.replace(false);
        if due {
            log!("the release channel changed meanwhile: checking again");
            self.forget();
            self.check(app, true);
        }
        due
    }

    /// "Update and restart": download, verify, install over this copy, restart.
    pub fn start(&self, app: &App) {
        let Some(release) = self.available.borrow().clone() else { return };
        if self.busy() {
            return;
        }
        log!("updating to {}", release.version);
        self.failed.set(false);
        self.phase.set(Phase::Downloading(0));
        app.flyout.refit();
        std::thread::spawn(move || {
            let mut shown = 0u8;
            let mut progress = |done: u64, total: u64| {
                let pct = done.saturating_mul(100).checked_div(total).unwrap_or(0).min(100) as u8;
                if pct != shown {
                    shown = pct;
                    post(Event::Progress(pct));
                }
            };
            let prepared = update::install_kind().and_then(|kind| update::prepare(&release, &kind, &mut progress));
            match prepared {
                Err(e) => post(Event::Failed(e.to_string())),
                Ok(Prepared::Installer { setup, all_users }) => match update::run_installer(&setup, all_users) {
                    Err(e) => post(Event::Failed(e.to_string())),
                    Ok(mut setup) => {
                        post(Event::Installing);
                        // A successful install closes this app before the setup
                        // program exits, so this only arrives when it didn't.
                        let code = setup.wait().ok().and_then(|s| s.code());
                        post(Event::InstallerExited(code));
                    }
                },
                Ok(Prepared::Portable { files, .. }) => match update::swap(&files) {
                    Ok(()) => post(Event::Replaced),
                    Err(e) => post(Event::Failed(e.to_string())),
                },
            }
        });
    }

    pub fn on_event(&self, app: &App, ev: Event) {
        let current = Version::current();
        if matches!(ev, Event::Checked { .. }) {
            self.phase.set(Phase::Idle);
            if self.recheck(app) {
                app.flyout.refit();
                return;
            }
        }
        match ev {
            Event::Checked { result: Ok(release), manual } => {
                self.last_check.set(Some(SystemTime::now()));
                self.failed.set(false);
                let v = release.version;
                if release.is_newer() {
                    log!("update check: {v} is available (this is {current})");
                    *self.available.borrow_mut() = Some(release);
                    if manual || self.notified.get() != Some(v) {
                        self.notified.set(Some(v));
                        app.notify(
                            &format!("tizenctl {v} is available"),
                            &format!("You have {current}. Click here, then choose Update and restart."),
                            false,
                            BalloonAction::Update,
                        );
                    }
                } else {
                    log!("update check: up to date ({current}; latest release {v})");
                    *self.available.borrow_mut() = None;
                    if manual {
                        *self.note.borrow_mut() = Some(Note::UpToDate);
                        if !app.flyout.is_visible() {
                            app.notify(
                                "tizenctl is up to date",
                                &format!("You have the latest version, {current}."),
                                false,
                                BalloonAction::None,
                            );
                        }
                    }
                }
            }
            Event::Checked { result: Err(e), manual } => {
                // Not counted as a check: the next hourly tick tries again.
                log!("update check failed: {e}");
                if manual {
                    *self.note.borrow_mut() = Some(Note::CheckFailed(e.clone()));
                    if !app.flyout.is_visible() {
                        app.notify("Couldn't check for updates", &e, true, BalloonAction::None);
                    }
                }
            }
            Event::Progress(p) => {
                if matches!(self.phase.get(), Phase::Downloading(_)) {
                    self.phase.set(Phase::Downloading(p));
                }
            }
            Event::Installing => {
                log!("update: installer started");
                self.phase.set(Phase::Installing);
            }
            Event::InstallerExited(Some(0)) => {
                // Installed, but this app wasn't closed (e.g. the installer didn't find it).
                log!("update: installer finished; restarting");
                self.restart(app);
            }
            Event::InstallerExited(code) => self.fail(
                app,
                match code {
                    Some(2) | Some(5) => "The update was cancelled.".to_string(),
                    Some(c) => format!(
                        "The installer stopped (exit code {c}). Its log is %LOCALAPPDATA%\\tizenctl\\updates\\setup.log."
                    ),
                    None => "The installer stopped.".to_string(),
                },
            ),
            Event::Replaced => {
                log!("update: files replaced; restarting");
                self.restart(app);
            }
            Event::Failed(e) => self.fail(app, e),
        }
        app.flyout.refit();
    }

    fn fail(&self, app: &App, e: String) {
        log!("update failed: {e}");
        self.phase.set(Phase::Idle);
        self.failed.set(true);
        app.notify("Update failed", &e, true, BalloonAction::None);
        self.recheck(app);
    }

    /// Starts this program's exe again (just replaced) and quits. The new instance
    /// waits for this one to exit before it takes over (`--wait-pid` in main.rs).
    pub fn restart(&self, app: &App) {
        let started = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe).arg("--wait-pid").arg(std::process::id().to_string()).spawn()
        });
        match started {
            Ok(_) => unsafe {
                let _ = DestroyWindow(app.hwnd);
            },
            Err(e) => {
                log!("restart failed: {e}");
                self.phase.set(Phase::Idle);
                app.notify("Restart tizenctl to finish the update", &e.to_string(), true, BalloonAction::None);
            }
        }
    }

    /// The panel closed: forget the outcome of a manual check.
    pub fn dismiss(&self) {
        *self.note.borrow_mut() = None;
    }

    pub fn banner(&self) -> Option<Banner> {
        let banner = |icon, text: String, detail, button, error| {
            Some(Banner { icon, text, detail, button, error, progress: None })
        };
        match self.phase.get() {
            Phase::Downloading(p) => Some(Banner {
                progress: Some(p),
                ..banner(glyph::DOWNLOAD, format!("Downloading the update… {p}%"), None, None, false)?
            }),
            Phase::Installing => banner(glyph::DOWNLOAD, "Installing the update…".into(), None, None, false),
            Phase::Checking if self.manual.get() => {
                banner(glyph::SYNC, "Checking for updates…".into(), None, None, false)
            }
            Phase::Idle | Phase::Checking => match (self.available(), self.note.borrow().clone()) {
                (Some(v), _) if self.failed.get() => {
                    banner(glyph::ERROR, format!("Updating to {v} failed"), None, Some("Try again"), true)
                }
                (Some(v), _) => banner(
                    glyph::DOWNLOAD,
                    format!("tizenctl {v} is available"),
                    None,
                    Some("Update and restart"),
                    false,
                ),
                (None, Some(Note::UpToDate)) => {
                    banner(glyph::CHECK, format!("tizenctl {} is up to date", Version::current()), None, None, false)
                }
                (None, Some(Note::CheckFailed(e))) => {
                    banner(glyph::ERROR, "Couldn't check for updates".into(), Some(e), Some("Try again"), true)
                }
                (None, None) => None,
            },
        }
    }

    /// The banner's button: install the new release, or check again.
    pub fn on_banner_click(&self, app: &App) {
        if self.available().is_some() {
            self.start(app);
        } else {
            self.check(app, true);
        }
        app.flyout.refit();
    }

    /// The state of updates for a list row: a headline and a second line.
    pub fn status(&self) -> (String, Option<String>) {
        let checked = self.last_check.get().map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%H:%M"));
        match (self.phase.get(), self.available()) {
            (Phase::Checking, _) => ("Checking for updates…".into(), None),
            (Phase::Downloading(p), _) => (format!("Downloading the update… {p}%"), None),
            (Phase::Installing, _) => ("Installing the update…".into(), None),
            (Phase::Idle, Some(v)) => {
                (format!("Version {v} is available"), Some(format!("You have {}", Version::current())))
            }
            (Phase::Idle, None) => match checked {
                Some(t) => ("Up to date".into(), Some(format!("Checked at {t}"))),
                None => ("Not checked yet".into(), None),
            },
        }
    }
}

fn post(ev: Event) {
    bus::post(bus::Msg::Update(ev));
}
