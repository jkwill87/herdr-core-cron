// Local-time wording shared by the panel and the form.
const DAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const pad = (n) => String(n).padStart(2, "0");

/** "08:15". */
export function clock(ms) {
  const d = new Date(ms);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** "Wed 12/30 08:15". */
export function dayClock(ms) {
  const d = new Date(ms);
  return `${DAYS[d.getDay()]} ${d.getMonth() + 1}/${d.getDate()} ${clock(ms)}`;
}

/** "just now", "5m ago", "3h ago", "2d ago". */
export function ago(ms, now) {
  const m = Math.round((now - ms) / 60000);
  if (m < 1) return "just now";
  if (m < 60) return `${m}m ago`;
  const h = Math.round(m / 60);
  return h < 24 ? `${h}h ago` : `${Math.round(h / 24)}d ago`;
}

/** "today 08:15", "tomorrow 08:15", "Wed 08:15", "1/5 08:15". */
export function when(ms, now) {
  const d = new Date(ms), today = new Date(now);
  const day = (x) => Date.UTC(x.getFullYear(), x.getMonth(), x.getDate());
  const days = Math.round((day(d) - day(today)) / 86400000);
  const at = clock(ms);
  if (days === 0) return `today ${at}`;
  if (days === 1) return `tomorrow ${at}`;
  if (days < 7) return `${DAYS[d.getDay()]} ${at}`;
  return `${d.getMonth() + 1}/${d.getDate()} ${at}`;
}
