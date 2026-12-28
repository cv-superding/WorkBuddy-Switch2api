import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runnerImport } from "vite";

const { module: { screenshotDemoResponse } } = await runnerImport("./src/lib/screenshot-demo.ts", {
  configFile: false,
  envFile: false,
});
const { officialUsage } = screenshotDemoResponse("get_credit_statistics");
const cents = (value) => Math.round(value * 100);
const sum = (rows, field) => rows.reduce((total, row) => total + row[field], 0);

test("the demo shows the build version without prompting for a fictional update", () => {
  const { version, homepage } = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
  const update = screenshotDemoResponse("check_update");
  const { owner, repo } = screenshotDemoResponse("get_github_config");
  assert.equal(screenshotDemoResponse("get_status").version, version);
  assert.equal(update.current, version);
  assert.equal(update.latest, version);
  assert.equal(update.latestTag, "v" + version);
  assert.equal(update.hasUpdate, false);
  assert.equal(update.releaseUrl, homepage + "/releases/latest");
  assert.equal("https://github.com/" + owner + "/" + repo, homepage);
});

test("demo credits only occur on request days and keep the original model totals", () => {
  const expected = [
    { "deepseek-v4-flash": [2133, 179439], "kimi-k3-1": [24, 249716], "deepseek-v4-pro": [23, 363], "glm-5.2": [1, 3363], hy3: [62, 0] },
    { "deepseek-v4-flash": [659, 127062], hy3: [20, 0] },
    { "deepseek-v4-flash": [309, 59508], hy3: [9, 0] },
  ];
  const actual = officialUsage.accounts.map(({ daily }) => {
    const totals = {};
    for (const day of daily) {
      assert.equal(cents(day.usage), cents(sum(day.models, "credit")));
      for (const { model, credit, requestCount } of day.models) {
        assert.ok(requestCount > 0, `${model} on ${day.date}: ${credit} credits without requests`);
        const pair = totals[model] ??= [0, 0];
        pair[0] += requestCount;
        pair[1] += cents(credit);
      }
    }
    return totals;
  });
  assert.deepEqual(actual, expected);
});

test("demo requests from different accounts are merged newest first", () => {
  const { requests } = officialUsage;
  assert.ok(new Set(requests.map((row) => row.accountId)).size > 1);
  for (let i = 1; i < requests.length; i++) {
    assert.ok(requests[i - 1].requestTime >= requests[i].requestTime, `out of order at row ${i + 1}`);
  }
});

test("demo details contain the latest 100 requests per account and agree with daily totals", () => {
  for (const account of officialUsage.accounts) {
    const requests = officialUsage.requests.filter((row) => row.accountId === account.accountId);
    assert.equal(requests.length, 100);
    assert.equal(new Set(requests.map((row) => row.requestId)).size, requests.length);
    const times = requests.map((row) => row.requestTime);
    assert.deepEqual(times, [...times].sort().reverse());
    for (const day of account.daily) {
      const visible = requests.filter((row) => row.requestTime.startsWith(day.date));
      for (const row of visible) assert.ok(day.models.some((item) => item.model === row.model));
      for (const { model, requestCount, credit } of day.models) {
        const rows = visible.filter((row) => row.model === model);
        assert.ok(rows.length <= requestCount && cents(sum(rows, "credit")) <= cents(credit));
        if (day.date > times.at(-1).slice(0, 10) || rows.length === requestCount) {
          assert.equal(rows.length, requestCount);
          assert.equal(cents(sum(rows, "credit")), cents(credit));
        }
      }
    }
  }
});

test("demo model filters reproduce the daily and all-time token totals for each source", () => {
  for (const { daily, dailyByModel, models, summary } of screenshotDemoResponse("get_token_statistics").sources) {
    assert.ok(dailyByModel);
    assert.deepEqual(Object.keys(dailyByModel).sort(), models.map((row) => row.key).sort());
    for (const field of ["input", "cacheRead", "uncachedInput", "output", "cacheWrite", "records", "total"]) {
      for (const day of daily) {
        const rows = Object.values(dailyByModel).flatMap((series) => series.filter((row) => row.key === day.key));
        assert.equal(sum(rows, field), day[field]);
      }
      for (const model of models) assert.equal(sum(dailyByModel[model.key], field), model[field]);
      assert.equal(sum(models, field), summary[field]);
    }
  }
});
