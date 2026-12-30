//! What the listing commands print: `ls`, `show` and `history`.

use super::Output;
use crate::agent::{self, Parts};
use crate::daemon;
use crate::duration;
use crate::error::Result;
use crate::format;
use crate::paths;
use crate::picker;
use crate::runs::now_ms;
use crate::state::{self, Run, State};
use crate::template::{self, Automation};
use jiff::tz::TimeZone;
use serde::{Serialize, Serializer};
use std::path::Path;

/// One automation as `--json` prints it.
#[derive(Serialize)]
pub(super) struct View {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub error: Option<String>,
    pub file: String,
    pub schedule: Schedule,
    pub cwd: String,
    pub command: String,
    pub agent: AgentView,
    pub timeout: String,
    pub window: String,
    pub running: bool,
    /// The run to show: one still going, else the newest.
    #[serde(serialize_with = "public_run")]
    pub run: Option<Run>,
    pub log: Log,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Schedule {
    pub cron: String,
    /// The next run times, ms since the epoch. Empty when disabled or invalid.
    pub next: Vec<i64>,
}

#[derive(Serialize)]
pub(super) struct AgentView {
    #[serde(flatten)]
    pub parts: Parts,
    pub flags_text: String,
}

/// How to look at the newest run's output.
#[derive(Serialize)]
pub(super) struct Log {
    /// The newest run's terminal.
    pub terminal: Option<String>,
    /// The command that reopens the newest saved agent session.
    pub resume: Option<Resume>,
}

#[derive(Serialize)]
pub(super) struct Resume {
    pub argv: Vec<String>,
    pub cwd: Option<String>,
}

fn public_run<S: Serializer>(run: &Option<Run>, s: S) -> std::result::Result<S::Ok, S::Error> {
    run.as_ref().map(Run::public).serialize(s)
}

/// The command that reopens the newest saved session of `name`, and its folder.
pub(super) fn resume(state: &State, name: &str) -> Option<Resume> {
    let run = state.resumable(name)?;
    Some(Resume {
        argv: agent::resume_argv(run.agent.as_deref()?, run.session.as_deref()?)?,
        cwd: run.cwd.clone(),
    })
}

fn next_runs(a: &Automation, now: i64, tz: &TimeZone, count: usize) -> Vec<i64> {
    let Some(cron) = a.cron.as_ref().filter(|_| a.runnable()) else {
        return vec![];
    };
    let mut at = now;
    (0..count)
        .map_while(|_| {
            at = cron.next(at, tz)?;
            Some(at)
        })
        .collect()
}

/// The view of `a`. `detail` adds the prompt and two more run times.
pub(super) fn view(a: &Automation, state: &State, now: i64, tz: &TimeZone, detail: bool) -> View {
    let parts = agent::parse(&a.command);
    View {
        name: a.name.clone(),
        description: a.description.clone(),
        enabled: a.enabled,
        error: a.error.clone(),
        file: a.path.to_string_lossy().into_owned(),
        schedule: Schedule {
            cron: a.cron_text.clone(),
            next: next_runs(a, now, tz, if detail { 3 } else { 1 }),
        },
        cwd: a.cwd.clone(),
        command: a.command.clone(),
        agent: AgentView {
            flags_text: parts.flags_text(),
            parts,
        },
        timeout: duration::format(a.timeout),
        window: duration::format(a.window),
        running: state.running(&a.name),
        run: state.current(&a.name).cloned(),
        log: Log {
            terminal: state
                .last_with_terminal(&a.name)
                .and_then(|r| r.terminal.clone()),
            resume: resume(state, &a.name),
        },
        prompt: detail.then(|| a.doc.body.clone()),
    }
}

/// The view of the automation `name`, read fresh.
pub(super) fn load_view(dir: &Path, name: &str) -> Result<View> {
    let a = template::load(dir, name)?;
    Ok(view(
        &a,
        &state::read(),
        now_ms(),
        &TimeZone::system(),
        false,
    ))
}

/// ": detail" for a run that has one.
pub(super) fn detail_suffix(run: &Run) -> String {
    run.detail
        .as_deref()
        .map(|d| format!(": {d}"))
        .unwrap_or_default()
}

/// One list row: "name: last result, schedule".
fn summary(v: &View, now: i64, tz: &TimeZone) -> String {
    if let Some(e) = &v.error {
        return format!("{}: invalid ({e})", v.name);
    }
    let result = match &v.run {
        Some(r) if r.is_running() => format!("running since {}", format::clock(r.started_at, tz)),
        Some(r) => format!(
            "{} {}",
            r.status,
            format::ago(r.ended_at.unwrap_or(r.started_at), now)
        ),
        None => "never run".into(),
    };
    let schedule = match (v.enabled, v.schedule.next.first()) {
        (false, _) => "disabled".into(),
        (true, Some(n)) => format!("scheduled for {}", format::when(*n, now, tz)),
        (true, None) => "never scheduled".into(),
    };
    format!("{}: {result}, {schedule}", v.name)
}

fn views(dir: &Path, now: i64, tz: &TimeZone) -> Vec<View> {
    let state = state::read();
    let mut out: Vec<View> = template::load_all(dir)
        .iter()
        .map(|a| view(a, &state, now, tz, false))
        .collect();
    // Next due first; then unscheduled, invalid and disabled ones by name.
    out.sort_by_key(|v| {
        let next = v.schedule.next.first().copied();
        (!v.enabled, next.is_none(), next, v.name.clone())
    });
    out
}

/// `name`, or the automation the user picks at a terminal.
pub(super) fn pick_name(dir: &Path, name: Option<String>) -> Result<String> {
    if let Some(n) = name {
        return Ok(n);
    }
    let (now, tz) = (now_ms(), TimeZone::system());
    let rows = views(dir, now, &tz)
        .into_iter()
        .map(|v| {
            let label = summary(&v, now, &tz);
            (v.name, label)
        })
        .collect();
    picker::pick("automation", rows)
}

pub(super) fn ls(dir: &Path, out: &Output) -> Result<i32> {
    let (now, tz) = (now_ms(), TimeZone::system());
    let vs = views(dir, now, &tz);
    let daemon = daemon::status();
    let value = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "daemon": daemon,
        "automations": vs,
    });
    out.print(&value, || {
        if vs.is_empty() {
            return format!("no automations in {}", paths::tilde(dir));
        }
        vs.iter()
            .map(|v| format!("- {}", summary(v, now, &tz)))
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    if !out.json && !daemon.running {
        eprintln!("! the daemon is not running; start it with: hcc daemon start");
    }
    Ok(0)
}

pub(super) fn show(dir: &Path, name: Option<String>, out: &Output) -> Result<i32> {
    let name = pick_name(dir, name)?;
    let a = template::load(dir, &name)?;
    let (now, tz) = (now_ms(), TimeZone::system());
    let v = view(&a, &state::read(), now, &tz, true);
    out.print(&v, || {
        let mut lines = vec![format!(
            "{}  ({})",
            v.name,
            if v.enabled { "enabled" } else { "disabled" }
        )];
        let mut row = |label: &str, value: String| lines.push(format!("  {label:<12} {value}"));
        if let Some(e) = &v.error {
            row("invalid", e.clone());
        }
        row("description", v.description.clone());
        row("schedule", v.schedule.cron.clone());
        if !v.schedule.next.is_empty() {
            let times: Vec<String> = v
                .schedule
                .next
                .iter()
                .map(|n| format::when(*n, now, &tz))
                .collect();
            row("next runs", times.join("; "));
        }
        row("folder", v.cwd.clone());
        row("command", v.command.clone());
        row("timeout", format!("{}   catch-up {}", v.timeout, v.window));
        if let Some(r) = &v.run {
            let term = r
                .terminal
                .as_deref()
                .map(|t| format!(" in {t}"))
                .unwrap_or_default();
            row(
                "last run",
                format!(
                    "{} {}{term}{}",
                    r.status,
                    format::ago(r.ended_at.unwrap_or(r.started_at), now),
                    detail_suffix(r)
                ),
            );
        }
        row("file", paths::tilde(Path::new(&v.file)));
        format!(
            "{}\n\n{}",
            lines.join("\n"),
            v.prompt.as_deref().unwrap_or_default()
        )
    })?;
    Ok(0)
}

pub(super) fn history(dir: &Path, name: Option<String>, limit: usize, out: &Output) -> Result<i32> {
    if let Some(n) = &name {
        template::load(dir, n)?;
    }
    let state = state::read();
    let mut rows: Vec<(&str, &Run)> = state
        .runs
        .iter()
        .filter(|(n, _)| name.as_ref().is_none_or(|want| want == *n))
        .flat_map(|(n, list)| list.iter().map(move |r| (n.as_str(), r)))
        .collect();
    rows.sort_by_key(|(_, r)| std::cmp::Reverse(r.started_at));
    rows.truncate(limit);

    let runs: Vec<serde_json::Value> = rows
        .iter()
        .map(|(n, r)| {
            let mut v = r.public();
            v["name"] = (*n).into();
            v
        })
        .collect();
    let value = serde_json::json!({ "name": name, "runs": runs });
    out.print(&value, || {
        if rows.is_empty() {
            return "no runs yet".into();
        }
        let tz = TimeZone::system();
        let width = rows.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
        rows.iter()
            .map(|(n, r)| {
                let took = match r.duration_ms() {
                    Some(ms) => format::span(ms),
                    None => format::span(now_ms() - r.started_at),
                };
                format!(
                    "{n:<width$}  {:<9}  {:<7}  {}  {took:>6}{}",
                    r.status.as_str(),
                    r.trigger.as_str(),
                    format::stamp(r.started_at, &tz),
                    detail_suffix(r)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    Ok(0)
}
