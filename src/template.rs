//! herdr-core templates: a line-based `key: value` header between `---` lines, then the body.
//! Parsing follows herdr-core's rules so files stay valid for `hc run`; hcc adds `_` keys.

use crate::cron::{self, Cron};
use crate::duration;
use crate::error::{Error, Result};
use crate::paths;
use std::fs;
use std::path::{Path, PathBuf};

/// `_timeout` when absent, in minutes.
pub const DEFAULT_TIMEOUT: i64 = 60;
/// `_window` when absent, in minutes.
pub const DEFAULT_WINDOW: i64 = 120;
/// The longest template name hcc creates.
pub const MAX_NAME: usize = 48;

/// A template file with its header keys in their original order.
#[derive(Clone, Debug, PartialEq)]
pub struct Doc {
    /// Header `key: value` pairs, in file order.
    pub fields: Vec<(String, String)>,
    /// The prompt: everything after the header.
    pub body: String,
}

/// The fields of a new automation, already validated.
#[derive(Clone, Debug)]
pub struct New {
    /// `description`.
    pub description: String,
    /// `command`.
    pub command: String,
    /// `_cron`.
    pub cron: String,
    /// `_cwd`.
    pub cwd: String,
    /// `_timeout` in minutes.
    pub timeout: i64,
    /// `_window` in minutes, or [`duration::NEVER`].
    pub window: i64,
    /// `_enabled`.
    pub enabled: bool,
    /// The body.
    pub prompt: String,
}

impl Doc {
    /// The template for a new automation, with the header keys in hcc's order.
    pub fn automation(n: New) -> Doc {
        let fields = [
            ("description", n.description),
            ("command", n.command),
            ("_cron", n.cron),
            ("_cwd", n.cwd),
            ("_timeout", duration::format(n.timeout)),
            ("_window", duration::format(n.window)),
            ("_enabled", n.enabled.to_string()),
        ];
        Doc {
            fields: fields
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            body: n.prompt.trim_end().to_string(),
        }
    }

    /// Parses a template file with herdr-core's header rules.
    pub fn parse(text: &str) -> std::result::Result<Doc, String> {
        let text = text.replace("\r\n", "\n");
        let rest = text
            .strip_prefix("---\n")
            .ok_or("no frontmatter (start the file with ---)")?;
        let end = rest.find("\n---").ok_or("frontmatter never closes (---)")?;
        let (front, body) = (&rest[..end], &rest[end + 4..]);
        let mut fields = Vec::new();
        for line in front.lines().filter(|l| !l.trim().is_empty()) {
            let (k, v) = line
                .split_once(':')
                .ok_or_else(|| format!("not `key: value`: {line:?}"))?;
            fields.push((k.trim().to_string(), v.trim().to_string()));
        }
        Ok(Doc {
            fields,
            body: body
                .strip_prefix('\n')
                .unwrap_or(body)
                .trim_end()
                .to_string(),
        })
    }

    /// The file text.
    pub fn render(&self) -> String {
        let mut out = String::from("---\n");
        for (k, v) in &self.fields {
            out += &format!("{k}: {v}\n");
        }
        out += "---\n";
        out += self.body.trim_end();
        out += "\n";
        out
    }

    /// A header value.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Replaces a header value in place, or appends the key.
    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        match self.fields.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value,
            None => self.fields.push((key.to_string(), value)),
        }
    }
}

/// One automation template, validated. `error` is set when it cannot run.
#[derive(Clone, Debug)]
pub struct Automation {
    /// The file name without `.md`.
    pub name: String,
    /// The template file.
    pub path: PathBuf,
    /// The parsed file, for edits that keep unknown keys.
    pub doc: Doc,
    /// `description`.
    pub description: String,
    /// `command`: the shell line that starts the agent.
    pub command: String,
    /// `_cron` as written.
    pub cron_text: String,
    /// `_cron` parsed, if valid.
    pub cron: Option<Cron>,
    /// `_cwd` as written (may start with `~`).
    pub cwd: String,
    /// `_timeout` in minutes.
    pub timeout: i64,
    /// `_window` in minutes, or [`duration::NEVER`].
    pub window: i64,
    /// `_enabled`.
    pub enabled: bool,
    /// The first problem that stops it from running.
    pub error: Option<String>,
}

impl Automation {
    /// Reads and validates the hcc fields of a parsed template.
    pub fn from_doc(name: &str, path: PathBuf, doc: Doc) -> Automation {
        let g = |k: &str| doc.get(k).unwrap_or("").to_string();
        let mut errors = Vec::new();
        let cron_text = g("_cron");
        let cron = match cron::parse(&cron_text) {
            Ok(c) => Some(c),
            Err(e) => {
                errors.push(e);
                None
            }
        };
        let dur = |k: &str, def: i64, never: bool, errors: &mut Vec<String>| match doc.get(k) {
            None | Some("") => def,
            Some(v) => duration::parse(v, never).unwrap_or_else(|| {
                errors.push(format!("{k}: bad duration \"{v}\""));
                def
            }),
        };
        let timeout = dur("_timeout", DEFAULT_TIMEOUT, false, &mut errors);
        let window = dur("_window", DEFAULT_WINDOW, true, &mut errors);
        let enabled = match doc.get("_enabled") {
            None | Some("true") => true,
            Some("false") => false,
            Some(v) => {
                errors.push(format!("_enabled must be true or false, not \"{v}\""));
                true
            }
        };
        if g("command").is_empty() {
            errors.push("missing command".into());
        }
        if g("_cwd").is_empty() {
            errors.push("missing _cwd".into());
        }
        if doc.body.trim().is_empty() {
            errors.push("missing prompt".into());
        }
        if timeout < 1 {
            errors.push("_timeout must be at least 1m".into());
        }
        Automation {
            name: name.to_string(),
            path,
            description: g("description"),
            command: g("command"),
            cron_text,
            cron,
            cwd: g("_cwd"),
            timeout,
            window,
            enabled,
            error: errors.into_iter().next(),
            doc,
        }
    }

    /// `_cwd` with `~` expanded.
    pub fn cwd_path(&self) -> PathBuf {
        paths::expand(&self.cwd)
    }

    /// Valid and enabled.
    pub fn runnable(&self) -> bool {
        self.error.is_none() && self.enabled
    }
}

/// Lowercase, runs of other characters become one `_`, trimmed, at most `MAX_NAME` long.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let out = out.trim_matches('_');
    out[..out.len().min(MAX_NAME)]
        .trim_end_matches('_')
        .to_string()
}

/// Rejects names that are not safe file names for hcc.
pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= MAX_NAME
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        && !name.starts_with(['-', '_']);
    if ok {
        Ok(())
    } else {
        Err(Error::field(
            "name",
            format!("name must be 1-{MAX_NAME} of a-z 0-9 _ -, like daily_summary"),
        ))
    }
}

/// `<dir>/<name>.md`.
pub fn path_for(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.md"))
}

/// Every file in `dir` with a `_cron` key, sorted by name. Unparseable files that mention
/// `_cron:` are listed with their error so a typo doesn't hide an automation.
pub fn load_all(dir: &Path) -> Vec<Automation> {
    let mut out: Vec<Automation> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_str()?.strip_suffix(".md")?.to_string();
            if name.starts_with('.') {
                return None;
            }
            let text = fs::read_to_string(&path).ok()?;
            load_text(&name, path, &text)
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The automation in `text`, or `None` for an ordinary template.
pub fn load_text(name: &str, path: PathBuf, text: &str) -> Option<Automation> {
    match Doc::parse(text) {
        Ok(doc) if doc.get("_cron").is_some() => Some(Automation::from_doc(name, path, doc)),
        Ok(_) => None,
        Err(e) if text.contains("\n_cron:") => {
            let mut a = Automation::from_doc(
                name,
                path,
                Doc {
                    fields: vec![],
                    body: String::new(),
                },
            );
            a.error = Some(e);
            Some(a)
        }
        Err(_) => None,
    }
}

/// One automation by name.
pub fn load(dir: &Path, name: &str) -> Result<Automation> {
    check_name(name)?;
    let path = path_for(dir, name);
    let text = fs::read_to_string(&path)
        .map_err(|_| Error::field("name", format!("no automation named {name}")))?;
    load_text(name, path, &text).ok_or_else(|| {
        Error::field(
            "name",
            format!("{name} is a template, not an automation (no _cron)"),
        )
    })
}

/// Writes through a temp file and rename, so watchers never see half a file.
pub fn write_text(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("md.tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// [`write_text`] for a parsed template.
pub fn write(path: &Path, doc: &Doc) -> Result<()> {
    write_text(path, &doc.render())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "---\ndescription: Daily check\ncommand: claude --model sonnet\nready: quiet\n\
        _cron: 15 8 * * 1-5\n_cwd: ~/work\n_window: 3h\nx-custom: keep me\n---\nLine one.\n\nLine two.\n";

    #[test]
    fn round_trip_keeps_unknown_keys_and_order() {
        let doc = Doc::parse(SAMPLE).unwrap();
        assert_eq!(doc.render(), SAMPLE);
        let mut edited = doc;
        edited.set("_cron", "0 9 * * *");
        edited.set("_enabled", "false");
        let keys: Vec<&str> = edited.fields.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "description",
                "command",
                "ready",
                "_cron",
                "_cwd",
                "_window",
                "x-custom",
                "_enabled"
            ]
        );
        assert_eq!(edited.get("x-custom"), Some("keep me"));
    }

    #[test]
    fn values_keep_colons_and_body_trims_like_core() {
        let doc = Doc::parse("---\ncommand: sh -c 'a: b'\n---\n\nbody\n\n\n").unwrap();
        assert_eq!(doc.get("command"), Some("sh -c 'a: b'"));
        assert_eq!(doc.body, "\nbody");
        assert!(Doc::parse("no header").is_err());
        assert!(Doc::parse("---\ncommand: x\n").is_err());
    }

    #[test]
    fn automation_defaults_and_errors() {
        let a = Automation::from_doc("m", PathBuf::new(), Doc::parse(SAMPLE).unwrap());
        assert_eq!(
            (a.timeout, a.window, a.enabled, a.error.as_deref()),
            (60, 180, true, None)
        );
        let bad = SAMPLE
            .replace("_window: 3h", "_window: soon")
            .replace("_cron: 15 8 * * 1-5", "_cron: 15 8 *");
        let a = Automation::from_doc("m", PathBuf::new(), Doc::parse(&bad).unwrap());
        assert!(a.error.unwrap().contains("5 fields"));
        let off = SAMPLE.replace("_window: 3h", "_enabled: false");
        assert!(!Automation::from_doc("m", PathBuf::new(), Doc::parse(&off).unwrap()).enabled);
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Daily Summary"), "daily_summary");
        assert_eq!(slug("  Bi-Weekly Build Check!! "), "bi_weekly_build_check");
        assert_eq!(slug("Release: R26.9 / train"), "release_r26_9_train");
        assert_eq!(slug("ÉLAN café"), "lan_caf");
        assert_eq!(slug(&"a ".repeat(40)).len(), 47);
        assert!(check_name(&slug("Daily Summary")).is_ok());
        assert!(check_name("Bad Name").is_err());
        assert!(check_name("").is_err());
        assert!(check_name("../x").is_err());
    }

    #[test]
    fn plain_templates_are_not_automations() {
        assert!(
            load_text(
                "r",
                PathBuf::new(),
                "---\ncommand: my-agent\n---\nReview.\n"
            )
            .is_none()
        );
        let broken = load_text(
            "b",
            PathBuf::new(),
            "---\ncommand: my-agent\n_cron: * * * * *\nno colon\n---\n",
        )
        .unwrap();
        assert!(broken.error.unwrap().contains("key: value"));
    }
}
