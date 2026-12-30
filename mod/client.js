// Talks to the hcc CLI on this machine or another one, through herdr-core.
import { exec, home, focused, spaces } from "herdr";

export const INSTALL_URL = "https://github.com/jkwill87/herdr-core-cron#install";
// Bumped after the form saves, so panels showing a remote machine reload at once.
export const REV = "automations.rev";

export const CLAUDE_EFFORTS = ["low", "medium", "high", "xhigh", "max"];
export const CODEX_EFFORTS = ["minimal", "low", "medium", "high", "xhigh"];

export class HccError extends Error {
  constructor(message, field = null, missing = false) {
    super(message);
    this.field = field;
    this.missing = missing;
  }
}

/** The focused space's machine: null for this computer. */
export function currentMachine() {
  const f = focused();
  const sp = f && spaces().find((s) => s.id === f.space);
  return sp?.machine ?? null;
}

export function focusedSpaceId() {
  return focused()?.space ?? null;
}

export function localDirs() {
  return { templates: `${home()}/.config/herdr-core/templates`, cache: `${home()}/.cache/hcc` };
}

/** Runs `hcc <args> --json` on `on` and returns its parsed output. Values go in as argv, no shell. */
export async function hcc(args, on = null) {
  let r;
  try {
    r = await exec("hcc", [...args, "--json"], { on, timeout: 60000 });
  } catch (e) {
    throw new HccError(`hcc is not installed on ${on ?? "this computer"}`, null, true);
  }
  const last = r.stdout.trim().split("\n").pop() ?? "";
  let out = null;
  try { out = last ? JSON.parse(last) : null; } catch { out = null; }
  if (r.code === 127 || /command not found|No such file/.test(r.stderr)) {
    throw new HccError(`hcc is not installed on ${on ?? "this computer"}`, null, true);
  }
  // `run --wait` exits 2 for runs that end badly; that is still a result.
  if (r.code !== 0 && !(r.code === 2 && out && !out.error)) {
    throw new HccError(out?.error?.message ?? (r.stderr.trim() || `hcc exited with ${r.code}`), out?.error?.field ?? null);
  }
  return out;
}

/** The template name hcc derives from a description. Mirrors `template::slug`. */
export function slug(text) {
  let out = "";
  for (const c of text.toLowerCase()) {
    if (/[a-z0-9]/.test(c)) out += c;
    else if (!out.endsWith("_")) out += "_";
  }
  out = out.replace(/^_+|_+$/g, "");
  return out.slice(0, 48).replace(/_+$/, "");
}

/** Mirrors `agent::join`: quote only words that need it. */
function shellJoin(words) {
  return words.map((w) => (w && /^[A-Za-z0-9_\-./=:@%+,]+$/.test(w) ? w : `'${w.replace(/'/g, "'\\''")}'`)).join(" ");
}

/** Splits on whitespace, honouring "double" and 'single' quotes. */
function splitArgs(text) {
  const out = [];
  for (const m of text.matchAll(/"((?:[^"\\]|\\.)*)"|'([^']*)'|(\S+)/g)) out.push(m[1] !== undefined ? m[1].replace(/\\"/g, '"') : m[2] ?? m[3]);
  return out;
}

/** Mirrors `agent::build`, for the form's live preview. */
export function buildCommand(agent, model, effort, flags) {
  const argv = [agent];
  if (model) argv.push("--model", model);
  if (effort) argv.push(...(agent === "codex" ? ["-c", `model_reasoning_effort=${effort}`] : ["--effort", effort]));
  return shellJoin([...argv, ...splitArgs(flags)]);
}
