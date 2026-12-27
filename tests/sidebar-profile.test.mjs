import assert from "node:assert/strict";
import test from "node:test";
import { runnerImport } from "vite";

const { module: profile } = await runnerImport("./src/lib/sidebar-profile.ts", { configFile: false });
const { defaultProfile, profileName, readProfile, saveProfile, avatarThumbnail } = profile;
const key = "wb-switch.sidebar-profile.v1";
const png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a6FIAAAAASUVORK5CYII=";
const webp = "data:image/webp;base64,UklGRiIAAABXRUJQVlA4IBYAAAAwAQCdASoBAAEADsD+JaQAA3AAAAAA";

function mockGlobal(t, name, value) {
  const original = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { configurable: true, value });
  t.after(() => {
    if (original) Object.defineProperty(globalThis, name, original);
    else delete globalThis[name];
  });
}

function mockStorage(t) {
  const storage = new Map();
  mockGlobal(t, "localStorage", {
    getItem: name => storage.get(name) ?? null,
    setItem: (name, value) => storage.set(name, value),
  });
  return storage;
}

test("saving trims a custom name, preserves the photo across presets and omits extra fields", t => {
  const storage = mockStorage(t);
  const saved = saveProfile({ followAccount: false, customName: "  Ada  ", avatar: "photo", photo: webp, extra: true });
  assert.deepEqual(saved, { followAccount: false, customName: "Ada", avatar: "photo", photo: webp });
  assert.deepEqual(JSON.parse(storage.get(key)), saved);
  assert.equal(profileName(readProfile(), "Grace"), "Ada");
  saveProfile({ ...saved, followAccount: true, avatar: "moon" });
  assert.deepEqual(readProfile(), { ...saved, followAccount: true, avatar: "moon" });
  assert.equal(profileName(readProfile(), "Grace"), "Grace");
  assert.equal(profileName(readProfile(), "  "), "WorkBuddy");
});

test("invalid preferences and failed writes leave the last saved profile intact", t => {
  mockStorage(t);
  const original = saveProfile({ ...defaultProfile, customName: "a".repeat(profile.MAX_NAME_LENGTH) });
  for (const invalid of [
    { followAccount: false, customName: "   " }, { followAccount: "true" }, { customName: 1 },
    { customName: "a".repeat(profile.MAX_NAME_LENGTH + 1) }, { avatar: "unknown" }, { avatar: "photo" },
    { photo: "https://example.org/avatar.png" }, { photo: "data:image/png;base64," + "A".repeat(32) },
    { photo: png.slice(0, -1) }, { photo: png + "A".repeat(256 * 1024) },
  ]) {
    assert.throws(() => saveProfile({ ...defaultProfile, ...invalid }), TypeError);
  }
  localStorage.setItem = () => { throw new Error("quota exceeded"); };
  assert.throws(() => saveProfile(defaultProfile), /quota exceeded/);
  assert.deepEqual(readProfile(), original);
});

test("damaged stored fields recover independently and inaccessible storage uses defaults", t => {
  const storage = mockStorage(t);
  storage.set(key, "{broken");
  assert.deepEqual(readProfile(), defaultProfile);
  storage.set(key, JSON.stringify({ followAccount: false, customName: "Alice", avatar: "photo", photo: "bad" }));
  assert.deepEqual(readProfile(), { ...defaultProfile, followAccount: false, customName: "Alice" });
  storage.set(key, JSON.stringify({ followAccount: false, customName: 3, avatar: "moon", photo: png }));
  assert.deepEqual(readProfile(), { ...defaultProfile, avatar: "moon", photo: png });
  localStorage.getItem = () => { throw new Error("storage disabled"); };
  assert.deepEqual(readProfile(), defaultProfile);
});

function mockImage(t) {
  const revoked = [];
  const image = { naturalWidth: 400, naturalHeight: 200, async decode() { assert.equal(this.src, "blob:avatar"); } };
  const context = { drawImage: t.mock.fn() };
  const canvas = { getContext: () => context, toDataURL: () => webp };
  t.mock.method(URL, "createObjectURL", () => "blob:avatar");
  t.mock.method(URL, "revokeObjectURL", url => revoked.push(url));
  mockGlobal(t, "Image", function Image() { return image; });
  mockGlobal(t, "document", { createElement: tag => { assert.equal(tag, "canvas"); return canvas; } });
  return { image, context, canvas, revoked };
}

test("landscape and portrait thumbnails use a centered square and accept a PNG encoder fallback", async t => {
  const { image, context, canvas, revoked } = mockImage(t);
  assert.equal(await avatarThumbnail({ type: "image/jpeg", size: profile.MAX_AVATAR_SIZE }), webp);
  assert.deepEqual([canvas.width, canvas.height], [192, 192]);
  assert.deepEqual(context.drawImage.mock.calls[0].arguments, [image, 100, 0, 200, 200, 0, 0, 192, 192]);
  image.naturalHeight = 600;
  canvas.toDataURL = () => png;
  assert.equal(await avatarThumbnail({ type: "image/png", size: 123 }), png);
  assert.deepEqual(context.drawImage.mock.calls[1].arguments, [image, 0, 100, 400, 400, 0, 0, 192, 192]);
  assert.deepEqual(revoked, ["blob:avatar", "blob:avatar"]);
});

test("unsupported, empty and oversized uploads never allocate an object URL", async t => {
  const create = t.mock.method(URL, "createObjectURL", () => { throw new Error("unexpected object URL"); });
  for (const file of [{ type: "image/svg+xml", size: 1 }, { type: "image/jpeg", size: 0 },
    { type: "image/png", size: profile.MAX_AVATAR_SIZE + 1 }]) {
    await assert.rejects(avatarThumbnail(file), /Invalid avatar file/);
  }
  assert.equal(create.mock.callCount(), 0);
});

test("decode, dimension, canvas and encoding failures all release their object URL", async t => {
  const { image, canvas, revoked } = mockImage(t);
  const upload = () => avatarThumbnail({ type: "image/webp", size: 123 });
  image.decode = async () => { throw new Error("decode failed"); };
  await assert.rejects(upload(), /decode failed/);
  image.decode = async () => {};
  image.naturalWidth = 8000;
  image.naturalHeight = 6000;
  await assert.rejects(upload(), /Invalid image dimensions/);
  image.naturalWidth = 200;
  canvas.toDataURL = () => "data:,";
  await assert.rejects(upload(), /Cannot encode avatar/);
  canvas.getContext = () => null;
  await assert.rejects(upload(), /Canvas unavailable/);
  assert.deepEqual(revoked, Array(4).fill("blob:avatar"));
});
