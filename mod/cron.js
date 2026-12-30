// Five-field cron (minute hour day-of-month month day-of-week), local time.
// MACROS and the field rules mirror src/cron.rs; change both together.
const MACROS = {
  "@hourly": "0 * * * *",
  "@daily": "0 0 * * *",
  "@midnight": "0 0 * * *",
  "@weekly": "0 0 * * 0",
  "@monthly": "0 0 1 * *",
  "@yearly": "0 0 1 1 *",
  "@annually": "0 0 1 1 *",
};
const FIELDS = [[0, 59], [0, 23], [1, 31], [1, 12], [0, 7]];
const MINUTE = 60000;

function field(text, [lo, hi]) {
  const set = new Set();
  for (const part of text.split(",")) {
    const m = /^(\*|(\d+)(?:-(\d+))?)(?:\/(\d+))?$/.exec(part);
    if (!m) throw new Error(`bad cron field "${part}"`);
    let a = lo, b = hi;
    if (m[1] !== "*") { a = +m[2]; b = m[3] !== undefined ? +m[3] : (m[4] ? hi : a); }
    const step = m[4] ? +m[4] : 1;
    if (a < lo || b > hi || a > b || step < 1) throw new Error(`cron field "${part}" is out of range`);
    for (let v = a; v <= b; v += step) set.add(v);
  }
  return set;
}

export function parse(expr) {
  const text = MACROS[String(expr).trim()] ?? String(expr).trim();
  const parts = text.split(/\s+/);
  if (parts.length !== 5) throw new Error(`cron needs 5 fields, got ${parts.length}`);
  const [min, hour, dom, mon, dow] = parts.map((p, i) => field(p, FIELDS[i]));
  if (dow.has(7)) dow.add(0);
  // Standard cron: when both day fields are restricted, either one matching is enough.
  const domAny = parts[2] === "*", dowAny = parts[4] === "*";
  const dayOk = (d) => (domAny || dowAny)
    ? dom.has(d.getDate()) && dow.has(d.getDay())
    : dom.has(d.getDate()) || dow.has(d.getDay());
  return { min, hour, mon, dayOk };
}

function matches(c, d) {
  return c.min.has(d.getMinutes()) && c.hour.has(d.getHours()) && c.mon.has(d.getMonth() + 1) && c.dayOk(d);
}

// The first matching minute strictly after `from` (ms), within `limit` ms, else null.
export function next(c, from, limit = 366 * 24 * 60 * MINUTE) {
  const d = new Date(Math.floor(from / MINUTE) * MINUTE + MINUTE);
  const end = from + limit;
  while (d.getTime() <= end) {
    if (!c.mon.has(d.getMonth() + 1) || !c.dayOk(d)) { d.setHours(24, 0, 0, 0); continue; }
    if (!c.hour.has(d.getHours())) { d.setHours(d.getHours() + 1, 0, 0, 0); continue; }
    if (matches(c, d)) return d.getTime();
    d.setTime(d.getTime() + MINUTE);
  }
  return null;
}
