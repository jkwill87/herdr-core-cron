//! Interactive choices when an argument is left out on a terminal.

use crate::error::{Error, Result};
use std::io::IsTerminal;
use std::path::Path;
use std::process::Command;

/// Whether stdin and stdout are both a terminal.
pub fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Lets the user pick one of `rows` (value, label) with a fuzzy filter.
pub fn pick(prompt: &str, rows: Vec<(String, String)>) -> Result<String> {
    if !interactive() {
        return Err(Error::field(
            "name",
            "missing <name> (no terminal to pick from)",
        ));
    }
    if rows.is_empty() {
        return Err(Error::new("no automations yet; add one with hcc add"));
    }
    let labels: Vec<String> = rows.iter().map(|(_, l)| l.clone()).collect();
    let chosen = inquire::Select::new(prompt, labels)
        .with_page_size(15)
        .raw_prompt()?;
    Ok(rows[chosen.index].0.clone())
}

/// Asks a yes/no question; false without a terminal.
pub fn confirm(question: &str, default: bool) -> Result<bool> {
    if !interactive() {
        return Ok(false);
    }
    Ok(inquire::Confirm::new(question)
        .with_default(default)
        .prompt()?)
}

/// Opens `path` in `$VISUAL`, then `$EDITOR`, then `vi`, and waits.
fn edit_file(path: &Path) -> Result<()> {
    // The path goes in as "$1" so it is never parsed as shell text.
    let status = Command::new("sh")
        .args(["-c", "${VISUAL:-${EDITOR:-vi}} \"$1\"", "sh"])
        .arg(path)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::new("the editor exited with an error"))
    }
}

/// Edits `initial` in a temporary file and returns the result.
pub fn edit_text(initial: &str, suffix: &str) -> Result<String> {
    let path = std::env::temp_dir().join(format!(
        "hcc-{}-{}{suffix}",
        std::process::id(),
        crate::runs::now_ms()
    ));
    std::fs::write(&path, initial)?;
    let out = edit_file(&path).and_then(|_| Ok(std::fs::read_to_string(&path)?));
    let _ = std::fs::remove_file(&path);
    out
}
