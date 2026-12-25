//! Update checks and "Update and restart" for the tray app (`tizen_core::update`
//! does the work).
//!
//! With `check_updates` on, the first check runs a minute after start and then
//! twice a day. A newer release shows a notification once, an "Update and
//! restart" item in the menu and a banner on the panel's main page. The Settings
//! and About pages have a row for updates, where "Check now" shows its outcome and
//! turns into the button that installs what it found. The version in the main page's
//! footer does the same in a word.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant, SystemTime};

use tizen_core::update::{self, Prepared, Release, Version};
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, SetTimer};

use crate::app::{App, BalloonAction, TIMER_VERSION};
use crate::bus;
use crate::ui::{glyph, Kind};

/// The update timer first fires this long after start, then every `TICK_MS`.
pub const FIRST_TICK_MS: u32 = 60_000;
pub const TICK_MS: u32 = 60 * 60_000;
/// How long the main page says "Up to date" before it shows the version again.
const UP_TO_DATE_MS: u32 = 3_000;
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

/// The state of updates, for a row in the panel.
pub struct Status {
    pub title: String,
    pub detail: String,
    pub error: bool,
    /// Download progress in percent, in place of `detail`.
    pub progress: Option<u8>,
    /// What to do about it. None while there is nothing to do but wait.
    pub button: Option<(&'static str, Kind)>,
}

/// What the version on the main page can turn into, see [`Updater::word`].
pub const WORDS: [&str; 5] = [CHECKING, UPDATING, UP_TO_DATE, UPDATE, TRY_AGAIN];
const CHECKING: &str = "Checking…";
const UPDATING: &str = "Updating…";
const UP_TO_DATE: &str = "Up to date";
const UPDATE: &str = "Update";
const TRY_AGAIN: &str = "Try again";

#[derive(Default)]
pub struct Updater {
    phase: Cell<Phase>,
    /// The latest release, when it is newer than this build.
    available: RefCell<Option<Release>>,
    /// When a check from the panel found it.
    found: Cell<Option<Instant>>,
    last_check: Cell<Option<SystemTime>>,
    notified: Cell<Option<Version>>,
    /// Why the update failed.
    failed: RefCell<Option<String>>,
    /// Why the last check from the panel failed. Forgotten when the panel closes.
    check_failed: RefCell<Option<String>>,
    /// The last check from the panel found nothing newer, a moment ago.
    checked: Cell<bool>,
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
    /// back: in the panel, or with a notification when it was closed meanwhile.
    pub fn check(&self, app: &App, manual: bool) {
        if self.busy() {
            return;
        }
        self.phase.set(Phase::Checking);
        if manual {
            self.dismiss();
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
            }
            return;
        }
        self.forget();
        self.check(app, true);
    }

    fn forget(&self) {
        *self.available.borrow_mut() = None;
        *self.failed.borrow_mut() = None;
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
        *self.failed.borrow_mut() = None;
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
                *self.failed.borrow_mut() = None;
                let v = release.version;
                let watching = manual && app.flyout.is_visible();
                if release.is_newer() {
                    log!("update check: {v} is available (this is {current})");
                    *self.available.borrow_mut() = Some(release);
                    self.found.set(watching.then(Instant::now));
                    if !watching && (manual || self.notified.get() != Some(v)) {
                        app.notify(
                            &format!("tizenctl {v} is available"),
                            &format!("You have {current}. Click here, then choose Update and restart."),
                            false,
                            BalloonAction::Update,
                        );
                    }
                    self.notified.set(Some(v));
                } else {
                    log!("update check: up to date ({current}; latest release {v})");
                    *self.available.borrow_mut() = None;
                    if watching {
                        self.checked.set(true);
                        unsafe { SetTimer(Some(app.hwnd), TIMER_VERSION, UP_TO_DATE_MS, None) };
                    }
                    if manual && !watching {
                        app.notify(
                            "tizenctl is up to date",
                            &format!("You have the latest version, {current}."),
                            false,
                            BalloonAction::None,
                        );
                    }
                }
            }
            Event::Checked { result: Err(e), manual } => {
                // Not counted as a check: the next hourly tick tries again.
                log!("update check failed: {e}");
                if manual {
                    if app.flyout.is_visible() {
                        *self.check_failed.borrow_mut() = Some(e);
                    } else {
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
        if !app.flyout.is_visible() {
            app.notify("Update failed", &e, true, BalloonAction::None);
        }
        *self.failed.borrow_mut() = Some(e);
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

    /// The panel closed: forget how the last check from it went.
    pub fn dismiss(&self) {
        *self.check_failed.borrow_mut() = None;
        self.checked.set(false);
    }

    /// "Up to date" has been there long enough.
    pub fn show_version(&self, app: &App) {
        if self.checked.replace(false) {
            app.flyout.invalidate();
        }
    }

    pub fn check_failed(&self) -> bool {
        self.check_failed.borrow().is_some()
    }

    /// The main page's card: an update that is waiting, under way or failed.
    pub fn banner(&self) -> Option<Banner> {
        let v = self.available()?;
        let banner = |icon, text, detail, button, error| Banner { icon, text, detail, button, error, progress: None };
        Some(match (self.phase.get(), self.failed.borrow().clone()) {
            (Phase::Downloading(p), _) => Banner {
                progress: Some(p),
                ..banner(glyph::DOWNLOAD, format!("Downloading {v}… {p}%"), None, None, false)
            },
            (Phase::Installing, _) => banner(glyph::DOWNLOAD, format!("Installing {v}…"), None, None, false),
            (_, Some(e)) => banner(glyph::ERROR, format!("Updating to {v} failed"), Some(e), Some("Try again"), true),
            (_, None) => {
                let text = format!("tizenctl {v} is available");
                banner(glyph::DOWNLOAD, text, None, Some("Update and restart"), false)
            }
        })
    }

    /// The button of the banner or the row, or the version on the main page: install
    /// the new release, or look for one.
    pub fn on_click(&self, app: &App) {
        if self.available().is_some() {
            // GitHub answers so fast that the second click of a double click on "Check
            // now" would start the update.
            let double = Duration::from_millis(unsafe { GetDoubleClickTime() }.into());
            if self.found.get().is_some_and(|t| t.elapsed() < double) {
                return;
            }
            self.start(app);
        } else {
            self.check(app, true);
        }
        app.flyout.refit();
    }

    /// The state of updates in a word, in place of the version on the main page, and
    /// whether it is only there to be read. None when there is nothing to tell.
    pub fn word(&self) -> Option<(&'static str, bool)> {
        match self.phase.get() {
            Phase::Checking => Some((CHECKING, true)),
            Phase::Downloading(_) | Phase::Installing => Some((UPDATING, true)),
            Phase::Idle if self.failed.borrow().is_some() => Some((TRY_AGAIN, false)),
            Phase::Idle if self.available().is_some() => Some((UPDATE, false)),
            Phase::Idle if self.check_failed.borrow().is_some() => Some((TRY_AGAIN, false)),
            Phase::Idle => self.checked.get().then_some((UP_TO_DATE, true)),
        }
    }

    /// The state of updates for a row. Its button stays in the same place, and every
    /// state is as tall, so that nothing moves under the pointer.
    pub fn status(&self) -> Status {
        let current = Version::current();
        let row =
            |title: String, detail: String, button| Status { title, detail, error: false, progress: None, button };
        let version = self.available().map(|v| v.to_string()).unwrap_or_default();
        match self.phase.get() {
            Phase::Checking => return row("Checking for updates…".into(), format!("You have {current}"), None),
            Phase::Downloading(p) => {
                let title = format!("Downloading {version}… {p}%");
                return Status { progress: Some(p), ..row(title, String::new(), None) };
            }
            Phase::Installing => {
                return row(format!("Installing {version}…"), "tizenctl restarts when it is done".into(), None);
            }
            Phase::Idle => {}
        }
        let again = Some((TRY_AGAIN, Kind::Tonal));
        if let Some(e) = self.failed.borrow().clone() {
            return Status { error: true, ..row("The update failed".into(), e, again) };
        }
        if self.available().is_some() {
            let detail = format!("You have {current}");
            return row(format!("{version} is available"), detail, Some((UPDATE, Kind::Filled)));
        }
        if let Some(e) = self.check_failed.borrow().clone() {
            return Status { error: true, ..row("The check failed".into(), e, again) };
        }
        let check = Some(("Check now", Kind::Tonal));
        match self.last_check.get().map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%H:%M")) {
            Some(t) => row("Up to date".into(), format!("{current}, checked at {t}"), check),
            None => row("Not checked yet".into(), format!("You have {current}"), check),
        }
    }
}

fn post(ev: Event) {
    bus::post(bus::Msg::Update(ev));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_says_how_the_check_went() {
        let u = Updater::default();
        assert_eq!(u.word(), None, "just the version");
        u.phase.set(Phase::Checking);
        assert_eq!(u.word(), Some((CHECKING, true)));
        u.phase.set(Phase::Idle);
        u.checked.set(true);
        assert_eq!(u.word(), Some((UP_TO_DATE, true)));
        u.dismiss();
        assert_eq!(u.word(), None, "the panel was closed");
        *u.check_failed.borrow_mut() = Some("no connection".into());
        assert_eq!(u.word(), Some((TRY_AGAIN, false)));
        u.dismiss();
        let version = Version::new(99, 0, 0);
        *u.available.borrow_mut() = Some(Release { version, prerelease: false, page: String::new(), assets: vec![] });
        assert_eq!(u.word(), Some((UPDATE, false)));
        u.phase.set(Phase::Downloading(40));
        assert_eq!(u.word(), Some((UPDATING, true)));
        u.phase.set(Phase::Idle);
        *u.failed.borrow_mut() = Some("cancelled".into());
        assert_eq!(u.word(), Some((TRY_AGAIN, false)));
    }
}
