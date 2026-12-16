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

function preview(path, edition, title = edition) {
  return {
    ok: true, path, manifest: {}, source: { edition: "domestic", hostname: "fixture" },
    target: { edition, editionLabel: edition, dataDir: `/fixture/${edition}`, uid: null },
    sessions: [{ sid: title, title, slug: title, files: 1, bytes: 1, updatedAt: 1, exists: false }],
    summary: {
      sessions: { total: 1, new: 1, existing: 0 },
      blobs: { total: 0, missing: 0, bytesTotal: 0, bytesMissing: 0 },
      config: [], db: {}, dbNew: 0, credentials: null,
    },
    warnings: [],
  };
}

function button(tree, label) {
  return elements(tree, (node) => typeof node.props.onClick === "function" && text(node).trim() === label)[0];
}

async function setup(t) {
  const fixture = await loadFrontend(t);
  const previews = [];
  const imports = [];
  let chosen = "/fixture/a.zip";
  fixture.mockApi("transferPickOpen", () => Promise.resolve(chosen));
  fixture.mockApi("transferPreview", (path, edition) => {
    const pending = deferred();
    previews.push({ path, edition, ...pending });
    return pending.promise;
  });
  fixture.mockApi("transferImport", (...args) => {
    const pending = deferred();
    imports.push({ args, ...pending });
    return pending.promise;
  });
  const driver = fixture.createHookDriver(fixture.ImportPanel);
  const render = () => { const tree = driver.render(); driver.commit(); return tree; };
  const choose = async (path) => {
    chosen = path;
    const expected = previews.length + 1;
    button(render(), "选择迁移包").props.onClick();
    const deadline = Date.now() + 2_000;
    while (previews.length < expected && Date.now() < deadline) await settle();
    assert.equal(previews.length, expected, `the file dialog must reach the mocked preview API: ${text(render())}`);
    return render();
  };
  const changeEdition = (edition) => {
    const picker = elements(render(), (node) => typeof node.props.onChange === "function" && typeof node.props.value === "string")[0];
    picker.props.onChange(edition);
    return render();
  };
  const ready = async () => {
    await choose("/fixture/a.zip");
    previews[0].resolve(preview("/fixture/a.zip", "domestic", "Original session"));
    await settle();
    return render();
  };
  return { ...fixture, driver, render, previews, imports, choose, changeEdition, ready };
}

test("choosing another migration package invalidates the old preview and cannot import it while loading", async (t) => {
  const view = await setup(t);
  const oldSubmit = button(await view.ready(), "开始导入");
  assert.ok(oldSubmit);
  const loading = await view.choose("/fixture/b.zip");
  assert.ok(!text(loading).includes("Original session"), "old selections must not be shown for a new package");
  const submit = button(loading, "开始导入");
  assert.ok(!submit || submit.props.disabled);
  oldSubmit.props.onClick();
  assert.equal(view.imports.length, 0, "a queued click from the previous preview must not import an unverified package");
  view.previews[1].resolve(preview("/fixture/b.zip", "domestic", "New session"));
  await settle();
  button(view.render(), "开始导入").props.onClick();
  assert.equal(view.imports.length, 1);
  assert.equal(view.imports[0].args[0], "/fixture/b.zip");
  assert.deepEqual(view.imports[0].args[1].sessionIds, ["New session"]);
});

test("changing the migration target re-previews the same package before permitting import", async (t) => {
  const view = await setup(t);
  await view.ready();
  const changing = view.changeEdition("international");
  assert.ok(!text(changing).includes("Original session"));
  assert.equal(view.previews.length, 2);
  assert.equal(view.previews[1].path, "/fixture/a.zip");
  assert.equal(view.previews[1].edition, "international");
  view.previews[1].resolve(preview("/fixture/a.zip", "international", "International session"));
  await settle();
  button(view.render(), "开始导入").props.onClick();
  assert.equal(view.imports[0].args[2], "international");
  assert.deepEqual(view.imports[0].args[1].sessionIds, ["International session"]);
});

test("an old target preview arriving late cannot replace the new target's sessions", async (t) => {
  const view = await setup(t);
  await view.choose("/fixture/a.zip");
  view.changeEdition("international");
  assert.equal(view.previews.length, 2);
  view.previews[1].resolve(preview("/fixture/a.zip", "international", "Correct session"));
  await settle();
  view.previews[0].resolve(preview("/fixture/a.zip", "domestic", "Wrong session"));
  await settle();
  const tree = view.render();
  assert.ok(text(tree).includes("Correct session"));
  assert.ok(!text(tree).includes("Wrong session"));
});

test("an old target's rejected preview cannot clear the current target's successful preview", async (t) => {
  const view = await setup(t);
  await view.choose("/fixture/a.zip");
  view.changeEdition("international");
  assert.equal(view.previews.length, 2);
  view.previews[1].resolve(preview("/fixture/a.zip", "international", "Correct session"));
  await settle();
  view.previews[0].reject(new Error("old target failed"));
  await settle();
  const tree = view.render();
  assert.ok(text(tree).includes("Correct session"));
  assert.ok(!text(tree).includes("old target failed"));
});

test("a failed replacement preview leaves no import action for the previous package", async (t) => {
  const view = await setup(t);
  await view.ready();
  await view.choose("/fixture/b.zip");
  view.previews[1].reject(new Error("invalid package"));
  await settle();
  const tree = view.render();
  assert.ok(text(tree).includes("invalid package"));
  assert.ok(!text(tree).includes("Original session"));
  assert.equal(button(tree, "开始导入"), undefined);
});

test("deselecting all sessions imports configuration without implicitly selecting every session", async (t) => {
  const view = await setup(t);
  const tree = await view.ready();
  button(tree, "全不选").props.onClick();
  button(view.render(), "开始导入").props.onClick();
  assert.equal(view.imports.length, 1);
  const options = view.imports[0].args[1];
  assert.deepEqual(options.sessionIds, []);
  assert.equal(options.applySessions, false, "an empty selection must not mean all sessions");
  assert.equal(options.applyBlobs, false, "unselected sessions must not bring their attachments");
  assert.equal(options.applyConfig, true);
});

test("a migration import locks its package, target, options, and session selection and submits once", async (t) => {
  const view = await setup(t);
  const tree = await view.ready();
  const submit = button(tree, "开始导入");
  submit.props.onClick();
  submit.props.onClick();
  assert.equal(view.imports.length, 1, "repeated clicks in one render must not execute two imports");
  const saving = view.render();
  assert.equal(button(saving, "选择迁移包").props.disabled, true);
  assert.equal(button(saving, "全不选").props.disabled, true);
  assert.equal(elements(saving, (node) => typeof node.props.onToggle === "function")[0].props.disabled, true);
  const picker = elements(saving, (node) => typeof node.props.onChange === "function" && typeof node.props.value === "string")[0];
  assert.equal(picker.props.disabled, true);
  for (const field of elements(saving, (node) => typeof node.props.checked === "boolean" && typeof node.props.onChange === "function")) {
    assert.equal(field.props.disabled, true, "import option must remain fixed during the write");
  }
  view.changeEdition("international");
  const unchanged = elements(view.render(), (node) => typeof node.props.value === "string" && typeof node.props.onChange === "function")[0];
  assert.equal(unchanged.props.value, "domestic");
});
