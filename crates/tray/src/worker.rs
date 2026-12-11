//! One background thread per monitor. Requests never overlap for a monitor
//! (it resets overlapping connections), slider drags are coalesced latest-wins,
//! and both monitors run in parallel.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tizen_core::pending::Pending;
use tizen_core::power::{self, WakeOutcome};
use tizen_core::{Choice, Device, Error, Monitor, Setting, Target};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::app::WM_APP_WORKER;

#[derive(Debug, Clone)]
pub enum Job {
    /// Backlight only (cheap; used for periodic checks).
    RefreshQuick,
    /// Every value plus power/input/mode, for the flyout and menus.
    RefreshFull,
    SetChoice(Choice, String),
    Mute(bool),
    PowerOn {
        wol: bool,
    },
    PowerOff,
    Reboot,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub values: Vec<(Setting, i64)>,
    pub power: Option<String>,
    pub input: Option<String>,
    pub picture_mode: Option<String>,
    pub color_tone: Option<String>,
    pub mute: Option<bool>,
    pub energy_saving: Option<String>,
}

#[derive(Debug)]
pub enum Event {
    Snapshot(Snapshot),
    Value(Setting, i64),
    Choice(Choice, String),
    Mute(bool),
    PowerDone(String),
    Error { what: String, err: String, offline: bool, unauthorized: bool, refused: bool },
}

/// Boxed into the LPARAM of WM_APP_WORKER.
pub struct Message {
    pub generation: u32,
    pub index: usize,
    pub event: Event,
}

#[derive(Default)]
struct Shared {
    pending: Pending,
    jobs: VecDeque<Job>,
    quit: bool,
}

pub struct Worker {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn spawn(monitor: Monitor, index: usize, generation: u32, hwnd: HWND) -> Worker {
        let shared = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        let s2 = Arc::clone(&shared);
        let hwnd_raw = hwnd.0 as isize;
        let thread = std::thread::Builder::new()
            .name(format!("monitor-{}", monitor.name))
            .spawn(move || run(monitor, index, generation, hwnd_raw, s2))
            .expect("spawn worker");
        Worker { shared, thread: Some(thread) }
    }

    pub fn set(&self, s: Setting, t: Target) {
        let (m, cv) = &*self.shared;
        m.lock().unwrap().pending.push(s, t);
        cv.notify_one();
    }

    pub fn job(&self, j: Job) {
        let (m, cv) = &*self.shared;
        let mut g = m.lock().unwrap();
        // Refreshes are idempotent: never queue two of the same kind. Power-on can
        // be asked for twice by one wake (resume and display-on); once is enough.
        let dup = match &j {
            Job::RefreshQuick => g.jobs.iter().any(|x| matches!(x, Job::RefreshQuick | Job::RefreshFull)),
            Job::RefreshFull => g.jobs.iter().any(|x| matches!(x, Job::RefreshFull)),
            Job::PowerOn { .. } => g.jobs.iter().any(|x| matches!(x, Job::PowerOn { .. })),
            _ => false,
        };
        if !dup {
            g.jobs.push_back(j);
        }
        cv.notify_one();
    }

    pub fn stop(mut self) {
        {
            let (m, cv) = &*self.shared;
            let mut g = m.lock().unwrap();
            g.quit = true;
            g.pending.clear();
            g.jobs.clear();
            cv.notify_one();
        }
        // Don't block the UI on a hung request; the thread exits after its current call.
        drop(self.thread.take());
    }
}

enum Work {
    Set(Setting, Target),
    Job(Job),
}

type Known = HashMap<Setting, (i64, Instant)>;

/// How long a value read from the monitor is trusted as the base for relative steps.
const FRESH: Duration = Duration::from_secs(5);

fn run(monitor: Monitor, index: usize, generation: u32, hwnd_raw: isize, shared: Arc<(Mutex<Shared>, Condvar)>) {
    let post = |event: Event| {
        let msg = Box::new(Message { generation, index, event });
        let ptr = Box::into_raw(msg);
        let hwnd = HWND(hwnd_raw as *mut _);
        if unsafe { PostMessageW(Some(hwnd), WM_APP_WORKER, WPARAM(0), LPARAM(ptr as isize)) }.is_err() {
            drop(unsafe { Box::from_raw(ptr) });
        }
    };
    let dev = match monitor.device() {
        Ok(d) => d,
        Err(e) => {
            post(Event::Error {
                what: "config".into(),
                err: e.to_string(),
                offline: false,
                unauthorized: e.needs_pairing(),
                refused: false,
            });
            return;
        }
    };
    // Last value seen per setting. Relative steps trust it only briefly, because the
    // monitor's own remote, the CLI or a picture-mode change can move values behind our back.
    let mut known: Known = HashMap::new();
    let (lock, cv) = &*shared;
    loop {
        let work = {
            let mut g = lock.lock().unwrap();
            loop {
                if g.quit {
                    return;
                }
                if let Some((s, t)) = g.pending.take() {
                    break Work::Set(s, t);
                }
                if let Some(j) = g.jobs.pop_front() {
                    break Work::Job(j);
                }
                g = cv.wait(g).unwrap();
            }
        };
        match work {
            Work::Set(s, t) => {
                let current = match t {
                    Target::Rel(_) => match known.get(&s).filter(|(_, at)| at.elapsed() < FRESH) {
                        Some((v, _)) => Some(*v),
                        None => match dev.get(s) {
                            Ok(v) => Some(v),
                            Err(e) => {
                                post(error_event(s.name(), &e));
                                continue;
                            }
                        },
                    },
                    Target::Abs(_) => None,
                };
                let Some(v) = t.resolve(s, current) else { continue };
                match dev.set(s, v) {
                    Ok(v) => {
                        known.insert(s, (v, Instant::now()));
                        post(Event::Value(s, v));
                    }
                    Err(e) => {
                        known.remove(&s);
                        post(error_event(s.name(), &e));
                        // Re-read so the UI shows the truth.
                        if let Ok(v) = dev.get(s) {
                            known.insert(s, (v, Instant::now()));
                            post(Event::Value(s, v));
                        }
                    }
                }
            }
            Work::Job(j) => match do_job(&dev, &monitor, &j, &mut known) {
                Ok(Some(ev)) => post(ev),
                Ok(None) => {}
                Err(e) => post(error_event(job_name(&j), &e)),
            },
        }
    }
}

fn job_name(j: &Job) -> &'static str {
    match j {
        Job::RefreshQuick | Job::RefreshFull => "refresh",
        Job::SetChoice(Choice::Input, _) => "input",
        Job::SetChoice(Choice::PictureMode, _) => "picture mode",
        Job::SetChoice(Choice::ColorTone, _) => "colour tone",
        Job::SetChoice(..) => "setting",
        Job::Mute(_) => "mute",
        Job::PowerOn { .. } => "power on",
        Job::PowerOff => "power off",
        Job::Reboot => "reboot",
    }
}

fn error_event(what: &str, e: &Error) -> Event {
    Event::Error {
        what: what.to_string(),
        err: e.to_string(),
        offline: e.is_offline(),
        unauthorized: e.needs_pairing(),
        refused: matches!(e, Error::Refused { .. }),
    }
}

fn do_job(dev: &Device, monitor: &Monitor, j: &Job, known: &mut Known) -> Result<Option<Event>, Error> {
    Ok(Some(match j {
        Job::RefreshQuick => {
            let v = dev.get(Setting::Backlight)?;
            known.insert(Setting::Backlight, (v, Instant::now()));
            Event::Value(Setting::Backlight, v)
        }
        Job::RefreshFull => {
            let (values, tv) = dev.read_all_with_tv()?;
            let now = Instant::now();
            known.clear();
            known.extend(values.iter().map(|(s, v)| (*s, (*v, now))));
            let s = |k: &str| tv.get(k).and_then(tizen_core::rpc::as_string);
            Event::Snapshot(Snapshot {
                values,
                power: dev.get_choice(Choice::Power).ok(),
                input: s("inputSource"),
                picture_mode: s("pictureMode"),
                color_tone: dev.get_choice(Choice::ColorTone).ok(),
                mute: s("mute").map(|m| m == "muteOn"),
                energy_saving: dev.get_choice(Choice::EnergySaving).ok(),
            })
        }
        Job::SetChoice(c, v) => Event::Choice(*c, dev.set_choice(*c, v)?),
        Job::Mute(on) => Event::Mute(dev.set_mute(*on)?),
        Job::PowerOff => {
            dev.power_off()?;
            Event::PowerDone("powerOff".into())
        }
        Job::Reboot => {
            dev.reboot()?;
            Event::PowerDone("reboot".into())
        }
        Job::PowerOn { wol } => match power::power_on(monitor, *wol, Duration::from_secs(60))? {
            WakeOutcome::Direct | WakeOutcome::RemoteKey | WakeOutcome::AfterWait => Event::PowerDone("powerOn".into()),
            WakeOutcome::NoAnswer => {
                return Err(Error::Other("the monitor did not come back on the network".into()));
            }
        },
    }))
}
