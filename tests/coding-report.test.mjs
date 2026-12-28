import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const options = { configFile: false, envFile: false };
const { module: { codingReport, reportBounds, validBounds, reportSnapshot, reportAlias } } =
  await runnerImport("./src/lib/coding-report.ts", options);
const { module: { paintReport } } = await runnerImport("./src/lib/report-card.ts", options);

const now = new Date(2026, 0, 1, 0, 1);
const week = reportBounds("week", now);
const row = (key, overrides = {}) => ({
  key, records: 1, total: 999, input: 10, output: 5, cacheRead: 4, cacheWrite: 2,
  project: "private-project", sessionId: "private-session", ...overrides,
});
const source = (source, daily) => ({
  source, daily, models: [{ key: "private-model" }], projects: ["private-project"], sessions: ["private-session"],
  summary: { records: daily.length, total: 8888 }, parseErrors: 0,
});
const snapshot = reportSnapshot({ generatedAt: now.getTime(), sources: [
  source("workbuddy", [row("2025-12-28"), row("2025-12-29"), row("2026-01-01"), row("2026-01-02")]),
  source("workbuddy-ai", [row("2025-12-29", { input: 80, cacheRead: 10, records: 3 })]),
  source("private-source", [row("2025-12-29")]),
] });

test("report periods honor local Mondays, Sundays and year boundaries", () => {
  assert.deepEqual(week, { start: "2025-12-29", end: "2026-01-01" });
  assert.deepEqual(reportBounds("lastWeek", now), { start: "2025-12-22", end: "2025-12-28" });
  const sunday = new Date(2026, 2, 8, 23, 59);
  assert.deepEqual(reportBounds("week", sunday), { start: "2026-03-02", end: "2026-03-08" });
  assert.deepEqual(reportBounds("today", sunday), { start: "2026-03-08", end: "2026-03-08" });
  assert.deepEqual(reportBounds("month", sunday), { start: "2026-03-01", end: "2026-03-08" });
  assert.deepEqual(reportBounds("year", sunday), { start: "2026-01-01", end: "2026-03-08" });
});

test("dated counts use input + output + cache writes once and deduplicate active days across sources", () => {
  assert.doesNotMatch(JSON.stringify(snapshot), /private-/);
  const all = codingReport(snapshot, "all", week);
  assert.equal(all.total, 121);
  assert.equal(all.records, 5);
  assert.equal(all.hitRate, 18 / 100);
  assert.equal(all.activeDays, 2);
  assert.deepEqual(all.bars, [104, 0, 0, 17]);
  assert.deepEqual(all.peak, { date: "2025-12-29", total: 104 });
  assert.equal(codingReport(snapshot, "workbuddy", week).total, 34);
  assert.equal(codingReport(snapshot, "workbuddy-ai", reportBounds("lastWeek", now)).records, 0);
  assert.equal(codingReport(snapshot, "codebuddy-ide", week).hitRate, null);
});

test("invalid periods cannot create cards, and a 366-day chart retains its final partial bucket", () => {
  for (const [start, end] of [["", "2025-01-01"], ["2025-03-01", "2025-02-01"], ["2025-02-29", "2025-03-01"],
    ["2025-01-01", "2026-01-02"], ["2024-12-31", "2026-01-01"]]) {
    assert.equal(validBounds({ start, end }, week.end), false);
    assert.equal(codingReport(snapshot, "all", { start, end }), null);
  }
  const full = codingReport(snapshot, "all", { start: "2025-01-01", end: "2026-01-01" });
  assert.equal(full.bucketDays, 14);
  assert.equal(full.bars.length, 27);
  assert.equal(full.bars.reduce((sum, n) => sum + n, 0), full.total);
  assert.equal(full.bars.at(-1), 17);
  assert.equal(validBounds({ start: "2024-01-01", end: "2024-12-31" }, week.end), true);
});

test("days with positive tokens still count when the source did not supply a record count", () => {
  const tokenOnly = reportSnapshot({ generatedAt: now.getTime(), sources: [
    source("codebuddy-ide", [row("2026-01-01", { records: 0 })]),
  ] });
  const report = codingReport(tokenOnly, "codebuddy-ide", week);
  assert.equal(report.activeDays, 1);
  assert.equal(report.total, 17);
  assert.equal(report.records, 0);
});

test("bad rows and untrusted strings are discarded even in the in-memory snapshot", () => {
  const bad = reportSnapshot({ generatedAt: now.getTime(), sources: [
    source("codebuddy-cli", [row("private-path"), row("2025-02-29"), row("2025-12-30", { input: "private-name" }),
      row("2025-12-29", { output: -8 }), row("2026-01-01")]),
  ] });
  assert.doesNotMatch(JSON.stringify(bad), /private-/);
  const data = codingReport(bad, "all", week);
  assert.equal(data.records, 1);
  assert.equal(data.partial, true);
  assert.equal(reportAlias("  雪野  "), "雪野");
  for (const value of ["dev@example.org", "user123456789", "c:/work", "../private-project", "\\files", "42"]) {
    assert.equal(reportAlias(value), "");
  }
});

test("privacy mode excludes alias and avatar even if a previous render supplied them", () => {
  const words = [], photos = [];
  const fakeCanvas = { getContext: () => ({
    fillText: text => words.push(text), drawImage: avatar => photos.push(avatar),
    fillRect() {}, save() {}, beginPath() {}, arc() {}, clip() {}, restore() {},
  }) };
  const style = { theme: "night", period: "week", portrait: false, credit: false, alias: "Sky", avatar: {} };
  const data = codingReport(snapshot, "all", week);
  paintReport(fakeCanvas, data, style, true);
  assert.equal(photos.length, 0);
  assert.doesNotMatch(words.join(" "), /Sky|private-|Switch2api/);
  assert.deepEqual([fakeCanvas.width, fakeCanvas.height], [1440, 900]);
  paintReport(fakeCanvas, data, { ...style, portrait: true, credit: true }, false);
  assert.deepEqual([fakeCanvas.width, fakeCanvas.height], [1080, 1350]);
  assert.equal(photos.length, 1);
  assert.ok(words.includes("Sky"));
  assert.match(words.join(" "), /Switch2api/);
});
