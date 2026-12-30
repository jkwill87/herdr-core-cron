//! Runs the built `hcc` against a temp home and a stub `hc`.

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

// Knows one live terminal, t1. Every other address is not found.
const STUB_HC: &str = r#"#!/bin/sh
sub=$1
shift
case $sub in
  ls) echo '{"terminals":[]}' ;;
  run) echo '{"address":"t1","state":"live","labels":{}}' ;;
  get)
    if [ "$2" = t1 ]; then
      echo '{"address":"t1","state":"live"}'
    else
      echo '{"error":{"kind":"not_found","message":"no such terminal"}}'
      exit 1
    fi ;;
  kill | rm) echo '{}' ;;
  *) exit 1 ;;
esac
"#;

struct Env {
    root: PathBuf,
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        let last = self.stdout.trim().lines().last().unwrap_or("");
        serde_json::from_str(last).unwrap_or_else(|e| panic!("not JSON ({e}): {:?}", self.stdout))
    }
}

impl Env {
    fn new(name: &str) -> Env {
        let root = std::env::temp_dir().join(format!("hcc-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        let hc = root.join("hc");
        fs::write(&hc, STUB_HC).unwrap();
        fs::set_permissions(&hc, fs::Permissions::from_mode(0o755)).unwrap();
        Env { root }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_hcc"));
        c.args(args)
            .env("HOME", self.root.join("home"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("HCC_HC", self.root.join("hc"))
            .stdin(Stdio::null());
        c
    }

    fn hcc(&self, args: &[&str]) -> Out {
        let o = self.command(args).output().unwrap();
        Out {
            code: o.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    /// Runs with `--json`, expects success, and returns the parsed output.
    fn ok(&self, args: &[&str]) -> Value {
        let o = self.hcc(&[args, &["--json"]].concat());
        assert_eq!(o.code, 0, "{args:?}: {} {}", o.stdout, o.stderr);
        o.json()
    }

    /// Runs with `--json`, expects exit 1, and returns the error object.
    fn err(&self, args: &[&str]) -> Value {
        let o = self.hcc(&[args, &["--json"]].concat());
        assert_eq!(o.code, 1, "{args:?}: {} {}", o.stdout, o.stderr);
        o.json()["error"].clone()
    }

    fn add(&self, name: &str) -> Value {
        let cwd = self.root.join("work");
        self.ok(&[
            "add",
            name,
            "--description",
            "Daily summary",
            "--cron",
            "15 8 * * 1-5",
            "--cwd",
            &cwd.to_string_lossy(),
            "--agent",
            "claude",
            "--model",
            "sonnet",
            "--prompt",
            "List the commits.",
        ])
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn an_automation_from_add_to_rm() {
    let e = Env::new("lifecycle");
    assert!(e.hcc(&[]).stdout.starts_with("no automations in "));

    let a = e.add("daily");
    assert_eq!(a["name"], "daily");
    assert_eq!(a["command"], "claude --model sonnet");
    assert_eq!(a["agent"]["kind"], "claude");
    assert_eq!(a["agent"]["model"], "sonnet");
    assert_eq!(a["timeout"], "1h");
    assert_eq!(a["schedule"]["next"].as_array().unwrap().len(), 1);
    assert_eq!(a["run"], Value::Null);
    assert!(a.get("prompt").is_none());
    assert_eq!(
        e.err(&["add", "daily", "--description", "x"])["field"],
        "name"
    );

    let ls = e.ok(&["ls"]);
    assert_eq!(ls["automations"].as_array().unwrap().len(), 1);
    assert_eq!(ls["daemon"]["running"], false);
    assert_eq!(ls["version"], env!("CARGO_PKG_VERSION"));
    assert!(
        e.hcc(&["ls"])
            .stdout
            .starts_with("- daily: never run, scheduled for ")
    );

    let show = e.ok(&["show", "daily"]);
    assert_eq!(show["prompt"], "List the commits.");
    assert_eq!(show["schedule"]["next"].as_array().unwrap().len(), 3);
    let text = e.hcc(&["show", "daily"]).stdout;
    assert!(text.contains("  next runs    "), "{text}");
    assert!(text.ends_with("\n\nList the commits.\n"), "{text}");

    let bad = e.err(&["edit", "daily", "--cron", "15 8 *"]);
    assert_eq!(bad["field"], "cron");
    assert!(bad["message"].as_str().unwrap().contains("5 fields"));
    let edited = e.ok(&["edit", "daily", "--effort", "high", "--window", "never"]);
    assert_eq!(edited["command"], "claude --model sonnet --effort high");
    assert_eq!(edited["window"], "never");

    let off = e.ok(&["disable", "daily"]);
    assert_eq!(off["enabled"], false);
    assert_eq!(off["schedule"]["next"], serde_json::json!([]));
    assert_eq!(e.ok(&["enable", "daily"])["enabled"], true);

    assert_eq!(e.ok(&["rename", "daily", "morning"])["name"], "morning");
    assert_eq!(e.err(&["show", "daily"])["field"], "name");
    assert_eq!(e.err(&["rename", "morning", "Bad Name"])["field"], "name");

    assert_eq!(e.hcc(&["rm", "morning"]).code, 1);
    assert_eq!(e.ok(&["rm", "morning", "--yes"])["removed"], "morning");
    assert_eq!(e.ok(&["ls"])["automations"], serde_json::json!([]));
}

#[test]
fn a_run_from_start_to_stop() {
    let e = Env::new("runs");
    e.add("daily");
    assert_eq!(e.ok(&["history"])["runs"], serde_json::json!([]));
    assert!(
        e.err(&["stop", "daily"])["message"]
            .as_str()
            .unwrap()
            .contains("not running")
    );

    let run = e.ok(&["run", "daily"]);
    assert_eq!(run["status"], "running");
    assert_eq!(run["trigger"], "manual");
    assert_eq!(run["terminal"], "t1");
    assert!(run.get("saw_status").is_none());
    let again = e.err(&["run", "daily"]);
    assert!(
        again["message"]
            .as_str()
            .unwrap()
            .contains("already running")
    );

    let a = &e.ok(&["ls"])["automations"][0];
    assert_eq!(a["running"], true);
    assert_eq!(a["run"]["id"], run["id"]);
    assert_eq!(a["log"]["terminal"], "t1");
    let busy = e.err(&["rename", "daily", "other"]);
    assert!(busy["message"].as_str().unwrap().contains("hcc stop daily"));

    let stopped = e.ok(&["stop", "daily"]);
    assert_eq!(stopped["status"], "cancelled");
    assert_eq!(stopped["detail"], "stopped by user");
    assert!(stopped["ended_at"].is_i64());
    e.err(&["stop", "daily"]);

    let history = e.ok(&["history", "daily"]);
    assert_eq!(history["name"], "daily");
    assert_eq!(history["runs"][0]["name"], "daily");
    assert_eq!(history["runs"][0]["status"], "cancelled");
    let text = e.hcc(&["history", "-n", "5"]).stdout;
    assert!(text.starts_with("daily  cancelled  manual "), "{text}");
    assert!(text.trim_end().ends_with(": stopped by user"), "{text}");

    // Renaming carries the history; removing deletes it.
    e.ok(&["rename", "daily", "morning"]);
    assert_eq!(
        e.ok(&["history", "morning"])["runs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    e.ok(&["rm", "morning", "--yes"]);
    assert_eq!(e.ok(&["history"])["runs"], serde_json::json!([]));
}

#[test]
fn doctor_reports_and_sets_the_exit_code() {
    let e = Env::new("doctor");
    e.add("daily");
    let level = |report: &Value, id: &str| {
        let checks = report["checks"].as_array().unwrap();
        let c = checks.iter().find(|c| c["id"] == id);
        c.unwrap_or_else(|| panic!("no check {id} in {report}"))["level"].clone()
    };

    let report = e.ok(&["doctor"]);
    assert_eq!(report["ok"], true);
    for id in [
        "hc",
        "core",
        "automations",
        "config",
        "state",
        "runs",
        "mod",
    ] {
        assert_eq!(level(&report, id), "ok", "{id}");
    }
    assert_eq!(level(&report, "daemon"), "warn");
    let text = e.hcc(&["doctor"]).stdout;
    assert!(text.contains("\n      fix: hcc daemon start\n"), "{text}");
    assert!(text.contains("\n0 failed, "), "{text}");

    // A state file that does not parse fails the check and is kept, not overwritten.
    let state = e.root.join("cache/hcc/state.json");
    fs::write(&state, "{ broken").unwrap();
    let o = e.hcc(&["doctor", "--json"]);
    assert_eq!(o.code, 1);
    assert_eq!(level(&o.json(), "state"), "fail");
    e.ok(&["run", "daily"]);
    assert_eq!(
        fs::read_to_string(e.root.join("cache/hcc/state.json.bad")).unwrap(),
        "{ broken"
    );
    let report = e.ok(&["doctor"]);
    assert_eq!(level(&report, "state-backup"), "warn");
    // The stub lists no terminals, so the running run has none.
    assert_eq!(level(&report, "run:daily"), "warn");

    let o = e
        .command(&["doctor", "--json"])
        .env("HCC_HC", e.root.join("missing"))
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(report["ok"], false);
    assert_eq!(level(&report, "hc"), "fail");
}

#[test]
fn the_other_commands() {
    let e = Env::new("misc");
    let status = e.hcc(&["daemon", "status", "--json"]);
    assert_eq!(status.code, 3);
    assert_eq!(status.json()["running"], false);
    assert_eq!(e.hcc(&["daemon", "status"]).stdout, "daemon not running\n");

    let config = e.ok(&["config"]);
    assert_eq!(config["exists"], false);
    assert_eq!(config["defaults"], serde_json::json!({}));

    let zsh = e.hcc(&["completions", "zsh"]);
    assert_eq!(zsh.code, 0);
    assert!(zsh.stdout.starts_with("#compdef hcc"));

    let old = e.root.join("automations.json");
    fs::write(
        &old,
        r#"{"automations":[{"name":"Weekly Report","cron":"@weekly","cwd":"~","prompt":"Go"}]}"#,
    )
    .unwrap();
    let old = old.to_string_lossy();
    let dry = e.ok(&["import", &old, "--dry-run"]);
    assert_eq!(dry[0]["name"], "weekly_report");
    assert_eq!(dry[0]["status"], "would create");
    assert_eq!(e.ok(&["ls"])["automations"], serde_json::json!([]));
    assert_eq!(e.ok(&["import", &old])[0]["status"], "created");
    assert_eq!(
        e.ok(&["show", "weekly_report"])["schedule"]["cron"],
        "@weekly"
    );

    // Without --json, errors go to stderr as text.
    let missing = e.hcc(&["show", "nope"]);
    assert_eq!(
        (
            missing.code,
            missing.stdout.as_str(),
            missing.stderr.as_str()
        ),
        (1, "", "hcc: no automation named nope\n")
    );
}
