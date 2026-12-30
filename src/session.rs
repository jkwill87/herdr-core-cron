//! Finds the agent session a run created, so a closed run can be resumed.
//! Matches on the agent's own session files: folder, start time and first prompt line.

use crate::paths;
use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const SLACK_MS: i64 = 5_000;
const MAX_LINES: usize = 400;

/// The session id for a run of `agent` in `cwd` that started at `since_ms`.
pub fn find(agent: &str, cwd: &Path, since_ms: i64, prompt: Option<&str>) -> Option<String> {
    let cwd = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let needle = prompt.and_then(needle);
    match agent {
        "claude" => claude(&claude_home(), &cwd, since_ms, needle.as_deref()),
        "codex" => codex(&codex_home(), &cwd, since_ms, needle.as_deref()),
        _ => None,
    }
}

/// The first non-empty prompt line, at most 60 characters, to match against.
fn needle(prompt: &str) -> Option<String> {
    let line = prompt.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().take(60).collect())
}

fn claude_home() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| paths::home().join(".claude"))
}

fn codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| paths::home().join(".codex"))
}

fn modified_ms(p: &Path) -> i64 {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `.jsonl` files in `dir` touched since `since_ms`, oldest first.
fn recent(dir: &Path, since_ms: i64) -> Vec<PathBuf> {
    let mut files: Vec<(i64, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .map(|p| (modified_ms(&p), p))
        .filter(|(m, _)| *m >= since_ms - SLACK_MS)
        .collect();
    files.sort();
    files.into_iter().map(|(_, p)| p).collect()
}

fn lines(p: &Path) -> impl Iterator<Item = Value> {
    let file = fs::File::open(p).ok();
    file.into_iter()
        .flat_map(|f| {
            BufReader::new(f)
                .lines()
                .map_while(Result::ok)
                .take(MAX_LINES)
        })
        .filter_map(|l| serde_json::from_str(&l).ok())
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Claude Code's project folder name: every character outside `[A-Za-z0-9]` becomes `-`.
fn claude_slug(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn claude(home: &Path, cwd: &Path, since_ms: i64, needle: Option<&str>) -> Option<String> {
    let dir = home.join("projects").join(claude_slug(cwd));
    recent(&dir, since_ms).into_iter().find_map(|p| {
        let first_user =
            lines(&p).find(|v| v.get("type").and_then(Value::as_str) == Some("user"))?;
        let text = text_of(first_user.pointer("/message/content")?);
        needle
            .is_none_or(|n| text.contains(n))
            .then(|| p.file_stem()?.to_str().map(String::from))?
    })
}

/// Codex keeps sessions in `sessions/YYYY/MM/DD`, by local date.
fn codex_day_dir(home: &Path, ms: i64) -> Option<PathBuf> {
    let d = jiff::tz::TimeZone::system()
        .to_datetime(jiff::Timestamp::from_millisecond(ms).ok()?)
        .date();
    Some(
        home.join("sessions")
            .join(format!("{:04}", d.year()))
            .join(format!("{:02}", d.month()))
            .join(format!("{:02}", d.day())),
    )
}

fn codex(home: &Path, cwd: &Path, since_ms: i64, needle: Option<&str>) -> Option<String> {
    // A run that crosses midnight has its session file in the start day's folder.
    let mut days = vec![];
    for ms in [since_ms, jiff::Timestamp::now().as_millisecond()] {
        let dir = codex_day_dir(home, ms)?;
        if !days.contains(&dir) {
            days.push(dir);
        }
    }
    days.iter().flat_map(|d| recent(d, since_ms)).find_map(|p| {
        let mut it = lines(&p);
        let meta = it.next()?;
        if meta.get("type").and_then(Value::as_str) != Some("session_meta") {
            return None;
        }
        let id = meta.pointer("/payload/id")?.as_str()?.to_string();
        let same_dir = meta
            .pointer("/payload/cwd")
            .and_then(Value::as_str)
            .map(|c| fs::canonicalize(c).unwrap_or_else(|_| c.into()))
            == Some(cwd.to_path_buf());
        if !same_dir {
            return None;
        }
        let Some(n) = needle else { return Some(id) };
        it.any(|v| codex_user_text(&v).is_some_and(|m| m.contains(n)))
            .then_some(id)
    })
}

/// A user message's text: older Codex writes `user_message` events, newer only `response_item`s.
fn codex_user_text(v: &Value) -> Option<String> {
    let p = v.get("payload")?;
    match p.get("type")?.as_str()? {
        "user_message" => p.get("message")?.as_str().map(String::from),
        "message" if p.get("role")?.as_str()? == "user" => Some(text_of(p.get("content")?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hcc-session-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::canonicalize(&d).unwrap()
    }

    fn now() -> i64 {
        jiff::Timestamp::now().as_millisecond()
    }

    #[test]
    fn finds_claude_sessions_by_folder_and_prompt() {
        let home = tmp("claude");
        let cwd = tmp("claude-cwd");
        let dir = home.join("projects").join(claude_slug(&cwd));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("other.jsonl"),
            "{\"type\":\"user\",\"message\":{\"content\":\"unrelated\"}}\n",
        )
        .unwrap();
        fs::write(
            dir.join("abc-123.jsonl"),
            "{\"type\":\"mode\"}\n{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Review the logs\\nmore\"}]}}\n",
        )
        .unwrap();
        let start = now() - 1000;
        assert_eq!(
            claude(&home, &cwd, start, Some("Review the logs")).as_deref(),
            Some("abc-123")
        );
        assert_eq!(claude(&home, &cwd, start, Some("nothing like it")), None);
        assert_eq!(
            claude(&home, &cwd, start + 60_000, Some("Review the logs")),
            None
        );
    }

    #[test]
    fn finds_codex_sessions_by_meta_and_user_message() {
        let home = tmp("codex");
        let cwd = tmp("codex-cwd");
        let dir = codex_day_dir(&home, now()).unwrap();
        fs::create_dir_all(&dir).unwrap();
        let meta = serde_json::json!({"type":"session_meta","payload":{"id":"019a-xyz","cwd":cwd}});
        let msg = serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"Update the CLI please"}});
        fs::write(dir.join("rollout-1.jsonl"), format!("{meta}\n{msg}\n")).unwrap();
        let start = now() - 1000;
        assert_eq!(
            codex(&home, &cwd, start, Some("Update the CLI")).as_deref(),
            Some("019a-xyz")
        );
        // Codex 0.180 writes the prompt only as a response item.
        let meta = serde_json::json!({"type":"session_meta","payload":{"id":"01a2-new","cwd":cwd}});
        let item = serde_json::json!({"type":"response_item","payload":{"type":"message","role":"user",
            "content":[{"type":"input_text","text":"Reply with OK"}]}});
        fs::write(dir.join("rollout-2.jsonl"), format!("{meta}\n{item}\n")).unwrap();
        assert_eq!(
            codex(&home, &cwd, start, Some("Reply with OK")).as_deref(),
            Some("01a2-new")
        );
        assert_eq!(
            codex(&home, &tmp("elsewhere"), start, Some("Update the CLI")),
            None
        );
    }

    #[test]
    fn needles_use_the_first_line() {
        assert_eq!(
            needle("\n  Hello there  \nsecond").as_deref(),
            Some("Hello there")
        );
        assert_eq!(needle("x".repeat(100).as_str()).unwrap().len(), 60);
        assert_eq!(needle("   "), None);
    }
}
