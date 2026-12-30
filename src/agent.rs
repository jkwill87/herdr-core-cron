//! Builds the template `command` from agent parts, and splits it back for editing.

use serde::Serialize;

/// `claude --effort` values.
pub const CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
/// `codex -c model_reasoning_effort=` values.
pub const CODEX_EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh"];
const CODEX_EFFORT_KEY: &str = "model_reasoning_effort=";

/// A command split into what the form edits.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Parts {
    /// `claude`, `codex`, or `custom` for any other command.
    #[serde(rename = "kind")]
    pub agent: String,
    /// `--model`.
    pub model: Option<String>,
    /// The agent's effort setting.
    pub effort: Option<String>,
    /// Every other argument, in order.
    pub flags: Vec<String>,
}

impl Parts {
    /// A command hcc cannot split.
    pub fn custom() -> Parts {
        Parts {
            agent: "custom".into(),
            model: None,
            effort: None,
            flags: vec![],
        }
    }

    /// The flags quoted for `sh`.
    pub fn flags_text(&self) -> String {
        join(&self.flags)
    }
}

/// Joins words for `sh`, single-quoting only words that need it.
pub fn join(words: &[String]) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_-./=:@%+,".contains(c);
    words
        .iter()
        .map(|w| {
            if !w.is_empty() && w.chars().all(safe) {
                w.clone()
            } else {
                format!("'{}'", w.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The effort values `agent` accepts.
pub fn efforts(agent: &str) -> &'static [&'static str] {
    match agent {
        "claude" => CLAUDE_EFFORTS,
        "codex" => CODEX_EFFORTS,
        _ => &[],
    }
}

fn program(tok: &str) -> &str {
    tok.rsplit('/').next().unwrap_or(tok)
}

/// Splits a claude or codex command; anything else is [`Parts::custom`].
pub fn parse(command: &str) -> Parts {
    let Ok(toks) = shell_words::split(command) else {
        return Parts::custom();
    };
    let Some(first) = toks.first() else {
        return Parts::custom();
    };
    let agent = match program(first) {
        "claude" => "claude",
        "codex" => "codex",
        _ => return Parts::custom(),
    };
    let mut p = Parts {
        agent: agent.into(),
        model: None,
        effort: None,
        flags: vec![],
    };
    let mut it = toks[1..].iter();
    while let Some(t) = it.next() {
        let value_of = |name: &str| t.strip_prefix(name).and_then(|r| r.strip_prefix('='));
        let model_flag = t == "--model" || (agent == "codex" && t == "-m");
        if model_flag && p.model.is_none() {
            match it.next() {
                Some(v) => p.model = Some(v.clone()),
                None => return Parts::custom(),
            }
        } else if let Some(v) = value_of("--model").filter(|_| p.model.is_none()) {
            p.model = Some(v.into());
        } else if agent == "claude" && t == "--effort" && p.effort.is_none() {
            match it.next() {
                Some(v) => p.effort = Some(v.clone()),
                None => return Parts::custom(),
            }
        } else if let Some(v) =
            value_of("--effort").filter(|_| agent == "claude" && p.effort.is_none())
        {
            p.effort = Some(v.into());
        } else if agent == "codex" && (t == "-c" || t == "--config") {
            let Some(v) = it.next() else {
                return Parts::custom();
            };
            match v
                .strip_prefix(CODEX_EFFORT_KEY)
                .filter(|_| p.effort.is_none())
            {
                Some(e) => p.effort = Some(e.trim_matches(['"', '\'']).into()),
                None => p.flags.extend([t.clone(), v.clone()]),
            }
        } else {
            p.flags.push(t.clone());
        }
    }
    p
}

/// The command line for an agent, quoted for `sh`.
pub fn build(agent: &str, model: Option<&str>, effort: Option<&str>, flags: &[String]) -> String {
    let mut argv: Vec<String> = vec![agent.into()];
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        argv.extend(["--model".into(), m.into()]);
    }
    if let Some(e) = effort.filter(|e| !e.is_empty()) {
        match agent {
            "codex" => argv.extend(["-c".into(), format!("{CODEX_EFFORT_KEY}{e}")]),
            _ => argv.extend(["--effort".into(), e.into()]),
        }
    }
    argv.extend(flags.iter().cloned());
    join(&argv)
}

/// The argv that reopens a recorded session, run in the automation's folder.
pub fn resume_argv(agent: &str, session: &str) -> Option<Vec<String>> {
    match agent {
        "claude" => Some(vec!["claude".into(), "--resume".into(), session.into()]),
        "codex" => Some(vec!["codex".into(), "resume".into(), session.into()]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn claude_round_trip() {
        let cmd = build(
            "claude",
            Some("sonnet"),
            Some("medium"),
            &s(&["--permission-mode", "accept Edits"]),
        );
        assert_eq!(
            cmd,
            "claude --model sonnet --effort medium --permission-mode 'accept Edits'"
        );
        let p = parse(&cmd);
        assert_eq!(p.agent, "claude");
        assert_eq!(
            (p.model.as_deref(), p.effort.as_deref()),
            (Some("sonnet"), Some("medium"))
        );
        assert_eq!(p.flags, s(&["--permission-mode", "accept Edits"]));
        assert_eq!(
            build(&p.agent, p.model.as_deref(), p.effort.as_deref(), &p.flags),
            cmd
        );
    }

    #[test]
    fn codex_round_trip() {
        let cmd = build(
            "codex",
            Some("gpt-5"),
            Some("high"),
            &s(&["-c", "sandbox=x", "--full-auto"]),
        );
        assert_eq!(
            cmd,
            "codex --model gpt-5 -c model_reasoning_effort=high -c sandbox=x --full-auto"
        );
        let p = parse(&cmd);
        assert_eq!(
            (p.agent.as_str(), p.model.as_deref(), p.effort.as_deref()),
            ("codex", Some("gpt-5"), Some("high"))
        );
        assert_eq!(p.flags, s(&["-c", "sandbox=x", "--full-auto"]));
        let p = parse("codex -m o3 -c 'model_reasoning_effort=\"low\"'");
        assert_eq!(
            (p.model.as_deref(), p.effort.as_deref()),
            (Some("o3"), Some("low"))
        );
    }

    #[test]
    fn equals_forms_and_bare_agents() {
        let p = parse("/usr/local/bin/claude --model=sonnet --effort=low");
        assert_eq!(
            (p.agent.as_str(), p.model.as_deref(), p.effort.as_deref()),
            ("claude", Some("sonnet"), Some("low"))
        );
        assert_eq!(
            parse("claude"),
            Parts {
                agent: "claude".into(),
                model: None,
                effort: None,
                flags: vec![]
            }
        );
        assert_eq!(build("claude", None, Some(""), &[]), "claude");
    }

    #[test]
    fn anything_else_is_custom() {
        assert_eq!(parse("my-agent --fast").agent, "custom");
        assert_eq!(parse("FOO=1 claude").agent, "custom");
        assert_eq!(parse("claude --model").agent, "custom");
        assert_eq!(parse("claude 'unterminated").agent, "custom");
        assert_eq!(parse("").agent, "custom");
    }
}
