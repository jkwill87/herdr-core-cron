//! Commands that act on runs: `run`, `stop` and `attach`.

use super::Output;
use super::view::{detail_suffix, pick_name, resume};
use crate::error::{Error, Result};
use crate::hc;
use crate::runs;
use crate::state::{self, Status, Trigger};
use crate::template;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

pub(super) fn run(dir: &Path, name: Option<String>, wait: bool, out: &Output) -> Result<i32> {
    let name = pick_name(dir, name)?;
    let auto = template::load(dir, &name)?;
    if let Some(e) = &auto.error {
        return Err(Error::new(format!("{name} is invalid: {e}")));
    }
    let run = runs::start(&auto, Trigger::Manual)?;
    let run = if wait { runs::wait(&run)? } else { run };
    out.print(&run.public(), || {
        if run.is_running() {
            let terminal = run.terminal.as_deref().unwrap_or("?");
            format!("started {name} in {terminal}")
        } else {
            format!("{name} {}{}", run.status, detail_suffix(&run))
        }
    })?;
    Ok(if !wait || run.status == Status::Done {
        0
    } else {
        2
    })
}

pub(super) fn stop(dir: &Path, name: Option<String>, out: &Output) -> Result<i32> {
    let name = pick_name(dir, name)?;
    let run = runs::stop(&name)?;
    out.print(&run.public(), || format!("stopped {name}"))?;
    Ok(0)
}

/// Replaces this process with `c`.
pub(super) fn exec(mut c: Command) -> Result<i32> {
    let program = c.get_program().to_string_lossy().into_owned();
    let err = c.exec();
    Err(Error::new(format!("cannot start {program}: {err}")))
}

pub(super) fn attach(dir: &Path, name: Option<String>) -> Result<i32> {
    let name = pick_name(dir, name)?;
    let state = state::read();
    if let Some(addr) = state
        .last_with_terminal(&name)
        .and_then(|r| r.terminal.as_deref())
        && hc::get(addr)?.is_some()
    {
        return exec(hc::attach_command(addr));
    }
    if let Some(r) = resume(&state, &name) {
        let mut c = Command::new(&r.argv[0]);
        c.args(&r.argv[1..]);
        if let Some(cwd) = &r.cwd {
            c.current_dir(cwd);
        }
        return exec(c);
    }
    Err(Error::new(format!(
        "{name} has no open terminal or saved session to attach to"
    )))
}
