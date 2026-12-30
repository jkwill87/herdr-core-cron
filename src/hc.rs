//! Typed calls to the `hc` CLI (`--json`), and its event stream.

use crate::error::{Error, Result};
use crate::paths;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// The label every hcc run carries, for one event subscription.
pub const LABEL: &str = "hcc";
/// The label naming the automation.
pub const LABEL_NAME: &str = "hcc_name";
/// The label naming the run.
pub const LABEL_RUN: &str = "hcc_run";

/// What hcc needs from an `hc` terminal.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Terminal {
    /// `t7`.
    pub address: String,
    /// `live` or `finished`.
    pub state: String,
    /// Labels set at launch.
    pub labels: BTreeMap<String, String>,
    /// The agent's OSC 7501 report.
    pub status: Option<Status>,
    /// Goes up each time the status leaves `working`.
    pub turn: u64,
    /// The agent ever reported status.
    pub reported: bool,
    /// The program's exit code.
    pub exit_code: Option<i32>,
    /// Why the program ended.
    pub reason: Option<String>,
    /// A template first message that was not sent.
    pub first_message: Option<FirstMessage>,
}

/// One OSC 7501 record.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "StatusRepr")]
pub struct Status {
    /// idle, working, done, blocked or error.
    pub state: String,
    /// The agent's own words, like "trust this folder".
    pub msg: Option<String>,
}

/// hc sends a status as an object or as the bare word.
#[derive(Deserialize)]
#[serde(untagged)]
enum StatusRepr {
    Word(String),
    Full {
        #[serde(default)]
        state: String,
        #[serde(default)]
        msg: Option<String>,
    },
}

impl From<StatusRepr> for Status {
    fn from(r: StatusRepr) -> Self {
        match r {
            StatusRepr::Word(state) => Status { state, msg: None },
            StatusRepr::Full { state, msg } => Status { state, msg },
        }
    }
}

/// Whether a template's first message went in.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct FirstMessage {
    /// It was typed in.
    pub sent: bool,
    /// Why not.
    pub reason: Option<String>,
}

impl Terminal {
    /// The program is still running.
    pub fn is_live(&self) -> bool {
        self.state == "live"
    }

    /// On another host, like `node/t2z`. That host's hcc keeps its run records.
    pub fn is_remote(&self) -> bool {
        self.address.contains('/')
    }

    /// The agent's status word, or "".
    pub fn status_word(&self) -> &str {
        self.status.as_ref().map(|s| s.state.as_str()).unwrap_or("")
    }
}

static PROGRAM: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Uses this `hc` binary for every call (the daemon's PATH may not include it).
pub fn set_program(path: PathBuf) {
    let _ = PROGRAM.set(path);
}

/// The `hc` binary in use: `HCC_HC` if set, else the first `hc` on PATH.
pub fn resolve() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("HCC_HC") {
        return Some(p.into());
    }
    paths::on_path("hc")
}

/// The `hc` binary calls go to: the one from [`set_program`], else [`resolve`].
pub fn program() -> Option<PathBuf> {
    PROGRAM.get().cloned().or_else(resolve)
}

fn hc() -> Command {
    match PROGRAM.get() {
        Some(p) => Command::new(p),
        None => Command::new(std::env::var_os("HCC_HC").unwrap_or_else(|| "hc".into())),
    }
}

/// hc's `{"error": {"kind", "message"}}`, as (kind, message). Other lines may come before it.
fn hc_error(out: &[u8]) -> Option<(String, String)> {
    let text = String::from_utf8_lossy(out);
    text.lines().rev().find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        let e = v.get("error")?;
        let s = |k: &str, d: &str| e.get(k).and_then(Value::as_str).unwrap_or(d).to_string();
        Some((s("kind", ""), s("message", "hc failed")))
    })
}

/// Runs hc; on failure returns (kind, message).
fn call_raw(args: &[&str]) -> std::result::Result<Vec<u8>, (String, String)> {
    // `--json` goes right after the subcommand: anything after `--` belongs to the program.
    let (sub, rest) = args
        .split_first()
        .map_or((None, args), |(s, r)| (Some(*s), r));
    let out = hc()
        .args(sub)
        .arg("--json")
        .args(rest)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| (String::new(), format!("cannot run hc: {e}")))?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    Err(hc_error(&out.stdout)
        .or_else(|| hc_error(&out.stderr))
        .unwrap_or_else(|| {
            (
                String::new(),
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            )
        }))
}

fn call(args: &[&str]) -> Result<Vec<u8>> {
    call_raw(args)
        .map_err(|(_, msg)| Error::new(format!("hc {}: {msg}", args.first().unwrap_or(&""))))
}

fn call_json<T: DeserializeOwned>(args: &[&str]) -> Result<T> {
    Ok(serde_json::from_slice(&call(args)?)?)
}

/// One terminal, or `None` if hc has no such terminal.
pub fn get(address: &str) -> Result<Option<Terminal>> {
    match call_raw(&["get", address]) {
        Ok(out) => Ok(Some(serde_json::from_slice(&out)?)),
        Err((kind, _)) if kind == "not_found" => Ok(None),
        Err((_, msg)) => Err(Error::new(format!("hc get: {msg}"))),
    }
}

/// Every hcc terminal on this host, finished ones too.
pub fn list() -> Result<Vec<Terminal>> {
    #[derive(Deserialize)]
    struct Listing {
        terminals: Vec<Terminal>,
    }
    let label = format!("{LABEL}=1");
    let all = call_json::<Listing>(&["ls", "--all", "--label", &label])?.terminals;
    Ok(all.into_iter().filter(|t| !t.is_remote()).collect())
}

/// Starts template `name` in `cwd` in the background, labelled for tracking.
pub fn launch(name: &str, cwd: &Path, run_id: &str) -> Result<Terminal> {
    let cwd = cwd.to_string_lossy();
    let labels = [
        format!("{LABEL}=1"),
        format!("{LABEL_NAME}={name}"),
        format!("{LABEL_RUN}={run_id}"),
    ];
    let mut args = vec!["run", "--bg", "--no-parent", "--cwd", &cwd];
    for l in &labels {
        args.extend(["--label", l]);
    }
    args.extend(["--", name]);
    call_json(&args)
}

/// Starts `argv` as a kept, named terminal (the daemon).
pub fn launch_kept(name: &str, argv: &[&str]) -> Result<Terminal> {
    let mut args = vec!["run", "--bg", "--keep", "--no-parent", "--name", name, "--"];
    args.extend(argv);
    call_json(&args)
}

/// Ends a terminal's program.
pub fn kill(address: &str) -> Result<()> {
    call(&["kill", address]).map(drop)
}

/// Removes a finished terminal.
pub fn rm(address: &str) -> Result<()> {
    call(&["rm", address]).map(drop)
}

/// Starts `hc events` and a thread that reads it. `filter` is like `["--label", "hcc=1"]`.
/// `send` gets each line, then `None` when the stream ends; returning false stops the reader.
pub fn events(
    filter: &[&str],
    mut send: impl FnMut(Option<String>) -> bool + Send + 'static,
) -> Result<Child> {
    let mut child = hc()
        .arg("events")
        .args(filter)
        .arg("--json")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::new(format!("cannot run hc events: {e}")))?;
    let out = child.stdout.take();
    std::thread::spawn(move || {
        if let Some(out) = out {
            for line in BufReader::new(out)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if !send(Some(line)) {
                    return;
                }
            }
        }
        send(None);
    });
    Ok(child)
}

/// Ends an `hc events` child started by [`events`].
pub fn stop_events(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// The argv for `hc attach`.
pub fn attach_command(address: &str) -> Command {
    let mut c = hc();
    c.args(["attach", address]);
    c
}

/// One line of `hc events` output.
#[derive(Debug)]
pub enum Event {
    /// The first line, or a fresh one after `missed`: the matching terminals now.
    Snapshot(Vec<Terminal>),
    /// A fact about one terminal changed.
    Changed {
        /// created, finished, removed, status, turn, labels, ...
        kind: String,
        /// Its address.
        terminal: String,
    },
    /// Nothing changed; the stream is alive.
    Heartbeat,
}

/// Parses one `hc events` line; `None` for lines hcc doesn't use.
pub fn parse_event(line: &str) -> Option<Event> {
    let v: Value = serde_json::from_str(line).ok()?;
    let snapshot = |v: &Value| -> Option<Event> {
        let ts = v.get("terminals")?.as_array()?;
        Some(Event::Snapshot(
            ts.iter()
                .filter_map(|t| serde_json::from_value(t.clone()).ok())
                .collect(),
        ))
    };
    match v.get("method").and_then(Value::as_str) {
        None => snapshot(&v),
        Some("missed") => snapshot(v.get("params")?),
        Some("heartbeat") => Some(Event::Heartbeat),
        Some("event") => {
            let p = v.get("params")?;
            Some(Event::Changed {
                kind: p.get("type")?.as_str()?.to_string(),
                terminal: p.get("terminal")?.as_str()?.to_string(),
            })
        }
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_event_lines() {
        let snap = r#"{"seq":3,"terminals":[{"address":"t1","state":"live","labels":{"hcc":"1"},"turn":2,"status":{"state":"idle"}}]}"#;
        match parse_event(snap) {
            Some(Event::Snapshot(ts)) => {
                assert_eq!(
                    (ts[0].address.as_str(), ts[0].turn, ts[0].status_word()),
                    ("t1", 2, "idle")
                );
            }
            other => panic!("{other:?}"),
        }
        let ev =
            r#"{"method":"event","params":{"seq":4,"type":"status","terminal":"t1","data":{}}}"#;
        assert!(
            matches!(parse_event(ev), Some(Event::Changed { kind, terminal }) if kind == "status" && terminal == "t1")
        );
        assert!(matches!(
            parse_event(r#"{"method":"heartbeat","params":{"seq":4}}"#),
            Some(Event::Heartbeat)
        ));
        let missed = r#"{"method":"missed","params":{"seq":9,"terminals":[]}}"#;
        assert!(matches!(parse_event(missed), Some(Event::Snapshot(ts)) if ts.is_empty()));
        assert!(parse_event("not json").is_none());
    }

    #[test]
    fn status_is_an_object_or_a_word() {
        let t: Terminal =
            serde_json::from_str(r#"{"status":{"app":"codex","state":"done"}}"#).unwrap();
        assert_eq!(t.status_word(), "done");
        let t: Terminal = serde_json::from_str(r#"{"status":"working"}"#).unwrap();
        assert_eq!(t.status_word(), "working");
        let t: Terminal = serde_json::from_str(r#"{"status":null}"#).unwrap();
        assert_eq!(t.status_word(), "");
    }

    #[test]
    fn errors_are_found_after_other_output() {
        let out = b"hc: starting directly\n{\"error\":{\"kind\":\"unavailable\",\"message\":\"core did not start\"}}\n";
        assert_eq!(
            hc_error(out),
            Some(("unavailable".into(), "core did not start".into()))
        );
        assert_eq!(hc_error(b"plain text"), None);
    }
}
