// Dates and times as the pages show them, whatever language the browser is
// set to: 31.12.2026 and 20:15. No DOM (see calendar-admin.ts for the fields).

const two = (n: number) => String(n).padStart(2, "0");

/** YYYY-MM-DD as DD.MM.YYYY ("" stays ""). */
export const dateText = (day: string) => day.split("-").reverse().join(".");

export const timeText = (ms: number) => {
  const d = new Date(ms);
  return `${two(d.getHours())}:${two(d.getMinutes())}`;
};

/** The visitor's local date and time. */
export const dateTimeText = (ms: number) => {
  const d = new Date(ms);
  return `${two(d.getDate())}.${two(d.getMonth() + 1)}.${d.getFullYear()}, ${timeText(ms)}`;
};

/** A typed date (31.12.2026, 1.1.27) as YYYY-MM-DD; null: not a date. */
export function parseDate(text: string): string | null {
  const m = /^(\d{1,2})\.\s?(\d{1,2})\.\s?(\d{4}|\d{2})$/.exec(text.trim());
  if (!m) return null;
  const day = `${m[3].length === 2 ? `20${m[3]}` : m[3]}-${two(+m[2])}-${two(+m[1])}`;
  const ms = Date.parse(`${day}T00:00:00Z`);
  // Some engines move 31.02. on into March.
  return Number.isNaN(ms) || new Date(ms).toISOString().slice(0, 10) !== day ? null : day;
}

/** A typed time (20:15, 9:05, 20.15) as HH:MM; null: not a time. */
export function parseTime(text: string): string | null {
  const m = /^(\d{1,2})[:.](\d{2})$/.exec(text.trim());
  return m && +m[1] < 24 && +m[2] < 60 ? `${two(+m[1])}:${m[2]}` : null;
}
