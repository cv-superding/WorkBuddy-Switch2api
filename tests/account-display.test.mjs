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
