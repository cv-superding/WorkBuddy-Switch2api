import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { paintReport } } = await runnerImport("./src/lib/report-card.ts", { configFile: false, envFile: false });

test("a partial-data warning stays visible beside the date when the PNG footer is personalized", () => {
  const data = {
    source: "all", start: "2025-01-01", end: "2025-12-31", total: 42, activeDays: 2,
    records: 2, hitRate: null, bars: [30, 12], bucketDays: 14, peak: { date: "2025-01-01", total: 30 },
  };
  for (const portrait of [false, true]) {
    for (const [alias, avatar, anonymous] of [["Sky", null, false], ["", {}, false], ["Sky", {}, false], ["Sky", {}, true]]) {
      const labels = [];
      const canvas = { getContext: () => ({
        fillText: (value, x, y, width) => labels.push({ value, x, y, width }),
        fillRect() {}, save() {}, beginPath() {}, arc() {}, clip() {}, drawImage() {}, restore() {},
      }) };
      const style = { theme: "mint", period: "year", credit: true, portrait, alias, avatar };
      const warning = () => labels.find(({ value }) => value === "部分本地记录" || value === "Partial local data");
      paintReport(canvas, { ...data, partial: true }, style, anonymous);
      const date = labels.find(({ value }) => value.startsWith(data.start));
      assert.ok(warning());
      assert.equal(warning().y, date.y);
      assert.ok(date.x + date.width < warning().x - warning().width);
      assert.equal(labels.some(({ value }) => value === "Sky"), !!alias && !anonymous);
      labels.length = 0;
      paintReport(canvas, { ...data, partial: false }, style, anonymous);
      assert.equal(warning(), undefined);
    }
  }
});
