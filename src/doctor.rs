//! `hcc doctor`: checks of the setup, each with a hint when something is wrong.
//! The checks take what they look at as arguments, so tests can drive them.

use crate::config;
use crate::daemon::{self, StatusInfo};
use crate::error::Result;
use crate::hc::{self, Terminal};
use crate::paths;
use crate::runs::now_ms;
use crate::state::{self, Loaded, State};
use crate::template;
use crate::update::{self, Outcome};
use jiff::tz::TimeZone;
use serde::Serialize;
use std::fs;
use std::path::Path;

const YEAR_MS: i64 = 366 * 86_400_000;

/// How bad a check's result is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Nothing to do.
    Ok,
    /// Works, but something needs a look.
    Warn,
    /// Automations will not run correctly until it is fixed.
    Fail,
}

/// The result of one check.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Check {
    /// What was checked, like `daemon` or `automation:daily_summary`.
    pub id: String,
    /// How bad the result is.
    pub level: Level,
    /// What was found, in one line.
    pub summary: String,
    /// What to do about it.
    pub hint: Option<String>,
}

impl Check {
    fn ok(id: &str, summary: impl Into<String>) -> Check {
        Check {
            id: id.into(),
            level: Level::Ok,
            summary: summary.into(),
            hint: None,
        }
    }

    fn warn(id: &str, summary: impl Into<String>, hint: impl Into<String>) -> Check {
        Check {
            id: id.into(),
            level: Level::Warn,
            summary: summary.into(),
            hint: Some(hint.into()),
        }
    }

    fn fail(id: &str, summary: impl Into<String>, hint: impl Into<String>) -> Check {
        Check {
            level: Level::Fail,
            ..Check::warn(id, summary, hint)
        }
    }
}

/// Every check's result.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    /// No check failed. Warnings do not count.
    pub ok: bool,
    /// The results, in the order the checks ran.
    pub checks: Vec<Check>,
}

/// Runs every check. `online` also looks for a newer release.
pub fn run(online: bool) -> Report {
    let has_program = |name: &str| paths::on_path(name).is_some();
    let hc_path = hc::resolve();
    let mut checks = vec![hc_binary(hc_path.as_deref())];
    let terminals = hc_path.filter(|p| p.is_file()).map(|_| hc::list());
    if let Some(listing) = &terminals {
        checks.push(core(listing));
    }
    checks.extend(automations(
        &paths::templates_dir(),
        now_ms(),
        &TimeZone::system(),
        &has_program,
    ));
    checks.push(preferences(&config::path()));
    let cache = paths::cache_dir();
    checks.extend(state_files(&cache));
    checks.push(scheduler(&daemon::status(), env!("CARGO_PKG_VERSION")));
    if let Some(Ok(terminals)) = &terminals {
        checks.extend(run_records(&state::read_in(&cache), terminals));
    }
    checks.push(mod_install(update::mods_dir().as_deref()));
    checks.push(update_tools(&has_program));
    if online {
        checks.push(release(update::run(true, false)));
    }
    Report {
        ok: checks.iter().all(|c| c.level != Level::Fail),
        checks,
    }
}

/// The `hc` binary exists.
pub fn hc_binary(path: Option<&Path>) -> Check {
    match path {
        Some(p) if p.is_file() => Check::ok("hc", format!("hc is {}", paths::tilde(p))),
        Some(p) => Check::fail(
            "hc",
            format!("HCC_HC names {}, which is not a file", p.display()),
            "unset HCC_HC, or point it at the hc binary",
        ),
        None => Check::fail(
            "hc",
            "hc is not on PATH",
            "install herdr-core, or set HCC_HC to the hc binary",
        ),
    }
}

/// herdr-core answers a listing.
pub fn core(listing: &Result<Vec<Terminal>>) -> Check {
    match listing {
        Ok(ts) => Check::ok(
            "core",
            format!("herdr-core answers ({} hcc terminals)", ts.len()),
        ),
        Err(e) => Check::fail(
            "core",
            format!("herdr-core does not answer: {}", e.msg),
            "start herdr-core, then run `hc ls`",
        ),
    }
}

/// The first word of a shell line that is not a `NAME=value` assignment.
fn program_of(command: &str) -> Option<String> {
    let is_assignment = |w: &String| {
        w.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    };
    shell_words::split(command)
        .ok()?
        .into_iter()
        .find(|w| !is_assignment(w))
}

/// The templates folder, and each automation in it.
pub fn automations(
    dir: &Path,
    now: i64,
    tz: &TimeZone,
    has_program: &dyn Fn(&str) -> bool,
) -> Vec<Check> {
    if !dir.is_dir() {
        return vec![Check::warn(
            "automations",
            format!("{} does not exist", paths::tilde(dir)),
            "create an automation with `hcc add`",
        )];
    }
    let autos = template::load_all(dir);
    let enabled = autos.iter().filter(|a| a.runnable()).count();
    let mut out = vec![Check::ok(
        "automations",
        format!(
            "{} automations in {}, {enabled} enabled and valid",
            autos.len(),
            paths::tilde(dir)
        ),
    )];
    for a in &autos {
        let id = format!("automation:{}", a.name);
        let fix = format!("hcc edit {}", a.name);
        if let Some(e) = &a.error {
            out.push(Check::fail(&id, format!("{} is invalid: {e}", a.name), fix));
            continue;
        }
        if !a.cwd_path().is_dir() {
            out.push(Check::fail(
                &id,
                format!("{}: folder not found: {}", a.name, a.cwd),
                fix,
            ));
            continue;
        }
        let found = match program_of(&a.command) {
            Some(p) if p.contains('/') => paths::expand(&p).is_file().then_some(()).ok_or(p),
            Some(p) => has_program(&p).then_some(()).ok_or(p),
            None => Ok(()),
        };
        if let Err(program) = found {
            out.push(Check::warn(
                &id,
                format!("{}: {program} is not on this shell's PATH", a.name),
                "install it, or check the PATH that herdr-core gives its terminals",
            ));
        }
        let fires = a
            .cron
            .as_ref()
            .and_then(|c| c.next(now, tz))
            .is_some_and(|t| t - now <= YEAR_MS);
        if a.enabled && !fires {
            out.push(Check::warn(
                &id,
                format!(
                    "{}: the schedule {:?} does not fire in the next year",
                    a.name, a.cron_text
                ),
                fix,
            ));
        }
    }
    out
}

/// `hcc.json` parses and has no unknown keys.
pub fn preferences(path: &Path) -> Check {
    let shown = paths::tilde(path);
    if !path.exists() {
        return Check::ok("config", format!("no {shown}; built-in defaults apply"));
    }
    match config::load_from(path) {
        Err(e) => Check::fail("config", e.msg, format!("fix the JSON in {shown}")),
        Ok(c) if !c.unknown.is_empty() => Check::warn(
            "config",
            format!("{shown} has unknown keys: {}", c.unknown.join(", ")),
            "remove them, or correct their spelling",
        ),
        Ok(_) => Check::ok("config", format!("{shown} is valid")),
    }
}

/// The cache folder takes writes, and `state.json` can be read.
pub fn state_files(dir: &Path) -> Vec<Check> {
    let shown = paths::tilde(dir);
    let probe = dir.join(format!(".doctor-{}", std::process::id()));
    let writable = fs::create_dir_all(dir).and_then(|_| fs::write(&probe, ""));
    let _ = fs::remove_file(&probe);
    if let Err(e) = writable {
        return vec![Check::fail(
            "state",
            format!("cannot write to {shown}: {e}"),
            "check the folder's owner and permissions",
        )];
    }
    let mut out = vec![match state::load_in(dir) {
        Loaded::Missing => Check::ok("state", format!("no run history yet in {shown}")),
        Loaded::Ok(s) => Check::ok(
            "state",
            format!("run history for {} automations in {shown}", s.runs.len()),
        ),
        Loaded::Bad(why) => Check::fail(
            "state",
            format!("{shown}/state.json is unusable: {why}"),
            "the next run moves it to state.json.bad and starts an empty history",
        ),
    }];
    if state::bad_path(dir).exists() {
        out.push(Check::warn(
            "state-backup",
            format!("{shown}/state.json.bad holds a state file that could not be read"),
            "look at it, then delete it",
        ));
    }
    out
}

/// The daemon runs, on this binary's version.
pub fn scheduler(status: &StatusInfo, version: &str) -> Check {
    if !status.running {
        return Check::warn(
            "daemon",
            "the daemon is not running; scheduled runs do not start",
            "hcc daemon start",
        );
    }
    match status.version.as_deref() {
        Some(v) if v == version => Check::ok(
            "daemon",
            format!(
                "the daemon runs hcc {v} (pid {})",
                status.pid.unwrap_or_default()
            ),
        ),
        other => Check::warn(
            "daemon",
            format!(
                "the daemon runs hcc {}, but this is hcc {version}",
                other.unwrap_or("of an unknown version")
            ),
            "hcc daemon restart",
        ),
    }
}

/// Run records and hc terminals agree.
pub fn run_records(state: &State, terminals: &[Terminal]) -> Vec<Check> {
    let mut out = vec![];
    for (name, run) in state.live() {
        let known = run
            .terminal
            .as_ref()
            .is_some_and(|a| terminals.iter().any(|t| &t.address == a));
        if !known {
            out.push(Check::warn(
                &format!("run:{name}"),
                format!(
                    "{name} is marked running, but herdr-core has no terminal {}",
                    run.terminal.as_deref().unwrap_or("for it")
                ),
                format!("hcc stop {name}"),
            ));
        }
    }
    let orphans: Vec<&str> = terminals
        .iter()
        .filter(|t| {
            t.labels
                .get(hc::LABEL_RUN)
                .is_none_or(|id| state.find(id).is_none())
        })
        .map(|t| t.address.as_str())
        .collect();
    if !orphans.is_empty() {
        out.push(Check::warn(
            "terminals",
            format!(
                "{} hcc terminals have no run record: {}",
                orphans.len(),
                orphans.join(", ")
            ),
            "close each one with `hc rm <address>`",
        ));
    }
    if out.is_empty() {
        out.push(Check::ok("runs", "run records and hcc terminals agree"));
    }
    out
}

/// The herdr-app mod. `mods` is the mods folder, when herdr-app is set up.
pub fn mod_install(mods: Option<&Path>) -> Check {
    let Some(mods) = mods else {
        return Check::ok("mod", "herdr-app is not set up here; no mod to install");
    };
    let dest = mods.join(update::MOD_NAME);
    let shown = paths::tilde(&dest);
    if dest.is_symlink() {
        return match fs::canonicalize(&dest) {
            Ok(to) => Check::ok("mod", format!("the mod is linked to {}", paths::tilde(&to))),
            Err(_) => Check::warn(
                "mod",
                format!("{shown} is a link to a folder that is gone"),
                "run `./install.sh --dev` in a checkout, or `hcc update --force`",
            ),
        };
    }
    if dest.join("main.js").is_file() {
        Check::ok("mod", format!("the mod is installed in {shown}"))
    } else {
        Check::warn(
            "mod",
            format!("the mod is not installed in {shown}"),
            "hcc update --force",
        )
    }
}

/// The programs `hcc update` calls.
pub fn update_tools(has_program: &dyn Fn(&str) -> bool) -> Check {
    let mut missing: Vec<&str> = ["curl", "tar"]
        .into_iter()
        .filter(|p| !has_program(p))
        .collect();
    if !has_program("sha256sum") && !has_program("shasum") {
        missing.push("sha256sum or shasum");
    }
    if missing.is_empty() {
        Check::ok(
            "update-tools",
            "curl, tar and a checksum tool are installed",
        )
    } else {
        Check::warn(
            "update-tools",
            format!("`hcc update` needs: {}", missing.join(", ")),
            "install them with the system package manager",
        )
    }
}

/// Whether a newer release exists.
pub fn release(found: Result<Outcome>) -> Check {
    match found {
        Ok(o) if o.newer => Check::warn(
            "release",
            format!("hcc {} is available; this is hcc {}", o.latest, o.current),
            "hcc update",
        ),
        Ok(o) => Check::ok(
            "release",
            format!("hcc {} is the latest release", o.current),
        ),
        Err(e) => Check::warn(
            "release",
            format!("could not look for a release: {}", e.msg),
            "check the network, then run `hcc update --check`",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::state::{Run, Status};
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hcc-doctor-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn levels(checks: &[Check]) -> Vec<(&str, Level)> {
        checks.iter().map(|c| (c.id.as_str(), c.level)).collect()
    }

    #[test]
    fn hc_and_core() {
        let d = tmp("hc");
        let bin = d.join("hc");
        fs::write(&bin, "").unwrap();
        assert_eq!(hc_binary(Some(&bin)).level, Level::Ok);
        assert_eq!(hc_binary(Some(&d.join("gone"))).level, Level::Fail);
        assert_eq!(hc_binary(None).level, Level::Fail);
        assert_eq!(core(&Ok(vec![])).level, Level::Ok);
        assert_eq!(core(&Err(Error::new("refused"))).level, Level::Fail);
    }

    #[test]
    fn automations_are_checked_one_by_one() {
        let d = tmp("autos");
        let cwd = d.to_string_lossy();
        let file = |name: &str, command: &str, cron: &str, cwd: &str| {
            let text = format!("---\ncommand: {command}\n_cron: {cron}\n_cwd: {cwd}\n---\nGo.\n");
            fs::write(d.join(format!("{name}.md")), text).unwrap();
        };
        file("good", "claude --model sonnet", "@daily", &cwd);
        file("env", "FOO=1 claude", "@daily", &cwd);
        file("badcron", "claude", "15 8 *", &cwd);
        file("nodir", "claude", "@daily", "/no/such/folder/here");
        file("noprog", "my-agent --fast", "@daily", &cwd);
        file("never", "claude", "0 0 30 2 *", &cwd);
        fs::write(d.join("plain.md"), "---\ncommand: x\n---\nA template.\n").unwrap();

        let has = |p: &str| p == "claude";
        let now = jiff::Timestamp::now().as_millisecond();
        let got = automations(&d, now, &TimeZone::UTC, &has);
        assert_eq!(
            levels(&got),
            [
                ("automations", Level::Ok),
                ("automation:badcron", Level::Fail),
                ("automation:never", Level::Warn),
                ("automation:nodir", Level::Fail),
                ("automation:noprog", Level::Warn),
            ]
        );
        assert!(got[0].summary.starts_with("6 automations"));
        assert_eq!(
            levels(&automations(&d.join("gone"), now, &TimeZone::UTC, &has)),
            [("automations", Level::Warn)]
        );
    }

    #[test]
    fn preferences_file() {
        let d = tmp("config");
        let p = d.join("hcc.json");
        assert_eq!(preferences(&p).level, Level::Ok);
        fs::write(&p, r#"{"defaults": {"cwd": "~"}}"#).unwrap();
        assert_eq!(preferences(&p).level, Level::Ok);
        fs::write(&p, r#"{"defaults": {"colour": "red"}}"#).unwrap();
        assert_eq!(preferences(&p).level, Level::Warn);
        fs::write(&p, "{").unwrap();
        assert_eq!(preferences(&p).level, Level::Fail);
    }

    #[test]
    fn state_folder() {
        let d = tmp("state");
        assert_eq!(levels(&state_files(&d)), [("state", Level::Ok)]);
        fs::write(state::state_path(&d), "nope").unwrap();
        fs::write(state::bad_path(&d), "older").unwrap();
        assert_eq!(
            levels(&state_files(&d)),
            [("state", Level::Fail), ("state-backup", Level::Warn)]
        );
        let file = d.join("a-file");
        fs::write(&file, "").unwrap();
        assert_eq!(levels(&state_files(&file)), [("state", Level::Fail)]);
    }

    #[test]
    fn daemon_state_and_version() {
        let off = StatusInfo::default();
        assert_eq!(scheduler(&off, "1.0.0").level, Level::Warn);
        let on = StatusInfo {
            running: true,
            version: Some("1.0.0".into()),
            pid: Some(7),
            ..StatusInfo::default()
        };
        assert_eq!(scheduler(&on, "1.0.0").level, Level::Ok);
        let stale = scheduler(&on, "1.1.0");
        assert_eq!(
            (stale.level, stale.hint.as_deref()),
            (Level::Warn, Some("hcc daemon restart"))
        );
    }

    #[test]
    fn records_against_terminals() {
        let term = |addr: &str, run: &str| Terminal {
            address: addr.into(),
            labels: [(hc::LABEL_RUN.to_string(), run.to_string())].into(),
            ..Terminal::default()
        };
        let mut s = State::default();
        s.record(
            "a",
            Run {
                id: "a-1".into(),
                status: Status::Running,
                terminal: Some("t1".into()),
                ..Run::default()
            },
        );
        assert_eq!(
            levels(&run_records(&s, &[term("t1", "a-1")])),
            [("runs", Level::Ok)]
        );
        assert_eq!(
            levels(&run_records(&s, &[term("t9", "gone-1")])),
            [("run:a", Level::Warn), ("terminals", Level::Warn)]
        );
    }

    #[test]
    fn mod_and_tools() {
        assert_eq!(mod_install(None).level, Level::Ok);
        let mods = tmp("mods");
        assert_eq!(mod_install(Some(&mods)).level, Level::Warn);
        let dest = mods.join(update::MOD_NAME);
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("main.js"), "").unwrap();
        assert_eq!(mod_install(Some(&mods)).level, Level::Ok);

        assert_eq!(update_tools(&|_| true).level, Level::Ok);
        let no_curl = update_tools(&|p| p != "curl" && p != "sha256sum");
        assert_eq!(no_curl.level, Level::Warn);
        assert!(no_curl.summary.ends_with("needs: curl"));
    }

    #[test]
    fn newer_release() {
        let outcome = |newer| Outcome {
            current: "0.1.0".into(),
            latest: "0.2.0".into(),
            newer,
            updated: false,
            r#mod: None,
            restarted: false,
        };
        assert_eq!(release(Ok(outcome(true))).level, Level::Warn);
        assert_eq!(release(Ok(outcome(false))).level, Level::Ok);
        assert_eq!(release(Err(Error::new("offline"))).level, Level::Warn);
    }
}
