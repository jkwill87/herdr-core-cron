// The add/edit dialog: props { role: "form", name?, machine? } (no name: a new automation).
import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, TextareaState, Textarea } from "gpui-base";
import { theme, props, closeOverlay, pickFolder, home, setShared } from "herdr";
import { hcc, REV, CLAUDE_EFFORTS, CODEX_EFFORTS, slug, buildCommand } from "./client.js";
import * as cron from "./cron.js";
import { dayClock } from "./time.js";

const AGENTS = ["claude", "codex", "custom"];
const EFFORTS = { claude: [null, ...CLAUDE_EFFORTS], codex: [null, ...CODEX_EFFORTS], custom: [] };
const INPUTS = [
  ["description", "Morning log review"], ["cron", "0 9 * * 1-5"], ["cwd", "~/Documents/work/repo"],
  ["model", "default"], ["flags", "none (e.g. --permission-mode plan)"], ["command", "e.g. pi --thinking high"],
  ["timeout", "1h"], ["window", "2h"],
];

export function toggleSwitch(id, on, t, onClick) {
  return div().id(id).flex_none().w(28).h(16).p(2).rounded(8).flex().items_center().cursor_pointer()
    .when(on, (d) => d.justify_end().bg(t.accent)).when(!on, (d) => d.justify_start().bg(t.raised).border_1().border_color(t.border))
    .child(div().size(on ? 12 : 10).rounded(6).bg(on ? t.accent_foreground : t.muted))
    .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
    .on_click((e, cx) => { cx.stop_propagation(); onClick(e, cx); });
}

export class Form {
  init(p, cx) {
    this.original = p.name ?? null;
    this.machine = p.machine ?? null;
    this.agent = "claude";
    this.effort = null;
    this.enabled = true;
    this.error = null;
    this.errorField = null;
    this.saving = false;
    this.confirmDelete = false;
    this.focusedField = null;
    this.fields = {};
    for (const [k, placeholder] of INPUTS) {
      const s = this.track(InputState.new({ placeholder }), k);
      s.on("submit", (_e, cx) => this.save(cx));
      this.fields[k] = s;
    }
    this.prompt = this.track(TextareaState.new({ placeholder: "What the agent should do on each run", rows: 7 }), "prompt");

    cx.spawn(async (cx) => {
      if (this.original) {
        try {
          const a = await hcc(["show", this.original], this.machine);
          const set = (k, v) => this.fields[k].set_value(v ?? "");
          set("description", a.description);
          set("cron", a.schedule.cron);
          set("cwd", a.cwd);
          set("timeout", a.timeout);
          set("window", a.window);
          this.agent = AGENTS.includes(a.agent.kind) ? a.agent.kind : "custom";
          set("model", a.agent.model);
          set("flags", a.agent.flags_text);
          set("command", a.command);
          this.effort = EFFORTS[this.agent].includes(a.agent.effort) ? a.agent.effort : null;
          this.prompt.set_value(a.prompt ?? "");
          this.enabled = a.enabled;
        } catch (e) {
          this.error = String(e?.message ?? e);
        }
      } else {
        // New automations start from that machine's ~/.config/hcc.json defaults.
        try {
          const d = (await hcc(["config"], this.machine))?.defaults ?? {};
          const set = (k, v) => { if (v != null) this.fields[k].set_value(String(v)); };
          set("cron", d.cron);
          set("cwd", d.cwd);
          set("timeout", d.timeout);
          set("window", d.window);
          if (AGENTS.includes(d.agent)) this.agent = d.agent;
          if (!d.agent || d.agent === this.agent) {
            set("model", d.model);
            set("flags", d.flags);
            if (EFFORTS[this.agent].includes(d.effort)) this.effort = d.effort;
          }
          if (typeof d.enabled === "boolean") this.enabled = d.enabled;
        } catch (e) {
          this.error = String(e?.message ?? e);
        }
      }
      this.fields.description.focus();
      cx.notify();
    });
  }

  /** Clears the field's error on a change and records which field has focus. */
  track(state, key) {
    state.on("change", (_e, cx) => { this.clearError(key); cx.notify(); });
    state.on("focus", (_e, cx) => { this.focusedField = key; cx.notify(); });
    state.on("blur", (_e, cx) => { if (this.focusedField === key) this.focusedField = null; cx.notify(); });
    return state;
  }

  clearError(field) {
    if (this.errorField === field || this.errorField === null) { this.error = null; this.errorField = null; }
  }

  value(k) {
    return this.fields[k].value().trim();
  }

  close() {
    closeOverlay(props().overlay);
  }

  /** The command line the file will get. */
  command() {
    return this.agent === "custom" ? this.value("command") : buildCommand(this.agent, this.value("model"), this.effort, this.value("flags"));
  }

  /** Every field as hcc arguments; `add` and `edit` take the same flags. */
  args() {
    const out = ["--description", this.value("description"), "--cron", this.value("cron"), "--cwd", this.value("cwd")];
    if (this.agent === "custom") out.push("--command", this.value("command"));
    else out.push("--agent", this.agent, "--model", this.value("model"), "--effort", this.effort ?? "", "--flags", this.value("flags"));
    out.push("--prompt", this.prompt.value().replace(/\s+$/, ""));
    // Empty means "use the default": hcc.json for add, unchanged for edit.
    if (this.value("timeout")) out.push("--timeout", this.value("timeout"));
    if (this.value("window")) out.push("--window", this.value("window"));
    return out;
  }

  save(cx) {
    if (this.saving) return;
    const name = this.original ?? slug(this.value("description"));
    if (!this.original && !name) { this.fail("Description is required", "description", cx); return; }
    const args = this.original
      ? ["edit", name, ...this.args(), "--enabled", String(this.enabled)]
      : ["add", name, ...this.args(), ...(this.enabled ? [] : ["--disabled"])];
    this.saving = true;
    cx.spawn(async (cx) => {
      try {
        await hcc(args, this.machine);
        setShared(REV, Date.now());
        this.close();
      } catch (e) {
        // The file name comes from the description, so a name clash points there.
        const field = e?.field === "name" ? "description" : e?.field ?? null;
        this.fail(String(e?.message ?? e), field, cx);
      }
      this.saving = false;
    });
  }

  fail(message, field, cx) {
    this.error = message;
    this.errorField = field;
    cx.notify();
  }

  remove(cx) {
    if (!this.confirmDelete) { this.confirmDelete = true; cx.notify(); return; }
    cx.spawn(async (cx) => {
      try {
        await hcc(["rm", this.original, "--yes"], this.machine);
        setShared(REV, Date.now());
        this.close();
      } catch (e) {
        this.fail(String(e?.message ?? e), null, cx);
      }
    });
  }

  browse(cx) {
    cx.spawn(async (cx) => {
      const dir = await pickFolder({ prompt: "Choose" });
      if (!dir) return;
      const h = home();
      this.fields.cwd.set_value(dir === h ? "~" : dir.startsWith(`${h}/`) ? `~${dir.slice(h.length)}` : dir);
      this.clearError("cwd");
      cx.notify();
    });
  }

  render() {
    const t = theme();
    const border = (k) => (this.errorField === k ? t.ansi1 : this.focusedField === k ? t.accent : t.input);
    const label = (text, hint) => h_flex().gap(6).items_center().text_size(11)
      .child(div().text_color(t.muted).child(text)).when(Boolean(hint), (d) => d.child(div().text_color(t.dim).child(hint)));
    const input = (k) => Input.new(this.fields[k]).h(30).px(10).items_center().rounded(6).border(1)
      .border_color(border(k)).bg(t.background).text_color(t.foreground).text_size(13);
    const field = (k, text, hint) => v_flex().gap(4).child(label(text, hint)).child(input(k));
    const button = (id, text, primary, onClick) => div().id(id).h(28).px(12).flex().items_center().rounded(6).text_size(12).cursor_pointer()
      .when(primary, (d) => d.bg(t.solid).text_color(t.solid_foreground))
      .when(!primary, (d) => d.border(1).border_color(t.border).text_color(t.foreground).hover((s) => s.bg(t.hover)))
      .on_click((_e, cx) => onClick(cx)).child(text);
    const segmented = (id, options, current, errKey, onPick, text = (o) => o ?? "default") =>
      h_flex().h(30).p(2).gap(2).rounded(6).border(1).border_color(border(errKey)).bg(t.background)
        .children(options.map((o) => div().id(`${id}-${o ?? "default"}`).flex_1().h_full().flex().items_center().justify_center().rounded(4)
          .text_size(11).cursor_pointer()
          .bg(current === o ? t.selected : t.background).text_color(current === o ? t.foreground : t.muted)
          .hover((s) => s.bg(t.hover))
          .on_click((_ev, cx) => { onPick(o); this.clearError(errKey); cx.notify(); })
          .child(text(o))));

    let preview;
    try {
      const c = cron.parse(this.value("cron") || "x");
      const runs = [];
      for (let at = Date.now(); runs.length < 3;) { at = cron.next(c, at); if (at === null) break; runs.push(at); }
      preview = div().text_size(11).text_color(t.dim).child(runs.length ? `Next: ${runs.map(dayClock).join(", ")}` : "Never runs");
    } catch (e) {
      preview = div().text_size(11).text_color(this.value("cron") ? t.ansi1 : t.dim)
        .child(this.value("cron") ? e.message : "minute hour day month weekday, or @hourly / @daily / @weekly / @monthly / @yearly");
    }

    const fileName = this.original ?? slug(this.value("description"));
    const where = this.machine ? ` on ${this.machine}` : "";
    const custom = this.agent === "custom";

    return v_flex().id("automation-form").size_full().bg(t.popover).text_color(t.foreground).text_size(13)
      .child(h_flex().flex_none().px(16).pt(14).pb(10).gap(8).items_center()
        .child(div().flex_1().truncate().font_semibold().child(this.original ? `Edit ${this.original}${where}` : `New automation${where}`))
        .child(div().text_size(11).text_color(t.muted).child("Enabled"))
        .child(toggleSwitch("form-enabled", this.enabled, t, (_e, cx) => { this.enabled = !this.enabled; cx.notify(); })))
      .child(v_flex().id("automation-form-body").flex_1().min_h(0).overflow_y_scrollbar().px(16).pb(10).gap(10)
        .child(v_flex().gap(4).child(label("Description", fileName ? `saves as ${fileName}.md` : null)).child(input("description")))
        .child(v_flex().gap(4).child(label("Schedule", "cron, local time")).child(input("cron")).child(preview))
        .child(v_flex().gap(4).child(label("Folder", this.machine ? `on ${this.machine}` : "the agent starts here"))
          .child(h_flex().gap(6).child(div().flex_1().min_w(0).child(input("cwd")))
            .when(!this.machine, (r) => r.child(button("form-browse", "Browse…", false, (cx) => this.browse(cx))))))
        .child(v_flex().gap(4).child(label("Prompt"))
          .child(Textarea.new(this.prompt).h(140).px(10).py(6).rounded(6).border(1)
            .border_color(border("prompt")).bg(t.background).text_color(t.foreground).text_size(13)))
        .child(v_flex().gap(4).child(label("Agent")).child(segmented("agent", AGENTS, this.agent, "agent", (a) => {
          if (a === this.agent) return;
          if (a === "custom") this.fields.command.set_value(this.command());
          this.agent = a;
          if (!EFFORTS[a].includes(this.effort)) this.effort = null;
        }, (o) => o)))
        .when(!custom, (b) => b
          .child(h_flex().gap(10)
            .child(div().w(150).flex_none().child(field("model", "Model", "--model")))
            .child(v_flex().flex_1().min_w(0).gap(4).child(label("Effort"))
              .child(segmented("effort", EFFORTS[this.agent], this.effort, "effort", (e) => { this.effort = e; }))))
          .child(field("flags", "Extra flags", "quote values with spaces"))
          .child(v_flex().gap(4).child(label("command:"))
            .child(div().px(10).py(6).rounded(6).bg(t.raised).text_size(12).text_color(t.muted).child(this.command()))))
        .when(custom, (b) => b.child(field("command", "command:", "the shell line that starts the agent")))
        .child(h_flex().gap(10)
          .child(div().flex_1().child(field("timeout", "Timeout", "e.g. 30m, 4h30m")))
          .child(div().flex_1().child(field("window", "Catch-up window", "e.g. 12h, 2d, 0, never")))))
      .child(h_flex().flex_none().px(16).py(12).gap(8).items_center().border_t(1).border_color(t.border)
        .when(Boolean(this.original), (d) => d.child(div().id("form-delete").h(28).px(10).flex().items_center().rounded(6).text_size(12).cursor_pointer()
          .text_color(t.ansi1).hover((s) => s.bg(t.hover))
          .on_click((_e, cx) => this.remove(cx)).child(this.confirmDelete ? "Click again to delete" : "Delete")))
        .child(div().flex_1().min_w(0).truncate().text_size(12).text_color(t.ansi1).child(this.error ?? ""))
        .child(button("form-cancel", "Cancel", false, () => this.close()))
        .child(button("form-save", this.saving ? "Saving…" : this.original ? "Save" : "Add", true, (cx) => this.save(cx))));
  }
}
