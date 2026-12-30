//! The scheduler. One thread blocks on a channel fed by a folder watcher and `hc events`,
//! waking only for the next due run, a run deadline, a file change, or an hc event.

use crate::cron::Cron;
use crate::duration;
use crate::error::{Error, Result};
use crate::format;
use crate::hc::{self, Event};
use crate::paths;
use crate::runs::{self, now_ms};
use crate::state::{self, DaemonInfo, Run, Status, Trigger};
use crate::template::{self, Automation};
use jiff::tz::TimeZone;
use notify::{RecursiveMode, Watcher};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Child;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

/// The hc terminal name the daemon runs under.
pub const TERMINAL: &str = "hcc-daemon";
/// A run this late counts as a catch-up, not on time.
pub const ON_TIME_MS: i64 = 2 * 60_000;
// The longest sleep, so a wall-clock jump (system sleep) is noticed within a minute.
const MAX_SLEEP_MS: i64 = 60_000;
const DEBOUNCE_MS: i64 = 200;
const MAX_BACKOFF_MS: i64 = 60_000;

/// What to do with a due occurrence.
#[derive(Debug, PartialEq)]
pub enum Decision {
    /// Start it, on time or as a catch-up.
    Run(Trigger),
    /// The previous run is still going.
    Skip,
    /// Too late for its catch-up window.
    Miss,
}

/// Decides an occurrence due at `at`, seen at `now`.
pub fn decide(at: i64, now: i64, window_min: i64, running: bool) -> Decision {
    let late = now - at;
    if late > ON_TIME_MS && (window_min == duration::NEVER || late > window_min * 60_000) {
        Decision::Miss
    } else if running {
        Decision::Skip
    } else if late > ON_TIME_MS {
        Decision::Run(Trigger::Catchup)
    } else {
        Decision::Run(Trigger::Cron)
    }
}

enum Msg {
    Files,
    Line(u64, String),
    Ended(u64),
}

struct Entry {
    auto: Automation,
    next_due: Option<i64>,
}

struct Daemon {
    dir: PathBuf,
    tz: TimeZone,
    tx: Sender<Msg>,
    entries: BTreeMap<String, Entry>,
    reload_at: Option<i64>,
    events: Option<Child>,
    events_gen: u64,
    events_retry_at: Option<i64>,
    backoff_ms: i64,
    run_deadline: Option<i64>,
}

fn log(msg: impl AsRef<str>) {
    let tz = TimeZone::system();
    eprintln!("{} {}", format::clock(now_ms(), &tz), msg.as_ref());
}

impl Daemon {
    fn next_for(&self, cron: &Option<Cron>, after: i64) -> Option<i64> {
        cron.as_ref()?.next(after, &self.tz)
    }

    /// Re-reads the folder. Unchanged files keep their due time; changed ones count from now.
    fn reload(&mut self, now: i64, since: i64) {
        let mut next = BTreeMap::new();
        for auto in template::load_all(&self.dir) {
            let next_due = match self.entries.remove(&auto.name) {
                Some(old) if old.auto.doc == auto.doc => old.next_due,
                Some(_) => self.next_for(&auto.cron, now),
                None => self.next_for(&auto.cron, since),
            };
            next.insert(auto.name.clone(), Entry { auto, next_due });
        }
        for name in self.entries.keys() {
            log(format!("{name} removed"));
        }
        self.entries = next;
    }

    fn schedule(&mut self, now: i64) -> Result<()> {
        let due: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| e.auto.runnable() && e.next_due.is_some_and(|d| d <= now))
            .map(|(n, _)| n.clone())
            .collect();
        if due.is_empty() {
            return Ok(());
        }
        // Starting one automation does not change whether another is running.
        let snapshot = state::read();
        for name in due {
            let e = &self.entries[&name];
            let next = self.next_for(&e.auto.cron, now);
            let first = e.next_due.unwrap_or(now);
            let at = e
                .auto
                .cron
                .as_ref()
                .and_then(|c| c.latest_between(first - 1, now, &self.tz))
                .unwrap_or(first);
            let not_run = |status: Status, detail: &str| -> Result<()> {
                let run = Run::ended(&name, at, Trigger::Cron, status, detail, now);
                state::update(|s| s.record(&name, run))
            };
            match decide(at, now, e.auto.window, snapshot.running(&name)) {
                Decision::Miss => {
                    log(format!(
                        "{name} missed (due {})",
                        format::clock(at, &self.tz)
                    ));
                    not_run(Status::Missed, "past its catch-up window")?;
                }
                Decision::Skip => {
                    log(format!("{name} skipped: previous run still going"));
                    not_run(Status::Skipped, "previous run still going")?;
                }
                Decision::Run(trigger) => match runs::start(&e.auto, trigger) {
                    Ok(run) if run.is_running() => log(format!(
                        "{name} started ({trigger}) in {}",
                        run.terminal.as_deref().unwrap_or("?")
                    )),
                    Ok(run) => log(format!(
                        "{name} failed to start in {}: {}",
                        run.terminal.as_deref().unwrap_or("?"),
                        run.detail.as_deref().unwrap_or("")
                    )),
                    Err(err) => log(err.msg),
                },
            }
            if let Some(entry) = self.entries.get_mut(&name) {
                entry.next_due = next;
            }
        }
        // Written only when a run was due: each write wakes the mod's folder watch.
        state::update(|s| s.last_tick = Some(now))?;
        self.refresh_deadline();
        Ok(())
    }

    fn refresh_deadline(&mut self) {
        self.run_deadline = state::read().live().map(|(_, r)| runs::deadline(r)).min();
    }

    fn start_events(&mut self) {
        self.events_gen += 1;
        let generation = self.events_gen;
        let tx = self.tx.clone();
        let label = format!("{}=1", hc::LABEL);
        let started = hc::events(&["--label", &label], move |line| {
            tx.send(match line {
                Some(l) => Msg::Line(generation, l),
                None => Msg::Ended(generation),
            })
            .is_ok()
        });
        match started {
            Ok(child) => {
                self.events = Some(child);
                self.events_retry_at = None;
            }
            Err(e) => {
                log(e.msg);
                self.retry_events();
            }
        }
    }

    fn retry_events(&mut self) {
        if let Some(child) = self.events.take() {
            hc::stop_events(child);
        }
        self.events_retry_at = Some(now_ms() + self.backoff_ms);
        self.backoff_ms = (self.backoff_ms * 2).min(MAX_BACKOFF_MS);
    }

    fn on_line(&mut self, line: &str) -> Result<()> {
        let Some(ev) = hc::parse_event(line) else {
            return Ok(());
        };
        if matches!(ev, Event::Snapshot(_)) {
            self.backoff_ms = 1000;
        }
        if runs::on_event(&ev, None)? {
            self.refresh_deadline();
        }
        Ok(())
    }

    fn next_wake(&self, now: i64) -> i64 {
        let due = self
            .entries
            .values()
            .filter(|e| e.auto.runnable())
            .filter_map(|e| e.next_due);
        [self.reload_at, self.events_retry_at, self.run_deadline]
            .into_iter()
            .flatten()
            .chain(due)
            .fold(now + MAX_SLEEP_MS, i64::min)
    }

    fn tick(&mut self, now: i64) -> Result<()> {
        if self.reload_at.is_some_and(|t| t <= now) {
            self.reload_at = None;
            self.reload(now, now);
        }
        if self.events.is_none() && self.events_retry_at.is_some_and(|t| t <= now) {
            self.start_events();
        }
        let deadlines = match self.run_deadline {
            Some(t) if t <= now => runs::check_deadlines(now).map(|next| self.run_deadline = next),
            _ => Ok(()),
        };
        self.schedule(now).and(deadlines)
    }
}

/// Runs the scheduler in the foreground until it is stopped.
pub fn run() -> Result<()> {
    let _lock = state::hold_daemon_lock()?;
    let dir = paths::templates_dir();
    std::fs::create_dir_all(&dir)?;
    let (tx, rx) = mpsc::channel();

    let files = tx.clone();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if res.is_ok() {
            let _ = files.send(Msg::Files);
        }
    })
    .map_err(|e| Error::new(format!("cannot watch {}: {e}", dir.display())))?;
    watcher
        .watch(&dir, RecursiveMode::NonRecursive)
        .map_err(|e| Error::new(format!("cannot watch {}: {e}", dir.display())))?;

    let now = now_ms();
    let since = state::update(|s| {
        s.daemon = Some(DaemonInfo {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").into(),
            started_at: now,
            hc: hc::program().map(|p| p.to_string_lossy().into_owned()),
        });
        s.last_tick.replace(now).unwrap_or(now)
    })?;
    let mut d = Daemon {
        dir,
        tz: TimeZone::system(),
        tx,
        entries: BTreeMap::new(),
        reload_at: None,
        events: None,
        events_gen: 0,
        events_retry_at: None,
        backoff_ms: 1000,
        run_deadline: None,
    };
    d.reload(now, since);
    log(format!(
        "hcc {} watching {} automations in {}",
        env!("CARGO_PKG_VERSION"),
        d.entries.len(),
        paths::tilde(&d.dir)
    ));
    d.start_events();
    d.refresh_deadline();
    d.tick(now)?;

    loop {
        // Other processes (`hcc run`) add runs too, so deadlines come from the file each wake.
        d.refresh_deadline();
        let now = now_ms();
        let wait = (d.next_wake(now) - now).clamp(0, MAX_SLEEP_MS) as u64;
        match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(Msg::Files) => d.reload_at = Some(now + DEBOUNCE_MS),
            Ok(Msg::Line(generation, line)) if generation == d.events_gen => {
                if let Err(e) = d.on_line(&line) {
                    log(e.msg);
                }
            }
            Ok(Msg::Ended(generation)) if generation == d.events_gen => {
                log("hc events ended; reconnecting");
                d.retry_events();
            }
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if let Err(e) = d.tick(now_ms()) {
            log(e.msg);
        }
    }
}

/// Starts the daemon in a kept hc terminal unless one is running.
pub fn start() -> Result<Option<String>> {
    if state::daemon_running() {
        return Ok(None);
    }
    let _ = hc::rm(TERMINAL);
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy();
    let hc_path = hc::resolve().ok_or_else(|| Error::new("hc is not on PATH"))?;
    let hc_path = hc_path.to_string_lossy();
    let t = hc::launch_kept(TERMINAL, &[&exe, "daemon", "run", "--hc", &hc_path])?;
    Ok(Some(t.address))
}

/// Stops the daemon's terminal. Returns whether one was running.
pub fn stop() -> Result<bool> {
    let was = state::daemon_running();
    let found = hc::get(TERMINAL)?.is_some();
    if found {
        let _ = hc::kill(TERMINAL);
        let _ = hc::rm(TERMINAL);
    }
    // Wait for the lock to drop, so an immediate `start` doesn't see the old daemon.
    for _ in 0..50 {
        if !state::daemon_running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(was || found)
}

/// Stops the daemon if it runs, then starts it. Returns the new terminal's address.
pub fn restart() -> Result<Option<String>> {
    stop()?;
    start()
}

/// What `hcc daemon status` and `hcc ls` report about the scheduler.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct StatusInfo {
    /// Some process holds the daemon lock.
    pub running: bool,
    /// The hcc version the running daemon reported.
    pub version: Option<String>,
    /// Its process id.
    pub pid: Option<u32>,
    /// When it started, ms since the epoch.
    pub started_at: Option<i64>,
    /// When it last started or handled a due run, ms since the epoch.
    pub last_tick: Option<i64>,
}

/// The scheduler's status. The details are only given for a daemon that is running.
pub fn status() -> StatusInfo {
    let running = state::daemon_running();
    let s = state::read();
    match s.daemon.filter(|_| running) {
        Some(d) => StatusInfo {
            running,
            version: Some(d.version),
            pid: Some(d.pid),
            started_at: Some(d.started_at),
            last_tick: s.last_tick,
        },
        None => StatusInfo {
            running,
            ..StatusInfo::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const CRON: Decision = Decision::Run(Trigger::Cron);
    const CATCHUP: Decision = Decision::Run(Trigger::Catchup);

    #[test]
    fn on_time_runs_and_late_ones_catch_up_or_miss() {
        assert_eq!(decide(0, 30_000, 120, false), CRON);
        assert_eq!(decide(0, 90 * MIN, 120, false), CATCHUP);
        assert_eq!(decide(0, 121 * MIN, 120, false), Decision::Miss);
        assert_eq!(decide(0, 30_000, 120, true), Decision::Skip);
        assert_eq!(decide(0, 121 * MIN, 120, true), Decision::Miss);
    }

    #[test]
    fn zero_and_never_windows_never_catch_up() {
        assert_eq!(decide(0, MIN, 0, false), CRON);
        assert_eq!(decide(0, 3 * MIN, 0, false), Decision::Miss);
        assert_eq!(decide(0, 3 * MIN, duration::NEVER, false), Decision::Miss);
    }

    #[test]
    fn a_wall_clock_jump_after_sleep_is_late() {
        // Due 08:00, the machine wakes at 15:00 with a 12h window: one catch-up run.
        assert_eq!(decide(8 * 60 * MIN, 15 * 60 * MIN, 720, false), CATCHUP);
        // Same wake with a 3h window: missed.
        assert_eq!(
            decide(8 * 60 * MIN, 15 * 60 * MIN, 180, false),
            Decision::Miss
        );
    }
}
