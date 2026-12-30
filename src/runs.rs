//! Starting runs and following them to their end. Shared by the daemon and the CLI.

use crate::agent;
use crate::error::{Error, Result};
use crate::hc::{self, Event, Terminal};
use crate::paths;
use crate::session;
use crate::state::{self, Run, State, Status, Trigger};
use crate::template::{self, Automation};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// A run that never reports status by then has failed to start.
pub const START_GRACE_MS: i64 = 5 * 60_000;

const NO_STATUS: &str = "agent never reported status";

/// Wall-clock milliseconds since the epoch.
pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// Starts `auto` through `hc run` and returns its running record (not yet saved).
/// An `Err` carries the reason, to record as a failed run.
pub fn launch(
    auto: &Automation,
    trigger: Trigger,
    last: Option<&Run>,
) -> std::result::Result<Run, String> {
    if let Some(e) = &auto.error {
        return Err(e.clone());
    }
    let cwd = auto.cwd_path();
    if !cwd.is_dir() {
        return Err(format!("folder not found: {}", auto.cwd));
    }
    if let Some(prev) = last.filter(|r| !r.is_running()) {
        prune(prev);
    }
    let at = now_ms();
    let id = Run::new_id(&auto.name, at);
    let t = hc::launch(&auto.name, &cwd, &id).map_err(|e| e.msg)?;
    let mut run = Run {
        id,
        started_at: at,
        trigger,
        status: Status::Running,
        terminal: Some(t.address.clone()),
        agent: Some(agent::parse(&auto.command).agent),
        cwd: Some(cwd.to_string_lossy().into_owned()),
        timeout_min: Some(auto.timeout),
        ..Run::default()
    };
    // `hc run` returns once the prompt is typed in, or says why it wasn't.
    if let Some(fm) = t.first_message.as_ref().filter(|fm| !fm.sent) {
        let dialog = t
            .status
            .as_ref()
            .filter(|s| s.state == "blocked")
            .and_then(|s| s.msg.clone());
        let why = match dialog {
            Some(msg) => format!(
                "prompt not sent: the agent is asking \"{msg}\"; answer it in the run's terminal"
            ),
            None => fm
                .reason
                .clone()
                .unwrap_or_else(|| "prompt was not sent".into()),
        };
        run.finish(Status::Failed, Some(why), now_ms());
    }
    Ok(run)
}

/// Closes the previous run's terminal unless the agent is busy in it.
fn prune(prev: &Run) {
    let Some(addr) = &prev.terminal else { return };
    let Ok(Some(t)) = hc::get(addr) else { return };
    if matches!(t.status_word(), "working" | "blocked") {
        return;
    }
    if t.is_live() {
        let _ = hc::kill(addr);
    }
    let _ = hc::rm(addr);
}

/// How a run ended.
#[derive(Debug, PartialEq)]
pub struct End {
    /// The final status.
    pub status: Status,
    /// Why.
    pub detail: Option<String>,
}

fn end(status: Status, detail: Option<String>) -> Option<End> {
    Some(End { status, detail })
}

/// Folds what hc says about the run's terminal into the run; returns its end, if reached.
pub fn observe(run: &mut Run, t: &Terminal) -> Option<End> {
    let word = t.status_word();
    if t.reported || !word.is_empty() {
        run.saw_status = true;
    }
    if matches!(word, "working" | "blocked") {
        run.saw_working = true;
    }
    let worked = run.saw_working || t.turn > 0;
    if !t.is_live() {
        if worked {
            return end(Status::Done, None);
        }
        let why = t.reason.clone().unwrap_or_else(|| "exited".into());
        return end(
            Status::Failed,
            Some(format!(
                "agent ended before working ({why}, code {:?})",
                t.exit_code
            )),
        );
    }
    if let Some(fm) = t.first_message.as_ref().filter(|fm| !fm.sent) {
        let why = fm
            .reason
            .clone()
            .unwrap_or_else(|| "prompt was not sent".into());
        return end(Status::Failed, Some(why));
    }
    if worked && matches!(word, "idle" | "done") {
        return end(Status::Done, None);
    }
    if word == "error" {
        return end(Status::Failed, Some("agent reported an error".into()));
    }
    None
}

fn timeout_min(run: &Run) -> i64 {
    run.timeout_min.unwrap_or(template::DEFAULT_TIMEOUT)
}

/// The next time [`overdue`] can change its answer for this run.
pub fn deadline(run: &Run) -> i64 {
    let timeout = run.started_at + timeout_min(run) * 60_000;
    if run.saw_status {
        timeout
    } else {
        timeout.min(run.started_at + START_GRACE_MS)
    }
}

/// A run past its timeout (to end by force) or that never started (left open for a look).
pub fn overdue(run: &Run, now: i64) -> Option<(End, bool)> {
    let timeout = timeout_min(run);
    if now >= run.started_at + timeout * 60_000 {
        return Some((
            End {
                status: Status::TimedOut,
                detail: Some(format!("over {timeout} min")),
            },
            true,
        ));
    }
    if !run.saw_status && now >= run.started_at + START_GRACE_MS {
        return Some((
            End {
                status: Status::Failed,
                detail: Some(NO_STATUS.into()),
            },
            false,
        ));
    }
    None
}

/// The agent session a finished run of `name` left behind.
fn find_session(name: &str, run: &Run) -> Option<String> {
    let prompt = template::load(&paths::templates_dir(), name)
        .ok()
        .map(|a| a.doc.body);
    session::find(
        run.agent.as_deref()?,
        std::path::Path::new(run.cwd.as_deref()?),
        run.started_at,
        prompt.as_deref(),
    )
}

/// A run failed only for a slow first status, still the newest of `name` with nothing
/// running since and inside its timeout. A late status puts it back to running.
fn revivable(s: &State, name: &str, run: &Run, now: i64) -> bool {
    // Past the timeout, reopening would only let the deadline check kill a live session.
    now < run.started_at + timeout_min(run) * 60_000
        && run.status == Status::Failed
        && !run.saw_status
        && run.detail.as_deref() == Some(NO_STATUS)
        && !s.running(name)
        && s.last_with_terminal(name).is_some_and(|r| r.id == run.id)
}

/// Applies a terminal update to whichever running run it belongs to. Returns whether
/// anything changed.
pub fn apply(t: &Terminal) -> Result<bool> {
    let Some(id) = t.labels.get(hc::LABEL_RUN) else {
        return Ok(false);
    };
    let snapshot = state::read();
    let now = now_ms();
    let Some((name, run)) = snapshot
        .find(id)
        .filter(|(n, r)| r.is_running() || revivable(&snapshot, n, r, now))
    else {
        return Ok(false);
    };
    let mut seen = run.clone();
    let ended = observe(&mut seen, t);
    if !run.is_running() && !seen.saw_status {
        return Ok(false);
    }
    // The session scan reads the agent's files, so it runs before the lock is taken.
    let session = match &ended {
        Some(e) if e.status == Status::Done && run.session.is_none() => find_session(name, run),
        _ => None,
    };
    let now = now_ms();
    state::update(|s| {
        let revive = seen.saw_status && s.find(id).is_some_and(|(n, r)| revivable(s, n, r, now));
        let Some(run) = s.find_mut(id).filter(|r| r.is_running() || revive) else {
            return false;
        };
        let before = run.clone();
        if revive {
            run.reopen();
        }
        run.saw_status |= seen.saw_status;
        run.saw_working |= seen.saw_working;
        if let Some(e) = ended {
            if session.is_some() {
                run.session = session;
            }
            run.finish(e.status, e.detail, now);
        }
        *run != before
    })
}

/// Marks the run on a removed terminal as cancelled.
pub fn removed(address: &str) -> Result<()> {
    cancel(address, "terminal removed").map(drop)
}

fn cancel(address: &str, why: &str) -> Result<Option<Run>> {
    let now = now_ms();
    state::update(|s| {
        let run = s
            .runs
            .values_mut()
            .flatten()
            .find(|r| r.is_running() && r.terminal.as_deref() == Some(address))?;
        run.finish(Status::Cancelled, Some(why.into()), now);
        Some(run.clone())
    })
}

/// Asks hc about one terminal and applies the answer.
fn refresh(address: &str) -> Result<()> {
    match hc::get(address)? {
        Some(t) => apply(&t).map(drop),
        None => removed(address),
    }
}

/// Applies one `hc events` line to the runs. With `only`, a snapshot is checked against
/// that terminal alone (the stream is filtered to it). Returns whether runs were looked at.
pub fn on_event(ev: &Event, only: Option<&str>) -> Result<bool> {
    match ev {
        Event::Snapshot(terms) => {
            for t in terms {
                apply(t)?;
            }
            // A running run whose terminal is not in the snapshot: ask once.
            let missing: Vec<String> = state::read()
                .live()
                .filter_map(|(_, r)| r.terminal.clone())
                .filter(|a| only.is_none_or(|o| o == a))
                .filter(|a| !terms.iter().any(|t| &t.address == a))
                .collect();
            for addr in missing {
                refresh(&addr)?;
            }
            Ok(true)
        }
        Event::Changed { kind, terminal } => match kind.as_str() {
            "removed" => removed(terminal).map(|_| true),
            "created" | "status" | "turn" | "finished" | "lost" | "restarted" => {
                if let Some(t) = hc::get(terminal)? {
                    apply(&t)?;
                }
                Ok(true)
            }
            _ => Ok(false),
        },
        Event::Heartbeat => Ok(false),
    }
}

/// Ends overdue runs and their timed-out terminals. Returns the next deadline among those left.
pub fn check_deadlines(now: i64) -> Result<Option<i64>> {
    let timed_out: Vec<String> = state::update(|s| {
        let mut timed_out = vec![];
        for r in s.runs.values_mut().flatten().filter(|r| r.is_running()) {
            if let Some((e, by_force)) = overdue(r, now) {
                if by_force && let Some(t) = &r.terminal {
                    timed_out.push(t.clone());
                }
                r.finish(e.status, e.detail, now);
            }
        }
        timed_out
    })?;
    for t in timed_out {
        let _ = hc::kill(&t);
    }
    Ok(state::read().live().map(|(_, r)| deadline(r)).min())
}

/// Starts `auto` and records the run. A run that could not start is recorded as failed.
pub fn start(auto: &Automation, trigger: Trigger) -> Result<Run> {
    let snapshot = state::read();
    if snapshot.running(&auto.name) {
        return Err(Error::new(format!("{} is already running", auto.name)));
    }
    match launch(auto, trigger, snapshot.last_with_terminal(&auto.name)) {
        Ok(run) => {
            state::update(|s| s.record(&auto.name, run.clone()))?;
            Ok(run)
        }
        Err(why) => {
            let now = now_ms();
            let run = Run::ended(&auto.name, now, trigger, Status::Failed, &why, now);
            state::update(|s| s.record(&auto.name, run))?;
            Err(Error::new(format!("{} did not start: {why}", auto.name)))
        }
    }
}

/// Stops the running run of `name` and records it as cancelled.
pub fn stop(name: &str) -> Result<Run> {
    let not_running = || Error::new(format!("{name} is not running"));
    let snapshot = state::read();
    let run = snapshot.running_run(name).ok_or_else(not_running)?;
    let Some(addr) = &run.terminal else {
        return Err(Error::new(format!("the run of {name} has no terminal")));
    };
    // A terminal that is already gone still leaves a record to close.
    let _ = hc::kill(addr);
    cancel(addr, "stopped by user")?.ok_or_else(not_running)
}

/// Follows one run through `hc events` until it ends, recording the end itself.
pub fn wait(run: &Run) -> Result<Run> {
    let addr = run
        .terminal
        .clone()
        .ok_or_else(|| Error::new("the run has no terminal"))?;
    let (tx, rx) = mpsc::channel();
    let child = hc::events(&["--terminal", &addr], move |line| tx.send(line).is_ok())?;
    let lost = || Error::new("lost the hc event stream while waiting");
    let current = || state::read().find(&run.id).map(|(_, r)| r.clone());
    let result = loop {
        let Some(r) = current() else {
            break Err(Error::new("the run's record disappeared"));
        };
        if !r.is_running() {
            break Ok(r);
        }
        let wait = (deadline(&r) - now_ms()).clamp(0, 60_000) as u64;
        let step = match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(Some(line)) => match hc::parse_event(&line) {
                Some(ev) => on_event(&ev, Some(&addr)).map(drop),
                None => Ok(()),
            },
            Ok(None) => refresh(&addr).and_then(|_| match current() {
                Some(r) if r.is_running() => Err(lost()),
                _ => Ok(()),
            }),
            Err(RecvTimeoutError::Timeout) => check_deadlines(now_ms()).map(drop),
            Err(RecvTimeoutError::Disconnected) => Err(lost()),
        };
        if let Err(e) = step {
            break Err(e);
        }
    };
    hc::stop_events(child);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> Run {
        Run {
            timeout_min: Some(60),
            ..Run::default()
        }
    }

    fn term(state: &str, word: &str, turn: u64) -> Terminal {
        Terminal {
            state: state.into(),
            status: (!word.is_empty()).then(|| hc::Status {
                state: word.into(),
                msg: None,
            }),
            reported: !word.is_empty(),
            turn,
            ..Terminal::default()
        }
    }

    #[test]
    fn done_after_working_then_idle() {
        let mut r = run();
        assert_eq!(observe(&mut r, &term("live", "idle", 0)), None);
        assert_eq!(observe(&mut r, &term("live", "working", 0)), None);
        assert_eq!(
            observe(&mut r, &term("live", "idle", 1)).unwrap().status,
            Status::Done
        );
    }

    #[test]
    fn a_fast_turn_counts_as_working() {
        let mut r = run();
        assert_eq!(
            observe(&mut r, &term("live", "done", 1)).unwrap().status,
            Status::Done
        );
    }

    #[test]
    fn exit_before_work_fails() {
        let mut r = run();
        let e = observe(&mut r, &term("finished", "", 0)).unwrap();
        assert_eq!(e.status, Status::Failed);
    }

    #[test]
    fn unsent_prompt_fails() {
        let mut r = run();
        let mut t = term("live", "idle", 0);
        t.first_message = Some(hc::FirstMessage {
            sent: false,
            reason: Some("dialog".into()),
        });
        assert_eq!(
            observe(&mut r, &t),
            Some(End {
                status: Status::Failed,
                detail: Some("dialog".into())
            })
        );
    }

    #[test]
    fn only_the_newest_silent_failure_is_revivable() {
        let silent = |id: &str| Run {
            id: id.into(),
            terminal: Some(format!("t-{id}")),
            ..Run::ended("a", 0, Trigger::Cron, Status::Failed, NO_STATUS, 1)
        };
        let mut s = State::default();
        s.record("a", silent("old"));
        s.record("a", silent("new"));
        let in_time = START_GRACE_MS + 1;
        assert!(revivable(&s, "a", &s.runs["a"][0], in_time));
        assert!(!revivable(&s, "a", &s.runs["a"][1], in_time));
        let past_timeout = template::DEFAULT_TIMEOUT * 60_000;
        assert!(!revivable(&s, "a", &s.runs["a"][0], past_timeout));

        let mut other = silent("new");
        other.detail = Some("agent reported an error".into());
        let mut s2 = State::default();
        s2.record("a", other);
        assert!(!revivable(&s2, "a", &s2.runs["a"][0], in_time));
    }

    #[test]
    fn deadlines() {
        let mut r = run();
        assert_eq!(deadline(&r), START_GRACE_MS);
        assert_eq!(
            overdue(&r, START_GRACE_MS).unwrap().0.status,
            Status::Failed
        );
        r.saw_status = true;
        assert_eq!(deadline(&r), 3_600_000);
        assert!(overdue(&r, START_GRACE_MS).is_none());
        let (e, by_force) = overdue(&r, 3_600_000).unwrap();
        assert_eq!((e.status, by_force), (Status::TimedOut, true));
    }
}
