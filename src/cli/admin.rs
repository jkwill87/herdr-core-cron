//! Commands about hcc itself: `daemon`, `doctor`, `config`, `update`, `import`, `completions`.

use super::run::exec;
use super::{Cli, DaemonCmd, Output};
use crate::config;
use crate::daemon;
use crate::doctor::{self, Level};
use crate::error::{Error, Result};
use crate::format;
use crate::hc;
use crate::import;
use crate::paths;
use crate::runs::now_ms;
use crate::update;
use clap::CommandFactory;
use std::path::Path;

pub(super) fn daemon(action: DaemonCmd, out: &Output) -> Result<i32> {
    let started = |addr: Option<String>| {
        out.print(&serde_json::json!({ "started": addr }), || match &addr {
            Some(a) => format!("daemon started in {a}"),
            None => "daemon already running".into(),
        })
    };
    match action {
        DaemonCmd::Run { hc: hc_path } => {
            if let Some(p) = hc_path {
                hc::set_program(p);
            }
            daemon::run()?;
        }
        DaemonCmd::Start => started(daemon::start()?)?,
        DaemonCmd::Restart => started(daemon::restart()?)?,
        DaemonCmd::Stop => {
            let was = daemon::stop()?;
            out.print(&serde_json::json!({ "stopped": was }), || {
                let text = if was {
                    "daemon stopped"
                } else {
                    "daemon was not running"
                };
                text.into()
            })?;
        }
        DaemonCmd::Status => {
            let s = daemon::status();
            out.print(&s, || {
                if !s.running {
                    return "daemon not running".into();
                }
                let now = now_ms();
                let mut parts = vec![];
                if let Some(v) = &s.version {
                    parts.push(format!("hcc {v}"));
                }
                if let Some(p) = s.pid {
                    parts.push(format!("pid {p}"));
                }
                if let Some(t) = s.started_at {
                    parts.push(format!("started {}", format::ago(t, now)));
                }
                if let Some(t) = s.last_tick {
                    parts.push(format!("last due run handled {}", format::ago(t, now)));
                }
                if parts.is_empty() {
                    "daemon running".into()
                } else {
                    format!("daemon running ({})", parts.join(", "))
                }
            })?;
            return Ok(if s.running { 0 } else { 3 });
        }
        DaemonCmd::Logs => {
            if hc::get(daemon::TERMINAL)?.is_none() {
                return Err(Error::new(
                    "the daemon has no terminal; start it with: hcc daemon start",
                ));
            }
            return exec(hc::attach_command(daemon::TERMINAL));
        }
    }
    Ok(0)
}

pub(super) fn doctor(online: bool, out: &Output) -> Result<i32> {
    let report = doctor::run(online);
    out.print(&report, || {
        let mut lines = vec![];
        for c in &report.checks {
            let mark = match c.level {
                Level::Ok => "ok  ",
                Level::Warn => "warn",
                Level::Fail => "FAIL",
            };
            lines.push(format!("{mark}  {}", c.summary));
            if let Some(h) = &c.hint {
                lines.push(format!("      fix: {h}"));
            }
        }
        let count = |l: Level| report.checks.iter().filter(|c| c.level == l).count();
        lines.push(format!(
            "\n{} failed, {} warnings",
            count(Level::Fail),
            count(Level::Warn)
        ));
        lines.join("\n")
    })?;
    Ok(if report.ok { 0 } else { 1 })
}

pub(super) fn config(out: &Output) -> Result<i32> {
    let c = config::load()?;
    let path = config::path();
    let value = serde_json::json!({
        "path": path,
        "exists": path.exists(),
        "defaults": c.defaults,
        "unknown": c.unknown,
    });
    let pretty = serde_json::to_string_pretty(&serde_json::json!({ "defaults": c.defaults }))?;
    out.print(&value, || {
        let note = if path.exists() {
            ""
        } else {
            " (not created yet)"
        };
        format!("{}{note}\n{pretty}", paths::tilde(&path))
    })?;
    if !out.json {
        for k in &c.unknown {
            eprintln!("! unknown key ignored: {k}");
        }
    }
    Ok(0)
}

pub(super) fn update(check: bool, force: bool, out: &Output) -> Result<i32> {
    let o = update::run(check, force)?;
    out.print(&o, || {
        if check {
            let mut text = format!("current: {}\nlatest:  {}", o.current, o.latest);
            if o.newer {
                text += "\nrun `hcc update` to install it";
            }
            return text;
        }
        if !o.updated {
            return format!("hcc {} is up to date", o.current);
        }
        let mut text = format!("updated hcc {} to {}", o.current, o.latest);
        text += &match &o.r#mod {
            Some(m) => format!("\nmod: {m}; reload herdr-app to pick it up"),
            None => "\nmod: skipped (no ~/.config/herdr-app here)".into(),
        };
        if o.restarted {
            text += "\ndaemon restarted";
        }
        text
    })?;
    Ok(0)
}

pub(super) fn import(dir: &Path, file: &Path, dry_run: bool, out: &Output) -> Result<i32> {
    let done = import::run(file, dir, dry_run)?;
    out.print(&done, || {
        let mut lines = vec![];
        for o in &done {
            lines.push(format!("{}: {}", o.name, o.status));
            if dry_run {
                lines.extend(o.text.lines().map(|l| format!("    {l}")));
            }
        }
        lines.join("\n")
    })?;
    Ok(0)
}

pub(super) fn completions(shell: clap_complete::Shell) -> Result<i32> {
    clap_complete::generate(shell, &mut Cli::command(), "hcc", &mut std::io::stdout());
    Ok(0)
}
