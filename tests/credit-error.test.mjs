import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";

const root = fileURLToPath(new URL("../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");

test("credit error fallback hides raw transport URLs and formats gateway pages", async () => {
  const { module: errors } = await runnerImport("./src/lib/credit-error.ts", {
    root,
    configFile: false,
    resolve: { alias: { "@": `${root}/src` } },
  });

  const transport = errors.cleanCreditErrorMessage(
    "error sending request for url (https://www.workbuddy.cn/billing/meter/get-user-resource-summary)",
  );
  assert.match(transport, /网络或代理/);
  assert.doesNotMatch(transport, /https:\/\//);

  assert.equal(
    errors.cleanCreditErrorMessage("<html><head><title>401 Authorization Required</title></head></html>"),
    "服务端拒绝了请求：401 Authorization Required",
  );
});
