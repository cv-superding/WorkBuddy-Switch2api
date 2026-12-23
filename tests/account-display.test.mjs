import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";

const root = fileURLToPath(new URL("../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");

test("account display names mask locally entered phone numbers by default", async () => {
  const { module: display } = await runnerImport("./src/lib/account-display.ts", {
    root,
    configFile: false,
    resolve: { alias: { "@": `${root}/src` } },
  });

  assert.equal(
    display.displayName({ note: "Work", phoneNote: "13800138000" }),
    "Work 138****8000",
  );
  assert.equal(
    display.displayName({ note: "Work", phoneNote: "13800138000" }, { maskPhone: false }),
    "Work 13800138000",
  );
  assert.equal(
    display.displayName({ note: "Work", phoneNumber: "181****5326" }),
    "Work 181****5326",
  );
});

test("short phone numbers are masked instead of revealed", async () => {
  const { module: display } = await runnerImport("./src/lib/account-display.ts", {
    root,
    configFile: false,
    resolve: { alias: { "@": `${root}/src` } },
  });

  // 7–10 位号码必须遮住中间，不能原样展示。
  assert.equal(display.displayName({ note: "Short", phoneNote: "1234567" }), "Short 12***67");
  assert.equal(display.displayName({ note: "Short", phoneNote: "12345678" }), "Short 12****78");
  assert.equal(
    display.displayName({ note: "Short", phoneNote: "1234567890" }),
    "Short 12******90",
  );
  // 不足 7 位按原样返回（不是手机号形态）。
  assert.equal(display.displayName({ note: "Short", phoneNote: "12345" }), "Short 12345");
});
