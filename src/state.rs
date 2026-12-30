//! Runtime state in the cache folder: run history, daemon info and the daemon lock.
//! Writers take `state.lock`, re-read, change and rename, so the CLI and daemon can share it.

use crate::error::{Error, Result};
use crate::paths;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Runs kept per automation.
pub const KEEP_RUNS: usize = 20;
/// The `state.json` format this build reads and writes.
pub const VERSION: u32 = 1;

/// Where a run is in its life.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// Still going.
    #[default]
    Running,
    /// The agent worked and then went idle or exited.
    Done,
    /// It did not start, or the agent reported an error.
    Failed,
    /// It passed its timeout and was killed.
    TimedOut,
    /// Its terminal was removed, or the user stopped it.
    Cancelled,
    /// It was due too long ago for its catch-up window.
    Missed,
    /// The previous run was still going when it was due.
    Skipped,
}

impl Status {
    /// The word used in JSON and in lists.
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::TimedOut => "timed-out",
            Status::Cancelled => "cancelled",
            Status::Missed => "missed",
            Status::Skipped => "skipped",
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What started a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trigger {
    /// Its schedule, on time.
    #[default]
    Cron,
    /// Its schedule, late but inside the catch-up window.
    Catchup,
    /// `hcc run`.
    Manual,
}

impl Trigger {
    /// The word used in JSON and in lists.
    pub fn as_str(self) -> &'static str {
        match self {
            Trigger::Cron => "cron",
            Trigger::Catchup => "catchup",
            Trigger::Manual => "manual",
        }
    }
}

impl fmt::Display for Trigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One run, from launch (or a skip) to its end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    /// Unique id, also set as the terminal's `hcc_run` label.
    pub id: String,
    /// When it started (or was due), ms since the epoch.
    pub started_at: i64,
    /// What started it.
    pub trigger: Trigger,
    /// Where it is in its life.
    pub status: Status,
    /// Why it ended the way it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// When it ended, ms since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    /// The hc terminal address, like `t12`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// The agent's own session id, for resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// `claude`, `codex` or `custom`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The folder it ran in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Its timeout in minutes, fixed at launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_min: Option<i64>,
    /// The agent reported a status at least once.
    #[serde(default)]
    pub saw_status: bool,
    /// The agent was seen working or blocked.
    #[serde(default)]
    pub saw_working: bool,
}

impl Run {
    /// The id of a run of `name` that started (or was due) at `at`.
    pub fn new_id(name: &str, at: i64) -> String {
        format!("{name}-{at:x}")
    }

    /// A record for a run that never ran: a failed start, a miss or a skip.
    pub fn ended(
        name: &str,
        at: i64,
        trigger: Trigger,
        status: Status,
        detail: impl Into<String>,
        now: i64,
    ) -> Run {
        Run {
            id: Run::new_id(name, at),
            started_at: at,
            trigger,
            status,
            detail: Some(detail.into()),
            ended_at: Some(now),
            ..Run::default()
        }
    }

    /// Still going.
    pub fn is_running(&self) -> bool {
        self.status == Status::Running
    }

    /// Marks it ended, once.
    pub fn finish(&mut self, status: Status, detail: Option<String>, now: i64) {
        if self.is_running() {
            self.status = status;
            self.detail = detail;
            self.ended_at = Some(now);
        }
    }

    /// Puts an ended run back to running.
    pub fn reopen(&mut self) {
        self.status = Status::Running;
        self.detail = None;
        self.ended_at = None;
    }

    /// How long it ran, once it has ended.
    pub fn duration_ms(&self) -> Option<i64> {
        Some(self.ended_at? - self.started_at)
    }

    /// The run as commands print it: without the daemon's bookkeeping flags.
    pub fn public(&self) -> serde_json::Value {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.remove("saw_status");
            o.remove("saw_working");
        }
        v
    }
}

/// The daemon that last started on this host.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DaemonInfo {
    /// Its process id.
    pub pid: u32,
    /// The hcc version it runs.
    pub version: String,
    /// When it started, ms since the epoch.
    pub started_at: i64,
    /// The `hc` binary it calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hc: Option<String>,
}

/// Everything in `state.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The file format; see [`VERSION`].
    pub version: u32,
    /// The daemon that last started. It may no longer be running; the lock tells.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon: Option<DaemonInfo>,
    /// The last time the daemon started or handled a due run, ms since the epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_tick: Option<i64>,
    /// Recent runs per automation, newest first.
    pub runs: BTreeMap<String, Vec<Run>>,
}

impl Default for State {
    fn default() -> Self {
        State {
            version: VERSION,
            daemon: None,
            last_tick: None,
            runs: BTreeMap::new(),
        }
    }
}

impl State {
    /// Adds a run as the newest for `name`.
    pub fn record(&mut self, name: &str, run: Run) {
        let list = self.runs.entry(name.into()).or_default();
        list.insert(0, run);
        list.truncate(KEEP_RUNS);
    }

    fn list(&self, name: &str) -> &[Run] {
        self.runs.get(name).map_or(&[], Vec::as_slice)
    }

    /// The run of `name` that is still going. Skip and miss records can sit above it.
    pub fn running_run(&self, name: &str) -> Option<&Run> {
        self.list(name).iter().find(|r| r.is_running())
    }

    /// Whether `name` has a run still going.
    pub fn running(&self, name: &str) -> bool {
        self.running_run(name).is_some()
    }

    /// The run to show for `name`: one still going, else the newest.
    pub fn current(&self, name: &str) -> Option<&Run> {
        self.running_run(name).or_else(|| self.list(name).first())
    }

    /// The newest run for `name` that opened a terminal.
    pub fn last_with_terminal(&self, name: &str) -> Option<&Run> {
        self.list(name).iter().find(|r| r.terminal.is_some())
    }

    /// The newest run for `name` whose agent session can be reopened.
    pub fn resumable(&self, name: &str) -> Option<&Run> {
        self.list(name)
            .iter()
            .find(|r| r.session.is_some() && r.agent.is_some())
    }

    /// The run with this id, and its automation's name.
    pub fn find(&self, id: &str) -> Option<(&str, &Run)> {
        self.runs
            .iter()
            .find_map(|(name, list)| list.iter().find(|r| r.id == id).map(|r| (name.as_str(), r)))
    }

    /// [`State::find`], to change the run.
    pub fn find_mut(&mut self, id: &str) -> Option<&mut Run> {
        self.runs.values_mut().flatten().find(|r| r.id == id)
    }

    /// Every run still going, with its automation's name.
    pub fn live(&self) -> impl Iterator<Item = (&str, &Run)> {
        self.runs.iter().flat_map(|(n, list)| {
            list.iter()
                .filter(|r| r.is_running())
                .map(move |r| (n.as_str(), r))
        })
    }
}

/// What reading `state.json` found.
#[derive(Debug, PartialEq)]
pub enum Loaded {
    /// No file yet.
    Missing,
    /// A file this build understands.
    Ok(State),
    /// A file that cannot be used, and why.
    Bad(String),
}

/// `state.json` in `dir`.
pub fn state_path(dir: &Path) -> PathBuf {
    dir.join("state.json")
}

/// Where an unusable `state.json` is moved, so it is not overwritten.
pub fn bad_path(dir: &Path) -> PathBuf {
    dir.join("state.json.bad")
}

fn open_lock(path: &Path) -> Result<File> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?)
}

/// Reads the state without locking and says what it found.
pub fn load_in(dir: &Path) -> Loaded {
    let text = match fs::read_to_string(state_path(dir)) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return Loaded::Missing,
        Err(e) => return Loaded::Bad(e.to_string()),
    };
    match serde_json::from_str::<State>(&text) {
        Ok(s) if s.version == VERSION => Loaded::Ok(s),
        Ok(s) => Loaded::Bad(format!("unknown format version {}", s.version)),
        Err(e) => Loaded::Bad(e.to_string()),
    }
}

/// Reads the state without locking, for display. A missing or unusable file is empty.
pub fn read_in(dir: &Path) -> State {
    match load_in(dir) {
        Loaded::Ok(s) => s,
        Loaded::Missing | Loaded::Bad(_) => State::default(),
    }
}

/// [`read_in`] for the default folder.
pub fn read() -> State {
    read_in(&paths::cache_dir())
}

/// Changes the state under the lock, writing only when something changed.
/// An unusable file is moved to `state.json.bad` first.
pub fn update_in<R>(dir: &Path, f: impl FnOnce(&mut State) -> R) -> Result<R> {
    let lock = open_lock(&dir.join("state.lock"))?;
    lock.lock()?;
    let before = match load_in(dir) {
        Loaded::Ok(s) => Some(s),
        Loaded::Missing => None,
        Loaded::Bad(why) => {
            let bad = bad_path(dir);
            fs::rename(state_path(dir), &bad)?;
            eprintln!(
                "hcc: state.json was unusable ({why}); moved it to {}",
                paths::tilde(&bad)
            );
            None
        }
    };
    let mut state = before.clone().unwrap_or_default();
    let out = f(&mut state);
    if before.as_ref() != Some(&state) && (before.is_some() || state != State::default()) {
        let tmp = dir.join("state.json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(&state)? + "\n")?;
        fs::rename(&tmp, state_path(dir))?;
    }
    Ok(out)
}

/// [`update_in`] for the default folder.
pub fn update<R>(f: impl FnOnce(&mut State) -> R) -> Result<R> {
    update_in(&paths::cache_dir(), f)
}

/// Takes the one-daemon-per-host lock; dropping the file releases it.
pub fn hold_daemon_lock() -> Result<File> {
    let file = open_lock(&paths::cache_dir().join("daemon.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(Error::new("the daemon is already running")),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Whether some process holds the daemon lock.
pub fn daemon_running() -> bool {
    let Ok(file) = open_lock(&paths::cache_dir().join("daemon.lock")) else {
        return false;
    };
    matches!(file.try_lock(), Err(TryLockError::WouldBlock))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hcc-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn run(id: &str, status: Status, terminal: Option<&str>) -> Run {
        Run {
            id: id.into(),
            status,
            terminal: terminal.map(String::from),
            ..Run::default()
        }
    }

    #[test]
    fn records_newest_first_and_caps_history() {
        let d = tmp("state");
        for i in 0..25 {
            update_in(&d, |s| {
                s.record("a", run(&i.to_string(), Status::Done, None))
            })
            .unwrap();
        }
        let s = read_in(&d);
        assert_eq!(s.runs["a"].len(), KEEP_RUNS);
        assert_eq!(s.runs["a"][0].id, "24");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_skip_record_does_not_hide_a_running_run() {
        let mut s = State::default();
        s.record("a", run("1", Status::Running, Some("t1")));
        s.record("a", run("2", Status::Skipped, None));
        assert!(s.running("a"));
        assert_eq!(s.current("a").unwrap().id, "1");
        assert_eq!(s.runs["a"][0].id, "2");
        assert_eq!(s.last_with_terminal("a").unwrap().id, "1");
        assert_eq!(s.find("2").unwrap().0, "a");
        assert!(s.current("b").is_none());
    }

    #[test]
    fn finish_is_idempotent() {
        let mut r = run("1", Status::Running, None);
        r.finish(Status::Done, None, 5);
        r.finish(Status::Failed, Some("late".into()), 9);
        assert_eq!(
            (r.status, r.ended_at, r.duration_ms()),
            (Status::Done, Some(5), Some(5))
        );
    }

    #[test]
    fn status_and_trigger_spelling() {
        let r = Run::ended("a", 16, Trigger::Catchup, Status::TimedOut, "why", 20);
        let v = r.public();
        assert_eq!(v["id"], "a-10");
        assert_eq!(v["status"], "timed-out");
        assert_eq!(v["trigger"], "catchup");
        assert_eq!(v["ended_at"], 20);
        assert!(v.get("saw_status").is_none());
        assert_eq!(Status::TimedOut.to_string(), "timed-out");
        assert_eq!(Trigger::Manual.to_string(), "manual");
        let back: Run = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn an_unusable_file_is_moved_aside_not_overwritten() {
        let d = tmp("state-bad");
        fs::create_dir_all(&d).unwrap();
        fs::write(state_path(&d), "{ not json").unwrap();
        assert!(matches!(load_in(&d), Loaded::Bad(_)));
        assert_eq!(read_in(&d), State::default());
        update_in(&d, |s| s.last_tick = Some(7)).unwrap();
        assert_eq!(fs::read_to_string(bad_path(&d)).unwrap(), "{ not json");
        assert_eq!(read_in(&d).last_tick, Some(7));

        fs::write(state_path(&d), r#"{"version": 99, "runs": {}}"#).unwrap();
        assert!(matches!(load_in(&d), Loaded::Bad(w) if w.contains("99")));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn nothing_is_written_when_nothing_changes() {
        let d = tmp("state-noop");
        update_in(&d, |_| ()).unwrap();
        assert_eq!(load_in(&d), Loaded::Missing);
        let _ = fs::remove_dir_all(&d);
    }
}
