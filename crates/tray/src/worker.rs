//! One background thread per monitor. Requests never overlap for a monitor
//! (it resets overlapping connections), slider drags are coalesced latest-wins,
//! and monitors run in parallel. Samsung monitors talk IP Control ([`run`]), others
//! DDC/CI, or Windows for a laptop's own screen ([`run_ddc`]); all send the same
//! events.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tizen_core::ddc::{self, Vcp};
use tizen_core::mccs::{self, Caps};
use tizen_core::pending::Pending;
use tizen_core::power::{self, WakeOutcome};
use tizen_core::settings::Range;
use tizen_core::{Choice, Device, Error, Monitor, Setting, Target};

use crate::bus;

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

/// A DDC/CI display or laptop screen, shared by its worker and the app.
pub type SharedVcp = Arc<dyn Vcp + Sync>;

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub values: Vec<(Setting, i64)>,
    /// Each value's range, when it isn't Samsung's (DDC/CI monitors report their own).
    pub ranges: Vec<(Setting, Range)>,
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

/// A worker's result, for the app (through [`bus`]).
pub struct Message {
    /// The worker it is from ([`Worker::id`]).
    pub worker: u32,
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
    id: u32,
    shared: Arc<(Mutex<Shared>, Condvar)>,
    /// What a DDC/CI worker talks to.
    display: Option<Arc<Mutex<SharedVcp>>>,
    thread: Option<JoinHandle<()>>,
}

/// Each worker's own number, so that the app can tell what a stopped one still sends
/// from its successor's results, and monitors can move in the list.
fn next_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Worker {
    pub fn spawn(monitor: Monitor) -> Worker {
        let id = next_id();
        let shared = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        let s2 = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name(format!("monitor-{}", monitor.name))
            .spawn(move || run(monitor, id, s2))
            .expect("spawn worker");
        Worker { id, shared, display: None, thread: Some(thread) }
    }

    /// A worker for a DDC/CI display or a laptop screen. `caps` says what it has.
    pub fn spawn_ddc(name: &str, vcp: SharedVcp, caps: Caps) -> Worker {
        let id = next_id();
        let shared = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        let s2 = Arc::clone(&shared);
        let display = Arc::new(Mutex::new(vcp));
        let d2 = Arc::clone(&display);
        let thread = std::thread::Builder::new()
            .name(format!("ddc-{name}"))
            .spawn(move || {
                let post = |event: Event| bus::post(bus::Msg::Worker(Message { worker: id, event }));
                run_ddc(&d2, &caps, &s2, post)
            })
            .expect("spawn worker");
        Worker { id, shared, display: Some(display), thread: Some(thread) }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    /// Talks to the display through `vcp` from the next command on. Windows drops
    /// its handle for a monitor when the display mode changes or the monitor goes
    /// away for a moment, and only a new one works then.
    pub fn use_display(&self, vcp: SharedVcp) {
        if let Some(d) = &self.display {
            *d.lock().unwrap() = vcp;
        }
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

/// Waits for the next thing to do: a value first (drags stay responsive), then
/// queued jobs in order. None once the worker is stopped.
fn next_work((lock, cv): &(Mutex<Shared>, Condvar)) -> Option<Work> {
    let mut g = lock.lock().unwrap();
    loop {
        if g.quit {
            return None;
        }
        if let Some((s, t)) = g.pending.take() {
            return Some(Work::Set(s, t));
        }
        if let Some(j) = g.jobs.pop_front() {
            g.running = Some(j.clone());
            return Some(Work::Job(j));
        }
        g = cv.wait(g).unwrap();
    }
}

type Known = HashMap<Setting, (i64, Instant)>;

/// How long a value read from the monitor is trusted as the base for relative steps.
const FRESH: Duration = Duration::from_secs(5);

fn run(monitor: Monitor, id: u32, shared: Arc<(Mutex<Shared>, Condvar)>) {
    let post = |event: Event| bus::post(bus::Msg::Worker(Message { worker: id, event }));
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
    let (lock, _) = &*shared;
    while let Some(work) = next_work(&shared) {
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
                let Some(v) = t.resolve(s.range(), current) else { continue };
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

/// A DDC/CI display's (or laptop screen's) worker. Like [`run`], but the monitor reports each setting's
/// range, has no pairing and no network, and power is a plain on/off value. `display`
/// can be replaced while it runs ([`Worker::use_display`]).
fn run_ddc(display: &Mutex<SharedVcp>, caps: &Caps, shared: &(Mutex<Shared>, Condvar), post: impl Fn(Event)) {
    let mut known: Known = HashMap::new();
    let mut ranges: HashMap<Setting, Range> = HashMap::new();
    while let Some(work) = next_work(shared) {
        let vcp = Arc::clone(&display.lock().unwrap());
        let vcp: &dyn Vcp = &*vcp;
        match work {
            Work::Set(s, t) => {
                let fresh = known.get(&s).filter(|(_, at)| at.elapsed() < FRESH).map(|(v, _)| *v);
                let (current, range) = match (t, fresh, ranges.get(&s).copied()) {
                    (Target::Abs(_), _, Some(r)) => (None, r),
                    (Target::Rel(_), Some(v), Some(r)) => (Some(v), r),
                    _ => match ddc::get_level(vcp, s) {
                        Ok((v, r)) => {
                            ranges.insert(s, r);
                            (Some(v), r)
                        }
                        Err(e) => {
                            post(error_event(s.name(), &e));
                            continue;
                        }
                    },
                };
                let Some(v) = t.resolve(range, current) else { continue };
                match ddc::set_level(vcp, s, t, v, range) {
                    Ok(v) => {
                        known.insert(s, (v, Instant::now()));
                        post(Event::Value(s, v));
                    }
                    Err(e) => {
                        known.remove(&s);
                        post(error_event(s.name(), &e));
                        if let Ok((v, _)) = ddc::get_level(vcp, s) {
                            known.insert(s, (v, Instant::now()));
                            post(Event::Value(s, v));
                        }
                    }
                }
            }
            Work::Job(j) => {
                match ddc_job(vcp, caps, &j, &mut known, &mut ranges) {
                    Ok(events) => events.into_iter().for_each(&post),
                    Err(e) => post(error_event(job_name(&j), &e)),
                }
                shared.0.lock().unwrap().running = None;
            }
        }
    }
}

fn ddc_job(
    vcp: &dyn Vcp,
    caps: &Caps,
    j: &Job,
    known: &mut Known,
    ranges: &mut HashMap<Setting, Range>,
) -> Result<Vec<Event>, Error> {
    Ok(match j {
        Job::RefreshQuick => {
            let (v, r) = ddc::get_level(vcp, Setting::Backlight)?;
            known.insert(Setting::Backlight, (v, Instant::now()));
            ranges.insert(Setting::Backlight, r);
            // Its own button may have turned it off or back on.
            let power = caps.supports(mccs::POWER).then(|| ddc::get_choice(vcp, Choice::Power).ok()).flatten();
            let mut events: Vec<Event> = power.map(|p| Event::Choice(Choice::Power, p)).into_iter().collect();
            events.push(Event::Value(Setting::Backlight, v));
            events
        }
        Job::RefreshFull => {
            // Brightness must answer; another setting that doesn't is left out.
            let (b, r) = ddc::get_level(vcp, Setting::Backlight)?;
            let now = Instant::now();
            known.clear();
            let mut snap = Snapshot { power: Some("powerOn".into()), ..Default::default() };
            for s in ddc::settings_of(caps) {
                let level = if s == Setting::Backlight { Ok((b, r)) } else { ddc::get_level(vcp, s) };
                if let Ok((v, r)) = level {
                    known.insert(s, (v, now));
                    ranges.insert(s, r);
                    snap.values.push((s, v));
                    snap.ranges.push((s, r));
                }
            }
            for c in caps.choices() {
                let Ok(v) = ddc::get_choice(vcp, c) else { continue };
                match c {
                    Choice::Power => snap.power = Some(v),
                    Choice::Input => snap.input = Some(v),
                    Choice::PictureMode => snap.picture_mode = Some(v),
                    Choice::ColorTone => snap.color_tone = Some(v),
                    Choice::Mute => snap.mute = Some(v == "muteOn"),
                    Choice::EnergySaving => {}
                }
            }
            vec![Event::Snapshot(snap)]
        }
        Job::SetChoice(c, v) => {
            // A preset or mode can change the levels: re-read them before stepping.
            known.clear();
            vec![Event::Choice(*c, ddc::set_choice(vcp, *c, v)?)]
        }
        Job::Mute(on) => vec![Event::Mute(ddc::set_mute(vcp, *on)?)],
        Job::PowerOn { .. } => {
            ddc::set_power(vcp, true, caps)?;
            known.clear();
            vec![Event::PowerDone("powerOn".into())]
        }
        Job::PowerOff => {
            ddc::set_power(vcp, false, caps)?;
            vec![Event::PowerDone("powerOff".into())]
        }
        Job::Reboot => return Err(Error::Unsupported("DDC/CI monitors can't be restarted".into())),
    })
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
                ranges: Vec::new(),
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

    /// Runs a DDC/CI worker on a fake display: queues `jobs`, waits for `n` events.
    fn ddc_events(fake: &Arc<ddc::FakeDisplay>, work: impl FnOnce(&mut Shared), n: usize) -> Vec<Event> {
        // From a fresh fake: `fake` may already be offline.
        let caps = Caps::parse(&ddc::FakeDisplay::new().capabilities().unwrap());
        display_events(fake, &caps, work, n)
    }

    fn display_events<D: Vcp + Sync + 'static>(
        fake: &Arc<D>,
        caps: &Caps,
        work: impl FnOnce(&mut Shared),
        n: usize,
    ) -> Vec<Event> {
        let display: Mutex<SharedVcp> = Mutex::new(Arc::<D>::clone(fake));
        let shared = (Mutex::new(Shared::default()), Condvar::new());
        work(&mut shared.0.lock().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| run_ddc(&display, caps, &shared, move |e| tx.send(e).unwrap()));
            let events: Vec<Event> = (0..n).map_while(|_| rx.recv_timeout(Duration::from_secs(5)).ok()).collect();
            // Before any assertion: the worker would keep a failed test waiting.
            shared.0.lock().unwrap().quit = true;
            shared.1.notify_one();
            assert_eq!(events.len(), n, "{events:?}");
            events
        })
    }

    #[test]
    fn ddc_refresh_reads_values_ranges_and_lists() {
        let fake = Arc::new(ddc::FakeDisplay::new());
        let events = ddc_events(&fake, |s| s.push(Job::RefreshFull), 1);
        let Event::Snapshot(snap) = &events[0] else { panic!("{events:?}") };
        assert!(snap.values.contains(&(Setting::Backlight, 70)));
        assert!(snap.ranges.contains(&(Setting::Sharpness, (0, 10))));
        assert!(!snap.values.iter().any(|(s, _)| *s == Setting::Shadow));
        assert_eq!(snap.input.as_deref(), Some("DP1"));
        assert_eq!(snap.color_tone.as_deref(), Some("6500K"));
        assert_eq!(snap.picture_mode.as_deref(), Some("Standard"));
        assert_eq!(snap.power.as_deref(), Some("powerOn"));
        assert_eq!(snap.mute, Some(false));
    }

    #[test]
    fn a_quick_ddc_refresh_notices_the_power_button() {
        let fake = Arc::new(ddc::FakeDisplay::new());
        fake.set(mccs::POWER, 4).unwrap();
        let events = ddc_events(&fake, |s| s.push(Job::RefreshQuick), 2);
        assert!(matches!(&events[0], Event::Choice(Choice::Power, p) if p == "powerOff"), "{events:?}");
        assert!(matches!(events[1], Event::Value(Setting::Backlight, 70)));
        fake.set(mccs::POWER, 1).unwrap();
        let events = ddc_events(&fake, |s| s.push(Job::RefreshQuick), 2);
        assert!(matches!(&events[0], Event::Choice(Choice::Power, p) if p == "powerOn"), "{events:?}");
    }

    /// A screen with a level every ten percent, which says how each was asked for.
    struct Coarse(Mutex<Vec<(&'static str, u32)>>);

    impl Vcp for Coarse {
        fn get(&self, _: u8) -> tizen_core::error::Result<(u32, u32)> {
            Ok((50, 100))
        }
        fn set(&self, _: u8, value: u32) -> tizen_core::error::Result<u32> {
            self.0.lock().unwrap().push(("set", value));
            Ok(value / 10 * 10)
        }
        fn step(&self, _: u8, value: u32) -> tizen_core::error::Result<u32> {
            self.0.lock().unwrap().push(("step", value));
            Ok(value / 10 * 10 + 10)
        }
        fn capabilities(&self) -> tizen_core::error::Result<String> {
            Ok("(vcp(10))".into())
        }
    }

    #[test]
    fn only_steps_are_sent_as_steps() {
        let screen = Arc::new(Coarse(Mutex::new(Vec::new())));
        for (t, asked, got) in [(Target::Abs(52), ("set", 52), 50), (Target::Rel(2), ("step", 52), 60)] {
            let work = |s: &mut Shared| s.pending.push(Setting::Backlight, t);
            let events = display_events(&screen, &Caps::default(), work, 1);
            assert!(matches!(events[0], Event::Value(Setting::Backlight, v) if v == got), "{events:?}");
            assert_eq!(screen.0.lock().unwrap().pop(), Some(asked));
        }
    }

    #[test]
    fn a_running_worker_takes_a_new_display() {
        let (old, new) = (Arc::new(ddc::FakeDisplay::new()), Arc::new(ddc::FakeDisplay::new()));
        // Windows dropped the first handle: nothing gets through it any more.
        old.offline.store(true, std::sync::atomic::Ordering::Relaxed);
        let w = Worker::spawn_ddc("test", old, Caps::default());
        w.use_display(Arc::<ddc::FakeDisplay>::clone(&new));
        w.set(Setting::Backlight, Target::Abs(33));
        let end = Instant::now() + Duration::from_secs(5);
        while new.writes.lock().unwrap().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*new.writes.lock().unwrap(), [(mccs::BRIGHTNESS, 33)]);
        w.stop();
    }

    #[test]
    fn ddc_steps_choices_and_power() {
        let fake = Arc::new(ddc::FakeDisplay::new());
        let events = ddc_events(
            &fake,
            |s| {
                s.pending.push(Setting::Backlight, Target::Rel(5));
                s.push(Job::SetChoice(Choice::Input, "HDMI1".into()));
                s.push(Job::Mute(true));
                s.push(Job::PowerOff);
                s.push(Job::Reboot);
            },
            5,
        );
        assert!(matches!(events[0], Event::Value(Setting::Backlight, 75)), "{events:?}");
        assert!(matches!(&events[1], Event::Choice(Choice::Input, v) if v == "HDMI1"));
        assert!(matches!(events[2], Event::Mute(true)));
        assert!(matches!(&events[3], Event::PowerDone(p) if p == "powerOff"));
        assert!(matches!(&events[4], Event::Error { what, .. } if what == "reboot"));
        let writes = fake.writes.lock().unwrap().clone();
        assert_eq!(writes, [(0x10, 75), (0x60, 0x11), (0x8D, 0x01), (0xD6, 0x04)]);
    }

    #[test]
    fn a_laptop_screen_steps_and_refreshes() {
        let fake = Arc::new(ddc::FakeDisplay::laptop());
        let caps = Caps::parse(&fake.capabilities().unwrap());
        let work = |s: &mut Shared| {
            s.pending.push(Setting::Backlight, Target::Rel(6));
            s.push(Job::RefreshFull);
        };
        let events = display_events(&fake, &caps, work, 2);
        assert!(matches!(events[0], Event::Value(Setting::Backlight, 66)), "{events:?}");
        let Event::Snapshot(snap) = &events[1] else { panic!("{events:?}") };
        assert_eq!(snap.values, [(Setting::Backlight, 66)]);
        assert_eq!(snap.ranges, [(Setting::Backlight, (0, 100))]);
        assert_eq!(snap.power.as_deref(), Some("powerOn"));
        assert!(snap.input.is_none() && snap.mute.is_none());
    }

    #[test]
    fn ddc_offline_is_reported_as_offline() {
        let fake = Arc::new(ddc::FakeDisplay::new());
        fake.offline.store(true, std::sync::atomic::Ordering::Relaxed);
        let events = ddc_events(&fake, |s| s.push(Job::RefreshQuick), 1);
        assert!(matches!(events[0], Event::Error { offline: true, .. }), "{events:?}");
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
