import assert from "node:assert/strict";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router-dom";
import { runnerImport } from "vite";

const root = fileURLToPath(new URL("../", import.meta.url)).replaceAll("\\", "/").replace(/\/$/, "");

test("WebUI transfer guidance keeps continuous text and inline emphasis inside two paragraph grid items", async (t) => {
  const storage = { getItem: (key) => key === "wb-switch:language" ? "zh-CN" : null };
  for (const [key, value] of Object.entries({
    localStorage: storage,
    window: { location: new URL("https://transfer.example.test/transfer"), localStorage: storage },
  })) {
    const original = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => {
      if (original) Object.defineProperty(globalThis, key, original);
      else delete globalThis[key];
    });
  }
  t.mock.method(globalThis, "fetch", () => { throw new Error("Real network is forbidden in transfer layout tests"); });

  // Keep the actual page, router, translations and AlertDescription; only isolate browser I/O.
  const { module: { default: TransferPage } } = await runnerImport(`${root}/src/pages/TransferPage.tsx`, {
    root,
    configFile: false,
    envFile: false,
    esbuild: { jsx: "automatic" },
    resolve: { alias: { "@": `${root}/src` } },
  });

  for (const route of ["/transfer", "/transfer?tab=import"]) {
    const markup = renderToStaticMarkup(createElement(MemoryRouter, { initialEntries: [route] }, createElement(TransferPage)));
    const description = markup.match(/<div\b[^>]*data-slot="alert-description"[^>]*>([\s\S]*?)<\/div>/)?.[1];
    assert.notEqual(description, undefined, `${route}: render the real WebUI alert description`);
    const paragraphs = [...description.matchAll(/<p\b[^>]*>([\s\S]*?)<\/p>/g)];
    assert.equal(paragraphs.length, 2, `${route}: each continuous explanation must be a paragraph, not separate text/span grid items`);
    assert.equal(description.replace(/<p\b[^>]*>[\s\S]*?<\/p>/g, "").trim(), "", "no text, emphasis or line breaks may be direct grid items");
    assert.match(paragraphs[0][1], /\S[\s\S]*<span class="font-medium">桌面应用<\/span>[\s\S]*\S/, "desktop emphasis stays within its sentence");
    assert.match(paragraphs[1][1], /\S[\s\S]*<span class="font-medium">同一台机器的两个账号之间<\/span>[\s\S]*\S/, "account emphasis stays within its sentence");
    assert.deepEqual(paragraphs.map(([, content]) => content.replace(/<[^>]*>/g, "").replace(/\s+/g, "")), [
      "迁移需要在桌面应用里使用——打包和导入都要通过系统文件对话框选择迁移包的位置，浏览器做不到。请在另一台机器上装好桌面端，从「迁移」页导出/导入。",
      "只是想在同一台机器的两个账号之间共享会话？那不需要迁移包，用账号管理里的「共享会话」即可（不产生副本）。",
    ], "retain both explanations without dropping or rearranging text");
  }
});
