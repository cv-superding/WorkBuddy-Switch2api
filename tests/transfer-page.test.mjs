import assert from "node:assert/strict";
import test from "node:test";
import { Children, isValidElement } from "react";
import { deferred, loadFrontend, settle } from "./helpers/frontend-fixture.mjs";

function elements(node, predicate) {
  if (!isValidElement(node)) return [];
  return [
    ...(predicate(node) ? [node] : []),
    ...Children.toArray(node.props.children).flatMap((child) => elements(child, predicate)),
  ];
}

function text(node) {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (!isValidElement(node)) return "";
  return Children.toArray(node.props.children).map(text).join(" ");
}

function scan(edition, title = edition) {
  return {
    edition, editionLabel: edition, dataDir: `/fixture/${edition}`, uid: null,
    workspaces: [{ slug: title, title, cwd: `/fixture/${title}`, sessions: 1, bytes: 100, files: 1 }],
    workspaceCount: 1, sessionFiles: 1, config: [],
    extras: {
      blobs: { bytes: 0, files: 0 }, fileHistory: { bytes: 0, files: 0 },
      workspaceSnapshots: { bytes: 0, files: 0 }, tasks: { bytes: 0, files: 0 },
      artifactIndex: { bytes: 0, files: 0 }, database: { bytes: 0 },
    },
    scannedAt: 1,
  };
}

async function setup(t) {
  const fixture = await loadFrontend(t);
  const scans = [];
  fixture.mockApi("transferScan", (edition) => {
    const pending = deferred();
    scans.push({ edition, ...pending });
    return pending.promise;
  });
  const driver = fixture.createHookDriver(fixture.ExportPanel);
  const render = () => { const tree = driver.render(); driver.commit(); return tree; };
  const changeEdition = (edition) => {
    const picker = elements(driver.render(), (node) => typeof node.props.onChange === "function" && typeof node.props.value === "string" && node.props.value !== "")[0];
    assert.ok(picker, "render the actual edition picker");
    picker.props.onChange(edition);
    return render();
  };
  const refresh = () => {
    const button = elements(driver.render(), (node) => typeof node.props.onClick === "function" && text(node).trim() === "重新扫描")[0];
    assert.ok(button, "render the rescan button");
    button.props.onClick();
  };
  return { ...fixture, driver, render, scans, changeEdition, refresh };
}

test("StrictMode replay and a remounted migration panel share an in-flight directory scan", async (t) => {
  const view = await setup(t);
  view.render();
  view.driver.replayEffects();
  assert.equal(view.scans.length, 1, "the same directory must not be scanned twice concurrently");
  view.driver.unmount();
  const replacement = view.createHookDriver(view.ExportPanel);
  replacement.render(); replacement.commit();
  assert.equal(view.scans.length, 1, "returning while the scan runs must join it");
  view.scans[0].resolve(scan("domestic", "Shared scan"));
  await settle();
  assert.ok(text(replacement.render()).includes("Shared scan"));
});

test("a completed scan is reused on a quick sidebar round trip and Rescan still fetches fresh data", async (t) => {
  const view = await setup(t);
  view.render();
  view.scans[0].resolve(scan("domestic", "Cached workspace"));
  await settle();
  view.driver.unmount();
  const replacement = view.createHookDriver(view.ExportPanel);
  replacement.render(); replacement.commit();
  await settle();
  assert.equal(view.scans.length, 1, "reopening within the cache window must not walk the filesystem again");
  const tree = replacement.render();
  assert.ok(text(tree).includes("Cached workspace"));
  const button = elements(tree, (node) => typeof node.props.onClick === "function" && text(node).trim() === "重新扫描")[0];
  button.props.onClick();
  assert.equal(view.scans.length, 2, "explicit rescan bypasses successful cache");
  view.scans[1].resolve(scan("domestic", "Fresh workspace"));
  await settle();
  assert.ok(text(replacement.render()).includes("Fresh workspace"));
});

test("an old edition's late scan cannot replace the latest edition's result", async (t) => {
  const view = await setup(t);
  view.render();
  view.changeEdition("international");
  assert.deepEqual(view.scans.map((request) => request.edition), ["domestic", "international"]);
  view.scans[1].resolve(scan("international", "International workspace"));
  await settle();
  view.render();
  view.scans[0].resolve(scan("domestic", "Wrong domestic workspace"));
  await settle();
  const contents = text(view.render());
  assert.ok(contents.includes("International workspace"));
  assert.ok(!contents.includes("Wrong domestic workspace"));
});

test("changing editions immediately hides the previous selection and export controls until the new scan completes", async (t) => {
  const view = await setup(t);
  view.render();
  view.scans[0].resolve(scan("domestic", "Domestic-only workspace"));
  await settle();
  const row = elements(view.render(), (node) => typeof node.props.onToggle === "function")[0];
  row.props.onToggle();
  assert.ok(text(view.render()).includes("Domestic-only workspace"));
  const changing = view.changeEdition("international");
  assert.ok(!text(changing).includes("Domestic-only workspace"), "do not show domestic data beneath the international picker");
  assert.ok(!text(changing).includes("导出为 zip"), "cannot export the old edition's selected slugs");
  view.scans[1].resolve(scan("international", "International-only workspace"));
  await settle();
  assert.ok(text(view.render()).includes("International-only workspace"));
});

test("a previous edition's failure cannot clear the current loading status or show an unrelated error", async (t) => {
  const view = await setup(t);
  view.render();
  view.changeEdition("international");
  view.scans[0].reject(new Error("domestic scan failed"));
  await settle();
  const tree = view.render();
  assert.ok(text(tree).includes("正在扫描数据目录…"));
  assert.ok(!text(tree).includes("domestic scan failed"));
  view.scans[1].resolve(scan("international"));
  await settle();
});

test("a failed rescan keeps the last successful view and permits a new attempt", async (t) => {
  const view = await setup(t);
  view.render();
  view.scans[0].resolve(scan("domestic", "Last successful workspace"));
  await settle();
  view.render();
  view.refresh();
  view.scans[1].reject(new Error("disk temporarily busy"));
  await settle();
  const contents = text(view.render());
  assert.ok(contents.includes("Last successful workspace"));
  assert.ok(contents.includes("disk temporarily busy"));
  view.refresh();
  assert.equal(view.scans.length, 3);
  view.scans[2].resolve(scan("domestic", "Recovered workspace"));
  await settle();
  assert.ok(text(view.render()).includes("Recovered workspace"));
});

test("a rescan keeps the view visible but blocks selection and export until it finishes", async (t) => {
  const view = await setup(t);
  view.render();
  view.scans[0].resolve(scan("domestic", "Visible workspace"));
  await settle();
  elements(view.render(), (node) => typeof node.props.onToggle === "function")[0].props.onToggle();
  view.refresh();
  const tree = view.render();
  assert.ok(text(tree).includes("Visible workspace"));
  assert.ok(text(tree).includes("正在扫描数据目录…"));
  assert.equal(elements(tree, (node) => typeof node.props.onToggle === "function")[0].props.disabled, true);
  for (const label of ["全不选", "导出为 zip"]) {
    const button = elements(tree, (node) => typeof node.props.onClick === "function" && text(node).trim() === label)[0];
    assert.ok(button, `render ${label}`);
    assert.equal(button.props.disabled, true, `${label} must wait for the scan`);
  }
  view.scans[1].resolve(scan("domestic", "Fresh workspace"));
  await settle();
});
