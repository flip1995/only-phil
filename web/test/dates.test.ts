import assert from "node:assert/strict";
import { test } from "node:test";
import { dateText, dateTimeText, parseDate, parseTime, timeText } from "../src/dates.ts";

test("dates are day first", () => {
  assert.equal(dateText("2027-01-09"), "09.01.2027");
  assert.equal(dateText(""), "");
  const at = new Date(2027, 0, 9, 8, 5).getTime();
  assert.equal(timeText(at), "08:05");
  assert.equal(dateTimeText(at), "09.01.2027, 08:05");
});

test("typed dates and times", () => {
  for (const [text, day] of [
    ["09.01.2027", "2027-01-09"],
    ["9.1.27", "2027-01-09"],
    [" 31. 12. 2026 ", "2026-12-31"],
    ["31.02.2027", null],
    ["12/31/2026", null],
    ["2026-12-31", null],
    ["", null],
  ] as const) {
    assert.equal(parseDate(text), day, text);
  }
  for (const [text, time] of [["20:15", "20:15"], ["9:05", "09:05"], ["20.15", "20:15"], ["24:00", null], ["8:15 PM", null]] as const) {
    assert.equal(parseTime(text), time, text);
  }
});
