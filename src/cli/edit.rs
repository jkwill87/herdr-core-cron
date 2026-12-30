//! Commands that change template files: `add`, `edit`, `rm`, `rename`, `enable`, `disable`.

use super::fields::{
    agent_command, check_cron, check_cwd, check_timeout, check_window, non_empty_prompt,
    read_prompt, required, split_flags,
};
use super::view::{load_view, pick_name};
use super::{AddArgs, EditArgs, Output};
use crate::agent;
use crate::config;
use crate::duration;
use crate::error::{Error, Result};
use crate::paths;
use crate::picker;
use crate::runs;
use crate::state;
use crate::template::{self, Automation, Doc, New};
use std::path::Path;

fn or<'a>(given: &'a Option<String>, default: &'a Option<String>) -> Option<&'a str> {
    given.as_deref().or(default.as_deref())
}

/// Prints the saved automation: its view as JSON, or `msg`.
fn saved(dir: &Path, name: &str, out: &Output, msg: String) -> Result<i32> {
    out.print(&load_view(dir, name)?, || msg)?;
    Ok(0)
}

pub(super) fn add(dir: &Path, a: AddArgs, out: &Output) -> Result<i32> {
    template::check_name(&a.name)?;
    let path = template::path_for(dir, &a.name);
    if path.exists() {
        return Err(Error::field(
            "name",
            format!("{} already exists", paths::tilde(&path)),
        ));
    }
    let f = &a.f;
    // Fields left out come from hcc.json defaults.
    let d = config::load()?.defaults;
    let description = required("description", f.description.as_deref())?;
    let cron = check_cron(&required("cron", or(&f.cron, &d.cron))?)?;
    let cwd = check_cwd(or(&f.cwd, &d.cwd).unwrap_or(""))?;
    let command = match (f.command.as_deref(), or(&f.agent, &d.agent)) {
        (Some(c), _) => required("command", Some(c))?,
        (None, Some(agent)) => {
            // Model, effort and flags defaults belong to the default agent only.
            let own = |given: &'_ Option<String>, default: &'_ Option<String>| {
                given
                    .clone()
                    .or_else(|| default.clone().filter(|_| d.applies_to(agent)))
            };
            agent_command(
                agent,
                own(&f.model, &d.model).as_deref(),
                own(&f.effort, &d.effort).as_deref(),
                &split_flags(own(&f.flags, &d.flags).as_deref().unwrap_or(""))?,
            )?
        }
        (None, None) => return Err(Error::field("agent", "--agent or --command is required")),
    };
    let timeout = check_timeout(or(&f.timeout, &d.timeout).unwrap_or("1h"))?;
    let window = check_window(or(&f.window, &d.window).unwrap_or("2h"))?;
    let enabled = !a.disabled && d.enabled.unwrap_or(true);
    let prompt = match read_prompt(f)? {
        Some(p) => p,
        None if picker::interactive() => non_empty_prompt(&picker::edit_text("", ".md")?)?,
        None => {
            return Err(Error::field(
                "prompt",
                "--prompt, --prompt-file or --prompt - is required",
            ));
        }
    };
    let doc = Doc::automation(New {
        description,
        command,
        cron,
        cwd,
        timeout,
        window,
        enabled,
        prompt,
    });
    template::write(&path, &doc)?;
    let msg = format!("added {} ({})", a.name, paths::tilde(&path));
    saved(dir, &a.name, out, msg)
}

pub(super) fn edit(dir: &Path, a: EditArgs, out: &Output) -> Result<i32> {
    let name = pick_name(dir, a.name)?;
    template::check_name(&name)?;
    let path = template::path_for(dir, &name);
    if !path.exists() {
        return Err(Error::field("name", format!("no automation named {name}")));
    }
    if !a.f.any() && a.enabled.is_none() {
        return edit_in_editor(dir, &name, &path, out);
    }
    let auto = template::load(dir, &name)?;
    let mut doc = auto.doc.clone();
    let f = &a.f;
    if let Some(d) = &f.description {
        doc.set("description", required("description", Some(d))?);
    }
    if let Some(c) = &f.cron {
        doc.set("_cron", check_cron(c)?);
    }
    if let Some(c) = &f.cwd {
        doc.set("_cwd", check_cwd(c)?);
    }
    if let Some(c) = &f.command {
        doc.set("command", required("command", Some(c))?);
    } else if f.agent_parts_given() {
        let cur = agent::parse(&auto.command);
        let agent = match (&f.agent, cur.agent.as_str()) {
            (Some(a), _) => a.clone(),
            (None, "custom") => {
                return Err(Error::field(
                    "command",
                    "this command is custom; pass --agent or --command",
                ));
            }
            (None, a) => a.to_string(),
        };
        // Switching agents drops settings that belong to the other one.
        let same = agent == cur.agent;
        let model = f.model.clone().or(if same { cur.model } else { None });
        let effort = f.effort.clone().or(if same { cur.effort } else { None });
        let flags = match &f.flags {
            Some(t) => split_flags(t)?,
            None if same => cur.flags,
            None => vec![],
        };
        doc.set(
            "command",
            agent_command(
                &agent,
                model.as_deref().filter(|m| !m.is_empty()),
                effort.as_deref(),
                &flags,
            )?,
        );
    }
    if let Some(p) = read_prompt(f)? {
        doc.body = p;
    }
    if let Some(t) = &f.timeout {
        doc.set("_timeout", duration::format(check_timeout(t)?));
    }
    if let Some(w) = &f.window {
        doc.set("_window", duration::format(check_window(w)?));
    }
    if let Some(e) = a.enabled {
        doc.set("_enabled", e.to_string());
    }
    template::write(&path, &doc)?;
    saved(dir, &name, out, format!("updated {name}"))
}

fn edit_in_editor(dir: &Path, name: &str, path: &Path, out: &Output) -> Result<i32> {
    if !picker::interactive() {
        return Err(Error::new(
            "pass at least one field to change (no terminal for $EDITOR)",
        ));
    }
    let mut text = std::fs::read_to_string(path)?;
    loop {
        text = picker::edit_text(&text, ".md")?;
        let problem = match Doc::parse(&text) {
            Err(e) => Some(e),
            Ok(doc) if doc.get("_cron").is_none() => Some("the _cron field is missing".into()),
            Ok(doc) => Automation::from_doc(name, path.to_path_buf(), doc).error,
        };
        let Some(problem) = problem else { break };
        eprintln!("hcc: {problem}");
        if !picker::confirm("Edit again?", true)? {
            return Err(Error::new("not saved"));
        }
    }
    template::write_text(path, &text)?;
    saved(dir, name, out, format!("updated {name}"))
}

pub(super) fn rm(dir: &Path, name: Option<String>, yes: bool, out: &Output) -> Result<i32> {
    let name = pick_name(dir, name)?;
    let auto = template::load(dir, &name)?;
    if !yes {
        if !picker::interactive() {
            return Err(Error::new("pass --yes to delete without a terminal"));
        }
        if !picker::confirm(&format!("Delete {}?", paths::tilde(&auto.path)), false)? {
            return Ok(1);
        }
    }
    // Nothing would time out a run whose record is gone, so stop it first.
    if state::read().running(&name) {
        runs::stop(&name)?;
    }
    std::fs::remove_file(&auto.path)?;
    state::update(|s| s.runs.remove(&name))?;
    out.print(&serde_json::json!({ "removed": name }), || {
        format!("removed {name}")
    })?;
    Ok(0)
}

pub(super) fn rename(dir: &Path, old: &str, new: &str, out: &Output) -> Result<i32> {
    let auto = template::load(dir, old)?;
    template::check_name(new)?;
    let path = template::path_for(dir, new);
    if path.exists() {
        return Err(Error::field(
            "name",
            format!("{} already exists", paths::tilde(&path)),
        ));
    }
    // A running run's terminal carries the old name in its labels.
    if state::read().running(old) {
        return Err(Error::new(format!(
            "{old} is running; stop it first with: hcc stop {old}"
        )));
    }
    std::fs::rename(&auto.path, &path)?;
    state::update(|s| {
        if let Some(runs) = s.runs.remove(old) {
            s.runs.insert(new.to_string(), runs);
        }
    })?;
    saved(dir, new, out, format!("renamed {old} to {new}"))
}

pub(super) fn set_enabled(dir: &Path, name: Option<String>, on: bool, out: &Output) -> Result<i32> {
    let name = pick_name(dir, name)?;
    let auto = template::load(dir, &name)?;
    let mut doc = auto.doc.clone();
    doc.set("_enabled", on.to_string());
    template::write(&auto.path, &doc)?;
    let word = if on { "enabled" } else { "disabled" };
    saved(dir, &name, out, format!("{word} {name}"))
}
