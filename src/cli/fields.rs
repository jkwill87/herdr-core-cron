//! Checks for the values that go into a template header, and prompt reading.

use super::Fields;
use crate::agent;
use crate::cron;
use crate::duration;
use crate::error::{Error, Result};
use crate::paths;
use std::io::Read;

/// Trims `v` and rejects line breaks: a header value is one line.
pub(crate) fn one_line(field: &'static str, v: &str) -> Result<String> {
    let v = v.trim();
    if v.contains('\n') || v.contains('\r') {
        return Err(Error::field(field, format!("{field} must be one line")));
    }
    Ok(v.to_string())
}

pub(super) fn required(field: &'static str, v: Option<&str>) -> Result<String> {
    let v = one_line(field, v.unwrap_or(""))?;
    if v.is_empty() {
        return Err(Error::field(field, format!("--{field} is required")));
    }
    Ok(v)
}

pub(super) fn check_cron(v: &str) -> Result<String> {
    let v = one_line("cron", v)?;
    cron::parse(&v).map_err(|e| Error::field("cron", format!("schedule: {e}")))?;
    Ok(v)
}

pub(super) fn check_cwd(v: &str) -> Result<String> {
    let v = one_line("cwd", v)?;
    if v.is_empty() {
        return Err(Error::field("cwd", "--cwd is required"));
    }
    if !paths::expand(&v).is_dir() {
        return Err(Error::field("cwd", format!("folder not found: {v}")));
    }
    Ok(v)
}

/// Minutes in `v`, at least `min`. `never` is allowed only for the catch-up window.
pub(super) fn check_duration(field: &'static str, v: &str, never: bool, min: i64) -> Result<i64> {
    match duration::parse(v, never) {
        Some(n) if n == duration::NEVER || n >= min => Ok(n),
        _ if never => Err(Error::field(
            field,
            format!("{field}: use a duration like 30m or 12h, 0, or never"),
        )),
        _ => Err(Error::field(
            field,
            format!("{field}: use a duration like 30m, 1h or 4h30m"),
        )),
    }
}

pub(super) fn check_timeout(v: &str) -> Result<i64> {
    check_duration("timeout", v, false, 1)
}

pub(super) fn check_window(v: &str) -> Result<i64> {
    check_duration("window", v, true, 0)
}

/// The `command` line for a known agent.
pub(super) fn agent_command(
    agent: &str,
    model: Option<&str>,
    effort: Option<&str>,
    flags: &[String],
) -> Result<String> {
    if let Some(m) = model {
        one_line("model", m)?;
        if m.contains(char::is_whitespace) {
            return Err(Error::field("model", "model must be one word"));
        }
    }
    if let Some(e) = effort.filter(|e| !e.is_empty())
        && !agent::efforts(agent).contains(&e)
    {
        return Err(Error::field(
            "effort",
            format!(
                "{agent} effort must be one of {}",
                agent::efforts(agent).join(", ")
            ),
        ));
    }
    Ok(agent::build(agent, model, effort, flags))
}

pub(super) fn split_flags(text: &str) -> Result<Vec<String>> {
    one_line("flags", text)?;
    shell_words::split(text).map_err(|e| Error::field("flags", format!("flags: {e}")))
}

/// The prompt from `--prompt`, stdin or `--prompt-file`; `None` when none was given.
pub(super) fn read_prompt(f: &Fields) -> Result<Option<String>> {
    let text = match (&f.prompt, &f.prompt_file) {
        (Some(p), _) if p == "-" => {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            s
        }
        (Some(p), _) => p.clone(),
        (None, Some(path)) => std::fs::read_to_string(path)
            .map_err(|e| Error::field("prompt", format!("{}: {e}", path.display())))?,
        (None, None) => return Ok(None),
    };
    non_empty_prompt(&text).map(Some)
}

pub(super) fn non_empty_prompt(text: &str) -> Result<String> {
    if text.trim().is_empty() {
        return Err(Error::field("prompt", "the prompt is empty"));
    }
    Ok(text.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field_of<T: std::fmt::Debug>(r: Result<T>) -> Option<&'static str> {
        r.unwrap_err().field
    }

    #[test]
    fn header_values_are_one_line() {
        assert_eq!(one_line("cwd", "  ~/src ").unwrap(), "~/src");
        assert_eq!(field_of(one_line("cwd", "a\nb")), Some("cwd"));
        assert_eq!(field_of(one_line("cwd", "a\rcommand: x")), Some("cwd"));
        assert_eq!(field_of(required("description", None)), Some("description"));
        assert_eq!(
            field_of(required("description", Some("  "))),
            Some("description")
        );
        assert_eq!(required("description", Some(" Daily ")).unwrap(), "Daily");
    }

    #[test]
    fn schedules_and_folders() {
        assert_eq!(check_cron(" @yearly ").unwrap(), "@yearly");
        assert_eq!(field_of(check_cron("15 8 *")), Some("cron"));
        assert_eq!(field_of(check_cwd("")), Some("cwd"));
        assert_eq!(field_of(check_cwd("/no/such/folder/here")), Some("cwd"));
        assert!(check_cwd("/").is_ok());
    }

    #[test]
    fn durations() {
        assert_eq!(check_timeout("4h30m").unwrap(), 270);
        assert_eq!(field_of(check_timeout("0")), Some("timeout"));
        assert_eq!(field_of(check_timeout("never")), Some("timeout"));
        assert_eq!(check_window("never").unwrap(), duration::NEVER);
        assert_eq!(check_window("0").unwrap(), 0);
        assert_eq!(field_of(check_window("soon")), Some("window"));
    }

    #[test]
    fn agent_commands() {
        let flags = split_flags("--permission-mode 'accept Edits'").unwrap();
        assert_eq!(
            agent_command("claude", Some("sonnet"), Some("high"), &flags).unwrap(),
            "claude --model sonnet --effort high --permission-mode 'accept Edits'"
        );
        assert_eq!(
            field_of(agent_command("claude", None, Some("minimal"), &[])),
            Some("effort")
        );
        assert!(agent_command("codex", None, Some("minimal"), &[]).is_ok());
        assert_eq!(
            field_of(agent_command("claude", Some("a b"), None, &[])),
            Some("model")
        );
        assert_eq!(field_of(split_flags("'open")), Some("flags"));
    }

    #[test]
    fn prompts() {
        assert_eq!(read_prompt(&Fields::default()).unwrap(), None);
        let given = Fields {
            prompt: Some("Do it.\n\n".into()),
            ..Fields::default()
        };
        assert_eq!(read_prompt(&given).unwrap().as_deref(), Some("Do it."));
        let empty = Fields {
            prompt: Some("  \n".into()),
            ..Fields::default()
        };
        assert_eq!(field_of(read_prompt(&empty)), Some("prompt"));
    }
}
