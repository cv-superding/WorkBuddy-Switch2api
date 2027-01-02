import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { runnerImport } from "vite";

const root = fileURLToPath(new URL("../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");

async function loadCard(demo) {
  const entry = "account-privacy:entry";
  const demoModule = "\0account-privacy:demo";
  const { module } = await runnerImport(entry, {
    root,
    configFile: false,
    envFile: false,
    esbuild: { jsx: "automatic" },
    resolve: { alias: [
      { find: "@/lib/demo-mode", replacement: demoModule },
      { find: "@", replacement: `${root}/src` },
    ] },
    plugins: [{
      name: "account-privacy-fixture",
      resolveId(id) {
        if (id === entry || id === demoModule) return id;
      },
      load(id) {
        if (id === demoModule) return `export const demoModeEnabled = ${demo}; export const DEMO_UNAVAILABLE_MESSAGE = "演示模式下不可操作";`;
        if (id === entry) return `
          export { AccountCard } from ${JSON.stringify(`${root}/src/components/account-card.tsx`)};
          export { setPrivacyMode } from ${JSON.stringify(`${root}/src/stores/privacy.ts`)};
        `;
      },
    }],
  });
  return module;
}

for (const demo of [false, true]) {
  test(`account privacy removes identity and travel details from accessible labels (demo=${demo})`, async t => {
    const { AccountCard, setPrivacyMode } = await loadCard(demo);
    t.after(() => setPrivacyMode(false));

    function render(compact, label) {
      return renderToStaticMarkup(createElement(AccountCard, {
        account: { id: "account-test", uid: "private-uid", note: "PrivatePerson", email: "private@example.test", edition: "domestic" },
        onDelete() {},
        compact,
        travelStatus: { ok: true, label, locationName: "PrivateDestination", rewardCredit: 738291 },
      }));
    }

    for (const compact of [false, true]) {
      for (const label of ["traveling", "finished"]) {
        setPrivacyMode(false);
        const visible = render(compact, label);
        assert.match(visible, /aria-label="管理账号 PrivatePerson"/);
        assert.match(visible, /aria-label="[^"]*PrivateDestination/);
        assert.doesNotMatch(visible, /<article\b[^>]*\sinert(?:=|\s|>)/);

        for (const hideBalance of [false, true]) {
          setPrivacyMode(true, hideBalance);
          const hidden = render(compact, label);
          assert.match(hidden, /<article\b[^>]*\sinert(?:=|\s|>)/);
          assert.match(hidden, /aria-label="管理账号 匿名用户"/);
          const labels = [...hidden.matchAll(/(?:aria-label|title)="([^"]*)"/g)].map(match => match[1]).join("\n");
          assert.doesNotMatch(labels, /PrivatePerson|private@example\.test|private-uid|PrivateDestination|738291/);
        }
      }
    }
  });
}
