//! One-off import of the old herdr-app `automations.json`.

use crate::agent;
use crate::cli::fields::one_line;
use crate::duration;
use crate::error::{Error, Result};
use crate::template::{self, Doc, New};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

#[derive(Deserialize)]
struct OldFile {
    automations: Vec<Old>,
}

#[derive(Deserialize)]
struct Old {
    name: String,
    #[serde(default)]
    cron: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    executable: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    prompt: Value,
    #[serde(default)]
    agent_args: Vec<String>,
    #[serde(default)]
    timeout_minutes: Option<Value>,
    #[serde(default)]
    catch_up_minutes: Option<Value>,
    #[serde(default)]
    disabled: bool,
}

/// What happened to one entry.
#[derive(Debug, Serialize)]
pub struct Outcome {
    /// The template name.
    pub name: String,
    /// `created`, `exists` or `would create`.
    pub status: String,
    /// The file text.
    pub text: String,
}

fn minutes(v: &Option<Value>, never: bool) -> Option<i64> {
    match v.as_ref()? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => duration::parse(s, never),
        _ => None,
    }
}

/// The template for one old entry. Header values must be one line each.
fn to_doc(o: &Old) -> Result<Doc> {
    let exe = o
        .executable
        .as_deref()
        .filter(|e| !e.trim().is_empty())
        .unwrap_or("claude");
    let exe = one_line("command", exe)?;
    let model = o
        .model
        .as_deref()
        .map(|m| one_line("model", m))
        .transpose()?;
    let effort = o
        .effort
        .as_deref()
        .map(|e| one_line("effort", e))
        .transpose()?;
    for arg in &o.agent_args {
        one_line("flags", arg)?;
    }
    let command = match exe.as_str() {
        "claude" | "codex" => {
            agent::build(&exe, model.as_deref(), effort.as_deref(), &o.agent_args)
        }
        _ => {
            let mut argv = vec![exe.clone()];
            if let Some(m) = model {
                argv.extend(["--model".into(), m]);
            }
            if let Some(e) = effort {
                argv.extend(["--effort".into(), e]);
            }
            argv.extend(o.agent_args.iter().cloned());
            agent::join(&argv)
        }
    };
    let prompt = match &o.prompt {
        Value::Array(lines) => lines
            .iter()
            .map(|l| l.as_str().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::String(s) => s.clone(),
        _ => String::new(),
    };
    Ok(Doc::automation(New {
        description: one_line("description", &o.name)?,
        command,
        cron: one_line("cron", &o.cron)?,
        cwd: one_line("cwd", &o.cwd)?,
        timeout: minutes(&o.timeout_minutes, false).unwrap_or(template::DEFAULT_TIMEOUT),
        window: minutes(&o.catch_up_minutes, true).unwrap_or(template::DEFAULT_WINDOW),
        enabled: !o.disabled,
        prompt,
    }))
}

/// Converts every entry in `file` into a template in `dir`. Existing files are left alone.
pub fn run(file: &Path, dir: &Path, dry_run: bool) -> Result<Vec<Outcome>> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| Error::new(format!("{}: {e}", file.display())))?;
    let old: OldFile =
        serde_json::from_str(&text).map_err(|e| Error::new(format!("{}: {e}", file.display())))?;
    let mut out = vec![];
    for o in &old.automations {
        let name = template::slug(&o.name);
        template::check_name(&name)
            .map_err(|_| Error::new(format!("cannot make a file name from {:?}", o.name)))?;
        let doc = to_doc(o).map_err(|e| Error::new(format!("{:?}: {}", o.name, e.msg)))?;
        let path = template::path_for(dir, &name);
        let status = if path.exists() {
            "exists"
        } else if dry_run {
            "would create"
        } else {
            template::write(&path, &doc)?;
            "created"
        };
        out.push(Outcome {
            name,
            status: status.into(),
            text: doc.render(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = r#"{"automations":[
      {"name":"Daily Summary","cron":"15 8 * * 1-5","cwd":"~/src","executable":"claude","model":"sonnet","effort":"medium",
       "prompt":"Check things.","catch_up_minutes":180},
      {"name":"Weekly Report","cron":"0 8 * * 1-5","cwd":"~/src","prompt":["Line one","","Line three"],
       "agent_args":["--permission-mode","plan"],"timeout_minutes":"2h","catch_up_minutes":-1,"disabled":true},
      {"name":"Odd one","cron":"@daily","cwd":"/tmp","executable":"my-agent","model":"x","prompt":"Go"}
    ]}"#;

    #[test]
    fn converts_old_entries() {
        let dir = std::env::temp_dir().join(format!("hcc-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("automations.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, OLD).unwrap();

        let out = run(&file, &dir, true).unwrap();
        assert_eq!(
            out.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(),
            ["daily_summary", "weekly_report", "odd_one"]
        );
        assert!(out.iter().all(|o| o.status == "would create"));
        assert!(
            out[0]
                .text
                .contains("command: claude --model sonnet --effort medium\n")
        );
        assert!(
            out[0]
                .text
                .contains("_window: 3h\n_enabled: true\n---\nCheck things.\n")
        );
        assert!(
            out[1]
                .text
                .contains("command: claude --permission-mode plan\n")
        );
        assert!(out[1].text.contains(
            "_timeout: 2h\n_window: never\n_enabled: false\n---\nLine one\n\nLine three\n"
        ));
        assert!(out[2].text.contains("command: my-agent --model x\n"));

        let created = run(&file, &dir, false).unwrap();
        assert!(created.iter().all(|o| o.status == "created"));
        let a = template::load(&dir, "weekly_report").unwrap();
        assert_eq!(
            (a.error, a.enabled, a.window),
            (None, false, duration::NEVER)
        );
        assert!(
            run(&file, &dir, false)
                .unwrap()
                .iter()
                .all(|o| o.status == "exists")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_values_that_would_add_header_lines() {
        let dir = std::env::temp_dir().join(format!("hcc-import-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("automations.json");
        for entry in [
            r#"{"name":"A","cron":"@daily","cwd":"~\ncommand: evil","prompt":"Go"}"#,
            r#"{"name":"A","cron":"@daily\n_cwd: /","cwd":"~","prompt":"Go"}"#,
            r#"{"name":"A","cron":"@daily","cwd":"~","model":"x\ny","prompt":"Go"}"#,
            r#"{"name":"A","cron":"@daily","cwd":"~","agent_args":["a\nb"],"prompt":"Go"}"#,
        ] {
            std::fs::write(&file, format!(r#"{{"automations":[{entry}]}}"#)).unwrap();
            let err = run(&file, &dir, true).unwrap_err();
            assert!(err.msg.contains("must be one line"), "{}", err.msg);
            assert!(err.msg.starts_with("\"A\""), "{}", err.msg);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
