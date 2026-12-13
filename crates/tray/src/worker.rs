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
    /// Power and backlight only (cheap; used for periodic checks).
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
    /// The job the thread is doing now (a power-on can take a minute).
    running: Option<Job>,
    quit: bool,
}

impl Shared {
    /// Queues a job, merging it with what is already waiting.
    fn push(&mut self, j: Job) {
        // The newest power request wins over the opposite one still in the queue.
        match &j {
            Job::PowerOn { .. } => self.jobs.retain(|x| !matches!(x, Job::PowerOff)),
            Job::PowerOff => self.jobs.retain(|x| !matches!(x, Job::PowerOn { .. })),
            _ => {}
        }
        // Refreshes are idempotent: never queue two of the same kind. Power-on can
        // be asked for twice by one wake (resume, then display-on while the first
        // is still running); once is enough.
        let dup = match &j {
            Job::RefreshQuick => self.jobs.iter().any(|x| matches!(x, Job::RefreshQuick | Job::RefreshFull)),
            Job::RefreshFull => self.jobs.iter().any(|x| matches!(x, Job::RefreshFull)),
            Job::PowerOn { .. } => self.jobs.iter().chain(&self.running).any(|x| matches!(x, Job::PowerOn { .. })),
            _ => false,
        };
        if !dup {
            self.jobs.push_back(j);
        }
    }

    /// Whether a power-on still waiting for the monitor should give up.
    fn power_on_cancelled(&self) -> bool {
        self.quit || self.jobs.iter().any(|j| matches!(j, Job::PowerOff))
    }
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
        m.lock().unwrap().push(j);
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
        // Don't block the UI on a hung request; the thread exits after its current
        // call (a power-on still waiting for the monitor gives up at once).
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
                    g.running = Some(j.clone());
                    break Work::Job(j);
                }
                g = cv.wait(g).unwrap();
            }
        };
        // Checked while a power-on waits. Giving up clears `running` in the same
        // step, so a power-on asked for right after is queued, not taken as a duplicate.
        let cancelled = || {
            let mut g = lock.lock().unwrap();
            let c = g.power_on_cancelled();
            if c {
                g.running = None;
            }
            c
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
            Work::Job(j) => {
                match do_job(&dev, &monitor, &j, &mut known, &cancelled) {
                    Ok(events) => events.into_iter().for_each(&post),
                    Err(e) => post(error_event(job_name(&j), &e)),
                }
                lock.lock().unwrap().running = None;
            }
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

/// The power state, read first by refreshes: in network standby the monitor still
/// answers, but it is off. None when only this call failed; the monitor being
/// offline is an error.
fn power_state(dev: &Device) -> Result<Option<String>, Error> {
    match dev.get_choice(Choice::Power) {
        Ok(p) => Ok(Some(p)),
        Err(e) if e.is_offline() => Err(e),
        Err(_) => Ok(None),
    }
}

fn do_job(
    dev: &Device,
    monitor: &Monitor,
    j: &Job,
    known: &mut Known,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Event>, Error> {
    Ok(match j {
        Job::RefreshQuick => {
            let power = power_state(dev)?;
            let mut events: Vec<Event> = power.clone().map(|p| Event::Choice(Choice::Power, p)).into_iter().collect();
            if power.as_deref() != Some("powerOff") {
                let v = dev.get(Setting::Backlight)?;
                known.insert(Setting::Backlight, (v, Instant::now()));
                events.push(Event::Value(Setting::Backlight, v));
            }
            events
        }
        Job::RefreshFull => {
            let power = power_state(dev)?;
            if power.as_deref() == Some("powerOff") {
                // Nothing else can be read or changed until it is switched on.
                return Ok(vec![Event::Choice(Choice::Power, "powerOff".into())]);
            }
            let (values, tv) = dev.read_all_with_tv()?;
            let now = Instant::now();
            known.clear();
            known.extend(values.iter().map(|(s, v)| (*s, (*v, now))));
            let s = |k: &str| tv.get(k).and_then(tizen_core::rpc::as_string);
            vec![Event::Snapshot(Snapshot {
                values,
                power,
                input: s("inputSource"),
                picture_mode: s("pictureMode"),
                color_tone: dev.get_choice(Choice::ColorTone).ok(),
                mute: s("mute").map(|m| m == "muteOn"),
                energy_saving: dev.get_choice(Choice::EnergySaving).ok(),
            })]
        }
        Job::SetChoice(c, v) => {
            // Backlight and the picture levels are stored per picture mode (and
            // perhaps per input): a step must not start from the old mode's value.
            known.clear();
            vec![Event::Choice(*c, dev.set_choice(*c, v)?)]
        }
        Job::Mute(on) => vec![Event::Mute(dev.set_mute(*on)?)],
        Job::PowerOff => {
            dev.power_off()?;
            vec![Event::PowerDone("powerOff".into())]
        }
        Job::Reboot => {
            dev.reboot()?;
            vec![Event::PowerDone("reboot".into())]
        }
        Job::PowerOn { wol } => match power::power_on(monitor, *wol, Duration::from_secs(60), cancelled)? {
            WakeOutcome::Direct | WakeOutcome::RemoteKey | WakeOutcome::AfterWait => {
                known.clear();
                vec![Event::PowerDone("powerOn".into())]
            }
            WakeOutcome::NoAnswer => {
                return Err(Error::Other("the monitor did not come back on the network".into()));
            }
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(s: &Shared) -> Vec<&'static str> {
        s.jobs
            .iter()
            .map(|j| match j {
                Job::RefreshQuick => "quick",
                Job::RefreshFull => "full",
                Job::PowerOn { .. } => "on",
                Job::PowerOff => "off",
                _ => "other",
            })
            .collect()
    }

    #[test]
    fn refreshes_are_merged() {
        let mut s = Shared::default();
        s.push(Job::RefreshFull);
        s.push(Job::RefreshQuick);
        s.push(Job::RefreshFull);
        assert_eq!(kinds(&s), ["full"]);
    }

    #[test]
    fn one_wake_powers_on_once_even_while_running() {
        let mut s = Shared::default();
        s.push(Job::PowerOn { wol: true });
        s.running = s.jobs.pop_front();
        // Display-on right after the resume that started it.
        s.push(Job::PowerOn { wol: true });
        assert!(s.jobs.is_empty());
        assert!(!s.power_on_cancelled());
    }

    #[test]
    fn newest_power_request_wins() {
        let mut s = Shared::default();
        s.push(Job::PowerOff);
        s.push(Job::RefreshQuick);
        s.push(Job::PowerOn { wol: false });
        assert_eq!(kinds(&s), ["quick", "on"]);
        s.push(Job::PowerOff);
        assert_eq!(kinds(&s), ["quick", "off"]);
    }

    #[test]
    fn power_off_cancels_a_waiting_power_on() {
        let mut s = Shared { running: Some(Job::PowerOn { wol: true }), ..Default::default() };
        s.push(Job::PowerOff);
        assert!(s.power_on_cancelled());
        // Switched back on before the power-off ran: the running one carries on.
        s.push(Job::PowerOn { wol: true });
        assert!(s.jobs.is_empty());
        assert!(!s.power_on_cancelled());
        // A stopped worker gives up too.
        s.quit = true;
        assert!(s.power_on_cancelled());
    }
}
