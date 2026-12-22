import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { runnerImport } from "vite";

const root = fileURLToPath(new URL("../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");
const { module: { AccountCard } } = await runnerImport(`${root}/src/components/account-card.tsx`, {
  root,
  configFile: false,
  envFile: false,
  esbuild: { jsx: "automatic" },
  resolve: { alias: { "@": `${root}/src` } },
});

function renderCodebuddyAction(edition, compact) {
  const markup = renderToStaticMarkup(createElement(AccountCard, {
    account: { id: `account-${edition}`, uid: `uid-${edition}`, nickname: "Test", email: "test@example.test", edition },
    onDelete() {},
    compact,
    featuresDisabled: false,
    codebuddyCnIdeAvailable: true,
    onSwitchCodebuddyCnIde() {},
  }));
  return markup.match(/<button\b[^>]*aria-label="切换到 CodeBuddy IDE"[^>]*>/)?.[0] ?? null;
}

test("CodeBuddy CN IDE action is available only on domestic account cards", () => {
  for (const compact of [false, true]) {
    const domesticButton = renderCodebuddyAction("domestic", compact);
    assert.ok(domesticButton, `domestic card should show the action (compact=${compact})`);
    const internationalButton = renderCodebuddyAction("international", compact);
    assert.ok(
      internationalButton === null || /\sdisabled(?:="")?(?:\s|>)/.test(internationalButton),
      `international card must hide or disable the action (compact=${compact})`,
    );
  }
});
