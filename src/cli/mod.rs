//! Argument parsing and dispatch. The commands themselves are in the submodules.

mod admin;
mod edit;
pub(crate) mod fields;
mod run;
mod view;

use crate::error::Result;
use crate::paths;
use clap::{Args, Parser, Subcommand};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "hcc",
    version,
    about = "Cron-style automations for herdr-core templates"
)]
struct Cli {
    /// Print JSON (errors become {"error": {"message", "field"}}).
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// List automations (the default).
    Ls,
    /// Create an automation template.
    Add(AddArgs),
    /// Change fields; with none, open the file in $EDITOR.
    Edit(EditArgs),
    /// Delete an automation template and its run history.
    Rm {
        /// Template name; pick interactively if left out.
        name: Option<String>,
        /// Don't ask.
        #[arg(long, short)]
        yes: bool,
    },
    /// Give an automation a new name; its run history moves with it.
    Rename {
        /// The current template name.
        old: String,
        /// The new template name, like daily_summary.
        new: String,
    },
    /// Turn an automation on.
    Enable {
        /// Template name; pick interactively if left out.
        name: Option<String>,
    },
    /// Turn an automation off.
    Disable {
        /// Template name; pick interactively if left out.
        name: Option<String>,
    },
    /// Show one automation.
    Show {
        /// Template name; pick interactively if left out.
        name: Option<String>,
    },
    /// Run an automation now.
    Run {
        /// Template name; pick interactively if left out.
        name: Option<String>,
        /// Wait for it to end; exit 2 unless it is done.
        #[arg(long)]
        wait: bool,
    },
    /// Stop an automation's running run.
    Stop {
        /// Template name; pick interactively if left out.
        name: Option<String>,
    },
    /// List recent runs, newest first.
    History {
        /// Template name; all automations if left out.
        name: Option<String>,
        /// The most runs to list.
        #[arg(long, short = 'n', default_value_t = 10)]
        limit: usize,
    },
    /// Attach to the latest run, or resume its agent session.
    Attach {
        /// Template name; pick interactively if left out.
        name: Option<String>,
    },
    /// Manage the scheduler.
    #[command(alias = "deamon")]
    Daemon {
        #[command(subcommand)]
        action: DaemonCmd,
    },
    /// Check the setup and say how to fix what is wrong.
    Doctor {
        /// Also look for a newer release (uses the network).
        #[arg(long)]
        online: bool,
    },
    /// Show the preferences in ~/.config/hcc.json.
    Config,
    /// Update hcc and the herdr-app mod to the latest release.
    Update {
        /// Only print the current and latest versions.
        #[arg(long)]
        check: bool,
        /// Reinstall the latest release even if it is not newer.
        #[arg(long)]
        force: bool,
    },
    /// Convert a herdr-app automations.json into templates.
    Import {
        /// The automations.json file.
        file: PathBuf,
        /// Print what would be written.
        #[arg(long)]
        dry_run: bool,
    },
    /// Print a shell completion script.
    Completions {
        /// The shell to print it for.
        shell: clap_complete::Shell,
    },
}

#[derive(Subcommand)]
enum DaemonCmd {
    /// Start it in a kept hc terminal.
    Start,
    /// Stop it.
    Stop,
    /// Stop it if it runs, then start it.
    Restart,
    /// Say whether it is running; exit 3 if it is not.
    Status,
    /// Attach to its terminal to read its log.
    Logs,
    /// Run it in the foreground (what `start` launches).
    #[command(hide = true)]
    Run {
        /// The hc binary to call.
        #[arg(long)]
        hc: Option<PathBuf>,
    },
}

#[derive(Args, Default)]
struct Fields {
    /// One-line summary shown in lists.
    #[arg(long)]
    description: Option<String>,
    /// Schedule: five cron fields or @hourly/@daily/@weekly/@monthly/@yearly.
    #[arg(long)]
    cron: Option<String>,
    /// Folder the agent starts in.
    #[arg(long)]
    cwd: Option<String>,
    /// The agent to run.
    #[arg(long, value_parser = ["claude", "codex"])]
    agent: Option<String>,
    /// The agent's model (empty clears it).
    #[arg(long)]
    model: Option<String>,
    /// The agent's effort (empty clears it).
    #[arg(long)]
    effort: Option<String>,
    /// Extra agent arguments, quoted like a shell.
    #[arg(long, allow_hyphen_values = true)]
    flags: Option<String>,
    /// A full command instead of agent/model/effort/flags.
    #[arg(long, allow_hyphen_values = true, conflicts_with_all = ["agent", "model", "effort", "flags"])]
    command: Option<String>,
    /// The prompt text, or - to read stdin.
    #[arg(long, allow_hyphen_values = true, conflicts_with = "prompt_file")]
    prompt: Option<String>,
    /// Read the prompt from a file.
    #[arg(long)]
    prompt_file: Option<PathBuf>,
    /// End a run after this long (like 30m, 4h30m).
    #[arg(long)]
    timeout: Option<String>,
    /// Catch up a missed run within this long (like 12h), 0, or never.
    #[arg(long)]
    window: Option<String>,
}

impl Fields {
    fn any(&self) -> bool {
        [
            &self.description,
            &self.cron,
            &self.cwd,
            &self.agent,
            &self.model,
            &self.effort,
            &self.flags,
            &self.command,
            &self.prompt,
            &self.timeout,
            &self.window,
        ]
        .iter()
        .any(|f| f.is_some())
            || self.prompt_file.is_some()
    }

    fn agent_parts_given(&self) -> bool {
        self.agent.is_some()
            || self.model.is_some()
            || self.effort.is_some()
            || self.flags.is_some()
    }
}

#[derive(Args)]
struct AddArgs {
    /// Template file name, like daily_summary.
    name: String,
    #[command(flatten)]
    f: Fields,
    /// Create it turned off.
    #[arg(long)]
    disabled: bool,
}

#[derive(Args)]
struct EditArgs {
    /// Template name; pick interactively if left out.
    name: Option<String>,
    #[command(flatten)]
    f: Fields,
    /// Turn it on or off.
    #[arg(long)]
    enabled: Option<bool>,
}

/// Where a command's result goes: one JSON line, or text for a person.
struct Output {
    json: bool,
}

impl Output {
    /// Prints `value` as JSON, or the text `text` builds.
    fn print<T: Serialize>(&self, value: &T, text: impl FnOnce() -> String) -> Result<()> {
        if self.json {
            println!("{}", serde_json::to_string(value)?);
        } else {
            let text = text();
            if !text.is_empty() {
                println!("{text}");
            }
        }
        Ok(())
    }
}

/// Parses arguments, runs the command and returns the exit code.
pub fn main() -> i32 {
    let cli = Cli::parse();
    let json = cli.json;
    match dispatch(cli) {
        Ok(code) => code,
        Err(e) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "error": { "message": e.msg, "field": e.field } })
                );
            } else {
                eprintln!("hcc: {}", e.msg);
            }
            1
        }
    }
}

fn dispatch(cli: Cli) -> Result<i32> {
    let out = Output { json: cli.json };
    let dir = paths::templates_dir();
    match cli.cmd.unwrap_or(Cmd::Ls) {
        Cmd::Ls => view::ls(&dir, &out),
        Cmd::Add(a) => edit::add(&dir, a, &out),
        Cmd::Edit(a) => edit::edit(&dir, a, &out),
        Cmd::Rm { name, yes } => edit::rm(&dir, name, yes, &out),
        Cmd::Rename { old, new } => edit::rename(&dir, &old, &new, &out),
        Cmd::Enable { name } => edit::set_enabled(&dir, name, true, &out),
        Cmd::Disable { name } => edit::set_enabled(&dir, name, false, &out),
        Cmd::Show { name } => view::show(&dir, name, &out),
        Cmd::Run { name, wait } => run::run(&dir, name, wait, &out),
        Cmd::Stop { name } => run::stop(&dir, name, &out),
        Cmd::History { name, limit } => view::history(&dir, name, limit, &out),
        Cmd::Attach { name } => run::attach(&dir, name),
        Cmd::Daemon { action } => admin::daemon(action, &out),
        Cmd::Doctor { online } => admin::doctor(online, &out),
        Cmd::Config => admin::config(&out),
        Cmd::Update { check, force } => admin::update(check, force, &out),
        Cmd::Import { file, dry_run } => admin::import(&dir, &file, dry_run, &out),
        Cmd::Completions { shell } => admin::completions(shell),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_argument_definitions_are_consistent() {
        Cli::command().debug_assert();
    }
}
