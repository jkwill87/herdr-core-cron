// Automations panel: a GUI over the hcc CLI on the focused space's machine.
// props.role "form": the add/edit dialog. "runner": starts this computer's daemon, draws nothing.
import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { theme, run, notify, props, closeOverlay, openOverlay, shared, terminals, panes, spaces, watchFolder, exec } from "herdr";
import { hcc, HccError, REV, INSTALL_URL, currentMachine, focusedSpaceId, localDirs } from "./client.js";
import { Form, toggleSwitch } from "./form.js";
import { clock, ago, when } from "./time.js";

const BAD = new Set(["failed", "timed-out", "missed", "cancelled"]);
// Shown until the first `hcc ls` answers, so no scheduler warning flashes.
const EMPTY = () => ({ daemon: { running: true }, automations: [] });

export default class HerdrAutomations extends View {
  init(p, cx) {
    const pr = props() ?? p ?? {};
    this.role = pr.role === "runner" || pr.role === "form" ? pr.role : "panel";
    if (this.role === "form") { this.form = new Form(); this.form.init(pr, cx); }
    else if (this.role === "runner") cx.spawn(async () => { await hcc(["daemon", "start"]).catch(() => null); });
    else this.initPanel(cx);
  }

  render(cx) {
    if (this.role === "form") return this.form.render(cx);
    return this.role === "runner" ? div() : this.renderPanel();
  }

  // --- panel ---

  initPanel(cx) {
    this.cx = cx;
    this.machine = undefined;
    this.list = EMPTY();
    this.error = null;
    this.missing = false;
    this.started = new Set();
    this.rev = shared(REV);
    this.signature = "";
    this.queued = false;
    // Relative times only; no I/O.
    cx.timer.every(60000, (cx) => cx.notify());
    const { templates, cache } = localDirs();
    for (const dir of [templates, cache]) this.watch(dir, cx);
  }

  // Reloads on changes under `dir` while this computer is shown. No polling: the watch blocks.
  watch(dir, cx) {
    cx.spawn(async (cx) => {
      await exec("mkdir", ["-p", dir]).catch(() => null);
      for (;;) {
        const paths = await watchFolder(dir);
        if (this.machine === null) this.reload(cx);
        // An empty batch means the watch was released or reclaimed: back off before re-arming.
        if (!paths.length) await cx.sleep(5000);
      }
    });
  }

  // Coalesces reload requests made during render into one task.
  queueReload() {
    if (this.queued) return;
    this.queued = true;
    this.cx.spawn(async (cx) => { this.queued = false; this.reload(cx); });
  }

  reload(cx) {
    const on = this.machine ?? null;
    cx.spawn(async (cx) => {
      try {
        if (!this.started.has(on)) {
          this.started.add(on);
          await hcc(["daemon", "start"], on).catch((e) => { if (e.missing) throw e; });
        }
        const list = await hcc(["ls"], on);
        if (on !== (this.machine ?? null)) return;
        this.list = list ?? EMPTY();
        this.error = null;
        this.missing = false;
      } catch (e) {
        this.started.delete(on);
        this.error = String(e?.message ?? e);
        this.missing = e instanceof HccError && e.missing;
        this.list = EMPTY();
      }
      cx.notify();
    });
  }

  // Herdr's live terminal list, narrowed to this machine's hcc runs.
  hccTerminals(machine) {
    const prefix = machine ? `${machine}/` : null;
    return terminals().filter((t) => t.labels?.hcc === "1"
      && (prefix ? String(t.address).startsWith(prefix) : !String(t.address).includes("/")));
  }

  // Asks for a reload when the machine, a saved form, or the hcc terminals change.
  noticeChanges() {
    const machine = currentMachine();
    const rev = shared(REV);
    const sig = this.hccTerminals(machine).map((t) => `${t.address}:${t.state}:${t.status}:${t.turn}`).join("|");
    if (machine !== this.machine || rev !== this.rev || sig !== this.signature) {
      this.machine = machine;
      this.rev = rev;
      this.signature = sig;
      this.queueReload();
    }
  }

  stop(a) {
    this.act(["stop", a.name], `Couldn't stop ${a.name}`);
  }

  toggle(a) {
    this.act([a.enabled ? "disable" : "enable", a.name], `Couldn't update ${a.name}`);
  }

  // Starts a run and shows it as a regular tab in the current space.
  runNow(a) {
    const on = this.machine ?? null;
    this.cx.spawn(async (cx) => {
      try {
        const r = await hcc(["run", a.name], on);
        if (r?.terminal) this.show(r.terminal);
        if (r && r.status !== "running") notify({ title: `${a.name} ${r.status}`, body: r.detail ?? "", level: "error" });
      } catch (e) {
        notify({ title: `Couldn't run ${a.name}`, body: String(e?.message ?? e), level: "error" });
      }
      this.reload(cx);
    });
  }

  // Switches to the terminal's tab, or gives a pane-less one a tab of its own.
  show(terminal) {
    const addr = this.machine ? `${this.machine}/${terminal}` : terminal;
    const pane = panes().find((p) => p.terminal === addr);
    const space = pane && spaces().find((s) => s.tabs.some((t) => t.id === pane.tab));
    if (pane && space) {
      run("space.select", { id: space.id });
      run("tab.select", { id: pane.tab });
      run("pane.focus", { pane: pane.pane });
      return true;
    }
    if (terminals().some((t) => t.address === addr && t.state === "live")) {
      run("terminal.keep", { terminal: addr, place: "tab" });
      return true;
    }
    return false;
  }

  act(args, title) {
    const on = this.machine ?? null;
    this.cx.spawn(async (cx) => {
      try { await hcc(args, on); }
      catch (e) { notify({ title, body: String(e?.message ?? e), level: "error" }); }
      this.reload(cx);
    });
  }

  edit(name) {
    openOverlay({ mod: "herdr-core-cron", kind: "dialog", width: 580, height: 720, props: { role: "form", name, machine: this.machine ?? null } });
  }

  // Shows the run's terminal if it is still around, else resumes its agent session in a new tab.
  openLog(a) {
    if (a.log.terminal && this.show(a.log.terminal)) return;
    const resume = a.log.resume;
    if (resume?.argv.length) {
      run("tab.new", { space: focusedSpaceId(), name: `${a.name} (resumed)`, folder: resume.cwd ?? undefined, argv: resume.argv });
      return;
    }
    notify({ title: `Couldn't open ${a.name}`, body: "The last run's terminal is gone and it has no saved session.", level: "error" });
  }

  row(a, t) {
    const now = Date.now();
    const last = a.run;
    const live = last && this.hccTerminals(this.machine).find((x) => x.labels?.hcc_run === last.id && x.state === "live");
    const running = a.running;
    const bad = last && BAD.has(last.status);
    const dot = running ? (live?.status === "blocked" ? t.blocked : t.working)
      : a.error || bad ? t.ansi1
      : !a.enabled ? t.dim : t.idle;
    const result = running ? `running since ${clock(last.started_at)}`
      : last ? `${last.status} ${ago(last.ended_at ?? last.started_at, now)}${last.detail ? `: ${last.detail}` : ""}`
      : "never run";
    const due = a.schedule.next[0];
    const next = a.enabled && due ? ` · next ${when(due, now)}` : "";
    const hasLog = Boolean(a.log.terminal || a.log.resume);
    const id = a.name;
    return h_flex().id(`auto-${id}`).flex_none().px(10).py(7).gap(10).items_center().rounded(7).hover((s) => s.bg(t.hover)).cursor_pointer()
      .on_click(() => this.edit(a.name))
      .child(div().size(8).flex_none().rounded(4).bg(dot).when(running, (d) => d.loop("opacity", { from: 0.35, to: 1, period: 1200 })))
      .child(v_flex().flex_1().min_w(0).gap(2)
        .child(div().truncate().text_size(13).text_color(a.enabled ? t.foreground : t.muted).child(a.description || a.name))
        .child(div().truncate().text_size(11).text_color(a.error || (bad && !running) ? t.ansi1 : t.muted).child(a.error ?? `${result}${next}`)))
      .when(hasLog, (r) => r.child(iconButton(`log-${id}`, t, svg("mods/herdr-core-cron/log.svg").size(12), () => this.openLog(a))))
      .child(running
        ? iconButton(`stop-${id}`, t, "■", () => this.stop(a))
        : iconButton(`run-${id}`, t, "▶", () => { if (!a.error) this.runNow(a); }, Boolean(a.error)))
      .child(toggleSwitch(`sw-${id}`, a.enabled, t, () => this.toggle(a)));
  }

  // What is wrong with the scheduler on the shown machine, if anything.
  daemonNotice() {
    const d = this.list.daemon ?? {};
    if (d.running === false) return "The scheduler is not running. Run: hcc daemon start";
    if (this.list.version && d.version !== this.list.version) return "The scheduler runs another hcc version. Run: hcc daemon restart";
    return null;
  }

  renderPanel() {
    this.noticeChanges();
    const t = theme();
    const list = this.list.automations ?? [];
    const active = list.filter((a) => a.enabled && !a.error).length;
    const where = this.machine ?? "this computer";
    const notice = this.missing
      ? `${this.error}. Install it there: ${INSTALL_URL}`
      : this.error ?? this.daemonNotice();

    return v_flex().id("herdr-core-cron").size_full().min_h(0).rounded(10).overflow_hidden().bg(t.background).border_1().border_color(t.border).text_color(t.foreground).text_size(13)
      .child(h_flex().h(42).flex_none().px(14).gap(8).items_center().border_b(1).border_color(t.border)
        .child(div().font_semibold().child("Automations"))
        .child(div().px(5).py(1).rounded(4).border_1().border_color(t.border).text_size(10).text_color(t.muted).child(`${active} active`))
        .child(div().truncate().text_size(11).text_color(t.dim).child(where))
        .child(div().flex_1())
        .when(!this.missing, (h) => h.child(h_flex().id("automations-new").px(6).py(2).gap(4).items_center().rounded(5).text_size(11).text_color(t.muted).cursor_pointer()
          .hover((s) => s.bg(t.raised).text_color(t.foreground))
          .child(svg("mods/herdr-core-cron/plus.svg").size(11)).child("New")
          .on_click(() => this.edit(null))))
        .when(Boolean(props()?.overlay), (e) => e.child(div().id("automations-close").px(4).text_size(14).text_color(t.dim).cursor_pointer()
          .hover((s) => s.text_color(t.foreground)).child("×")
          .on_click(() => closeOverlay(props().overlay)))))
      .when(Boolean(notice), (e) => e.child(div().flex_none().mx(10).mt(10).px(10).py(6).rounded(7).bg(t.raised).text_size(12)
        .text_color(this.error ? t.ansi1 : t.muted).child(notice)))
      .child(v_flex().id("herdr-core-cron-list").flex_1().min_h(0).overflow_y_scrollbar().p(4).gap(1)
        .children(list.map((a) => this.row(a, t)))
        .when(!list.length && !this.error, (e) => e.child(div().px(10).py(6).text_color(t.dim).child("No automations yet"))));
  }
}

function iconButton(id, t, content, onClick, disabled = false) {
  return div().id(id).flex_none().w(22).h(22).flex().items_center().justify_center().rounded(5).text_size(11)
    .text_color(disabled ? t.dim : t.muted)
    .when(!disabled, (d) => d.hover((s) => s.bg(t.raised).text_color(t.foreground)))
    .child(content)
    .on_mouse_down("left", (_ev, cx) => cx.stop_propagation())
    .on_click((_ev, cx) => { cx.stop_propagation(); onClick(); });
}
