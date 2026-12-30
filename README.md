# herdr-core-cron

`hcc` runs coding agents on a schedule. Each automation is an ordinary
[herdr-core template](https://github.com/herdrdev/herdr-core/blob/master/docs/templates.md)
with a few extra `_` fields. `hc` ignores those fields, so `hc run <name>` can still start
it by hand.

The repo also holds the **Automations** mod for Herdr (`mod/`), a panel and form over
`hcc` that follows the focused space's machine.

## Install

Needs [herdr-core](https://github.com/herdrdev/herdr-core) (`hc` on `PATH`), `curl` and
`tar`. Release builds exist for macOS (Apple silicon) and Linux (x86-64, static).

```sh
curl -fsSL https://github.com/jkwill87/herdr-core-cron/releases/latest/download/install.sh | sh
```

`install.sh` puts `hcc` next to the `hcc` already on `PATH`, or in `~/.local/bin`. If
`~/.config/herdr-app` exists, it also installs the mod there. Reload herdr-app after that.
Options go after `sh -s --`:

| Option             | Effect                                                       |
| ------------------ | ------------------------------------------------------------ |
| `--version vX.Y.Z` | Install that release instead of the latest.                  |
| `--bin-dir DIR`    | Put `hcc` in `DIR`.                                          |
| `--no-mod`         | Skip the mod.                                                |
| `--dev`            | Build this checkout and symlink its `mod/`, for development. |

On other platforms, clone the repo and run `./install.sh --dev`. Install `hcc` on every
machine whose spaces should show automations.

`hcc update` installs the latest release (binary and mod) and restarts the daemon. It
leaves a mod that `--dev` symlinked. `hcc doctor` checks the setup and prints a fix for
each problem.

## Quick start

```sh
hcc add daily_summary --description "Daily summary" --cron "15 8 * * 1-5" --cwd ~/src \
  --agent claude --model sonnet --prompt "List the commits merged yesterday."
hcc run daily_summary --wait    # run it once now
hcc history daily_summary       # see how its runs ended
hcc daemon start                # let the schedule start it from now on
```

## Templates

Automations live in `~/.config/herdr-core/templates/<name>.md`:

```markdown
---
description: Daily summary
command: claude --model sonnet --effort medium
_cron: 15 8 * * 1-5
_cwd: ~/src
_timeout: 1h
_window: 3h
_enabled: true
---

List the commits merged yesterday.
```

| Field         | Meaning                                                                                   | Default  |
| ------------- | ----------------------------------------------------------------------------------------- | -------- |
| `description` | One line shown in lists.                                                                  | required |
| `command`     | The shell line that starts the agent.                                                     | required |
| `_cron`       | Five cron fields or `@hourly`, `@daily`, `@weekly`, `@monthly`, `@yearly`, in local time. | required |
| `_cwd`        | The folder the agent starts in.                                                           | required |
| `_timeout`    | The run is ended after this long, like `30m` or `4h30m`.                                  | `1h`     |
| `_window`     | How late a missed run may still start. `0` or `never` turns catch-up off.                 | `2h`     |
| `_enabled`    | `true` or `false`.                                                                        | `true`   |
| body          | The prompt, sent as the agent's first message.                                            | required |

hcc keeps other keys as they are, and ignores files without `_cron`. `claude` and `codex`
commands can be edited by agent, model, effort and flags. Any other command is custom.

## Preferences

`~/.config/hcc.json` sets defaults for new automations. Every key is optional, and each
machine reads its own file. `hcc config` prints the file in use.

```json
{
  "defaults": {
    "cwd": "~/src",
    "agent": "claude",
    "model": "sonnet",
    "effort": "medium",
    "flags": "--permission-mode plan",
    "cron": "0 9 * * 1-5",
    "timeout": "1h",
    "window": "2h",
    "enabled": true
  }
}
```

## Commands

```text
hcc                              list automations
hcc add <name> [fields]          create an automation
hcc edit [<name>] [fields]       change fields; with none, open the file in $EDITOR
hcc rename <old> <new>           rename the file; the run history moves with it
hcc rm [<name>] [--yes]          delete the file and its run history
hcc enable [<name>]              turn the schedule on
hcc disable [<name>]             turn the schedule off
hcc show [<name>]                fields, next run times, the last run and the prompt
hcc run [<name>] [--wait]        run now; --wait exits 2 unless the run ends done
hcc stop [<name>]                stop the running run
hcc history [<name>] [-n N]      recent runs, newest first (default 10)
hcc attach [<name>]              attach to the latest run, or resume its agent session
hcc daemon <action>              start, stop, restart, status or logs
hcc doctor [--online]            check the setup; --online looks for a newer release
hcc config                       show ~/.config/hcc.json
hcc update [--check] [--force]   install the latest release (binary and mod)
hcc import <file> [--dry-run]    convert an old herdr-app automations.json
hcc completions <shell>          print a completion script (bash, zsh, fish, ...)
```

If you leave out `<name>` at a terminal, a picker opens. The fields are `--description`,
`--cron`, `--cwd`, `--timeout`, `--window`, a prompt (`--prompt TEXT`, `--prompt -` for
stdin, or `--prompt-file F`), and either `--agent claude|codex` with `--model`, `--effort`
and `--flags`, or one full `--command`. `hcc <command> --help` has the details.

A run ends as `done`, `failed`, `timed-out`, `cancelled` (terminal removed or `hcc stop`),
`missed` (due longer ago than `_window`) or `skipped` (the previous run was still going).
A run that reports no status in its first 5 minutes is `failed`. hcc keeps the last 20
runs of each automation.

Exit codes: 1 for an error or a failed `doctor` check, 2 for `run --wait` when the run
does not end `done`, 3 for `daemon status` when the daemon is not running.

### JSON output

Add `--json` to any command for one line of JSON. Times are milliseconds since the epoch.

| Command                                              | Output                                                              |
| ---------------------------------------------------- | ------------------------------------------------------------------- |
| any error                                            | `{"error": {"message", "field"}}`                                   |
| `ls`                                                 | `{"version", "daemon": {"running", "version", ...}, "automations"}` |
| `show`, `add`, `edit`, `rename`, `enable`, `disable` | one automation (below); `show` adds `prompt`                        |
| `run`, `stop`                                        | the run object                                                      |
| `history`                                            | `{"name", "runs"}`                                                  |
| `doctor`                                             | `{"ok", "checks": [{"id", "level", "summary", "hint"}]}`            |

```json
{
  "name": "daily_summary",
  "description": "Daily summary",
  "enabled": true,
  "error": null,
  "file": "/home/me/.config/herdr-core/templates/daily_summary.md",
  "schedule": { "cron": "15 8 * * 1-5", "next": [1798722900000] },
  "cwd": "~/src",
  "command": "claude --model sonnet",
  "agent": {
    "kind": "claude",
    "model": "sonnet",
    "effort": null,
    "flags": [],
    "flags_text": ""
  },
  "timeout": "1h",
  "window": "2h",
  "running": false,
  "run": {
    "id": "daily_summary-19b6e0a1c40",
    "status": "done",
    "trigger": "cron",
    "started_at": 1798636500000,
    "ended_at": 1798636920000,
    "terminal": "t12"
  },
  "log": {
    "terminal": "t12",
    "resume": {
      "argv": ["claude", "--resume", "0d6c..."],
      "cwd": "/home/me/src"
    }
  }
}
```

### Environment

| Variable                            | Use                                                      |
| ----------------------------------- | -------------------------------------------------------- |
| `HCC_HC`                            | The `hc` binary to call.                                 |
| `XDG_CONFIG_HOME`, `XDG_CACHE_HOME` | Replace `~/.config` and `~/.cache`.                      |
| `CLAUDE_CONFIG_DIR`, `CODEX_HOME`   | Where hcc looks for agent sessions to resume.            |
| `VISUAL`, `EDITOR`                  | The editor for `hcc edit` and for a prompt in `hcc add`. |

## How it runs

- The daemon runs in a kept hc terminal named `hcc-daemon`, one per host. It survives
  herdr-core restarts.
- It does not poll. It sleeps until the next due run, a run's deadline, a template change
  or an `hc events` update. It wakes at least once a minute to notice a clock jump, such
  as waking from sleep.
- Each run is `hc run --bg <name>`, labelled `hcc=1`, `hcc_name` and `hcc_run`. A run is
  done when the agent has worked and then gone idle.
- A run's terminal stays open until the next run of the same automation starts.
- Run history is in `~/.cache/hcc/state.json`. A file that cannot be read is moved to
  `state.json.bad`, not overwritten.

## The mod

The panel shows the automations of the machine that owns the focused space, and starts
the scheduler there. It does not poll: local changes come through folder watches, and
remote ones when a run's terminal changes or the form saves. The local watches use
`~/.config` and `~/.cache`, not the `XDG_*` variables.

Clicking `▶` starts a run and opens it as a tab. `■` stops it. The log icon switches to the run's
tab, or resumes its agent session in a new tab. Scheduled runs start in the background.

## Development

```sh
mise install
mise run lint      # rustfmt, clippy and rustdoc
mise run test      # unit tests, and tests/cli.rs against a stub hc
mise run install   # build this checkout and link the mod
```

`mod/cron.js` mirrors `src/cron.rs`; change both together.

## License

MIT
