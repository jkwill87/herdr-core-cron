//! User preferences in `$XDG_CONFIG_HOME/hcc.json` (default `~/.config/hcc.json`).

use crate::error::{Error, Result};
use crate::paths;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Values `hcc add` and the form use for fields left out.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Defaults {
    /// Folder the agent starts in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// `claude` or `codex`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Model, used only with `agent` (or any agent when `agent` is unset).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort, used like `model`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Extra agent flags, used like `model`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<String>,
    /// Schedule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    /// Run timeout, like `1h`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
    /// Catch-up window, like `2h`, `0` or `never`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    /// Whether new automations start enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

impl Defaults {
    /// Whether model, effort and flags defaults apply to `agent`.
    pub fn applies_to(&self, agent: &str) -> bool {
        self.agent.as_deref().is_none_or(|a| a == agent)
    }
}

/// Everything in hcc.json.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Config {
    /// Form and `hcc add` defaults.
    pub defaults: Defaults,
    /// Keys hcc does not know, reported as warnings.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<String>,
}

/// The config file in use.
pub fn path() -> PathBuf {
    paths::config_home().join("hcc.json")
}

/// Reads the config; a missing file means no defaults.
pub fn load() -> Result<Config> {
    load_from(&path())
}

/// [`load`] for the config file at `p`.
pub fn load_from(p: &Path) -> Result<Config> {
    match std::fs::read_to_string(p) {
        Ok(text) => parse(&text).map_err(|e| Error::new(format!("{}: {e}", paths::tilde(p)))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(Error::new(format!("{}: {e}", paths::tilde(p)))),
    }
}

/// Parses hcc.json text, collecting unknown keys instead of failing on them.
pub fn parse(text: &str) -> std::result::Result<Config, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let obj = v.as_object().ok_or("expected a JSON object")?;
    let mut unknown = vec![];
    let mut defaults = Defaults::default();
    for (k, val) in obj {
        match k.as_str() {
            "defaults" => {
                let d = val.as_object().ok_or("\"defaults\" must be an object")?;
                for key in d.keys() {
                    const KNOWN: [&str; 9] = [
                        "cwd", "agent", "model", "effort", "flags", "cron", "timeout", "window",
                        "enabled",
                    ];
                    if !KNOWN.contains(&key.as_str()) {
                        unknown.push(format!("defaults.{key}"));
                    }
                }
                defaults =
                    serde_json::from_value(val.clone()).map_err(|e| format!("defaults: {e}"))?;
            }
            other => unknown.push(other.to_string()),
        }
    }
    if let Some(a) = &defaults.agent
        && a != "claude"
        && a != "codex"
    {
        return Err(format!("defaults.agent must be claude or codex, not {a:?}"));
    }
    Ok(Config { defaults, unknown })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_defaults_and_flags_unknown_keys() {
        let c = parse(r#"{"defaults": {"cwd": "~/src", "agent": "claude", "model": "sonnet", "enabled": false, "colour": "red"}, "space": "x"}"#).unwrap();
        assert_eq!(c.defaults.cwd.as_deref(), Some("~/src"));
        assert_eq!(c.defaults.enabled, Some(false));
        assert_eq!(c.unknown, ["defaults.colour", "space"]);
        assert!(c.defaults.applies_to("claude"));
        assert!(!c.defaults.applies_to("codex"));
        assert!(Defaults::default().applies_to("codex"));
    }

    #[test]
    fn rejects_bad_shapes() {
        assert!(parse("[]").is_err());
        assert!(parse(r#"{"defaults": 3}"#).is_err());
        assert!(parse(r#"{"defaults": {"enabled": "yes"}}"#).is_err());
        assert!(
            parse(r#"{"defaults": {"agent": "my-agent"}}"#)
                .unwrap_err()
                .contains("claude or codex")
        );
        assert_eq!(parse("{}").unwrap(), Config::default());
    }
}
