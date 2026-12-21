import assert from "node:assert/strict";
import crypto from "node:crypto";
import { EventEmitter } from "node:events";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../crates/wb-switch-core/src/modules/node_bridge.rs", import.meta.url), "utf8");
const script = source.match(/const BRIDGE_SCRIPT: &str = r#"([\s\S]*?)"#;/)?.[1];
assert.ok(script, "embedded bridge script exists");
const token = "a".repeat(32);
const target = "https://www.workbuddy.cn/v2/chat/completions";

function bridge(code = script) {
  const stdin = new EventEmitter();
  const output = [];
  const forwards = [];
  const listeners = [];
  let handler;
  const server = new EventEmitter();
  server.listen = (port, host, ready) => { listeners.push({ port, host }); ready(); };
  server.address = () => ({ port: 32123 });
  const https = {
    Agent: class {},
    request(options, receive) {
      const upstream = new EventEmitter();
      upstream.setTimeout = () => upstream;
      upstream.destroy = () => {};
      forwards.push({ options, receive, upstream });
      return upstream;
    },
  };
  stdin.setEncoding = () => {};
  stdin.resume = () => {};
  vm.runInNewContext(code, {
    Buffer,
    require(name) {
      if (name === "node:crypto") return crypto;
      if (name === "node:http") return { createServer(fn) { handler = fn; return server; } };
      if (name === "node:https") return https;
      throw new Error(`unexpected module: ${name}`);
    },
    process: {
      stdin,
      stdout: { write: (value) => output.push(value) },
      stderr: { write() {} },
      exit(code) { throw new Error(`exit:${code}`); },
    },
  });
  function request({ method = "POST", path = "/v2/chat/completions", headers = {} } = {}) {
    assert.equal(listeners.length, 1, "bridge is listening");
    const response = {
      status: undefined,
      headers: undefined,
      body: undefined,
      headersSent: false,
      writeHead(status, values) { this.status = status; this.headers = values; this.headersSent = true; },
      end(body) { this.body = body; },
    };
    const req = { method, url: path, headers, pipe(upstream) { this.pipedTo = upstream; } };
    handler(req, response);
    return { req, response };
  }
  return { stdin, output, forwards, listeners, request };
}

test("bridge waits for a complete private stdin token before listening on loopback", () => {
  const b = bridge();
  assert.equal(b.listeners.length, 0);
  b.stdin.emit("data", token.slice(0, 12));
  assert.equal(b.listeners.length, 0);
  b.stdin.emit("data", token.slice(12) + "\n");
  assert.deepEqual(b.listeners, [{ port: 0, host: "127.0.0.1" }]);
  assert.deepEqual(b.output.map(JSON.parse), [{ port: 32123 }]);
  assert.ok(!b.output.join("").includes(token), "never disclose capability on stdout");
  b.stdin.emit("data", token + "\n");
  assert.equal(b.listeners.length, 1);
});

test("bridge refuses malformed initialization and exits when the parent disconnects", () => {
  for (const value of ["\n", "invalid\n", "b".repeat(129)]) {
    const b = bridge();
    assert.throws(() => b.stdin.emit("data", value), /exit:1/);
    assert.equal(b.listeners.length, 0);
  }
  const b = bridge();
  b.stdin.emit("data", token + "\n");
  assert.throws(() => b.stdin.emit("end"), /exit:0/);
});

test("bridge rejects absent, incorrect, duplicate and differently sized capability headers", () => {
  const b = bridge();
  b.stdin.emit("data", token + "\n");
  for (const supplied of [undefined, "", "b".repeat(32), token.slice(1), token + "a", [token, token]]) {
    const headers = { "x-wb-target": target };
    if (supplied !== undefined) headers["x-wb-bridge-token"] = supplied;
    assert.equal(b.request({ headers }).response.status, 403);
  }
  assert.equal(b.forwards.length, 0);
});

test("bridge has no unauthenticated health bypass and only accepts the exact chat route", () => {
  const b = bridge();
  b.stdin.emit("data", token + "\n");
  assert.equal(b.request({ method: "GET", path: "/__health" }).response.status, 403);
  const headers = { "x-wb-bridge-token": token, "x-wb-target": target };
  for (const options of [
    { method: "GET" }, { path: "/" }, { path: "/__health" },
    { path: "/v2/chat/completions?x=1" }, { path: "/v2/chat/completions/" },
  ]) {
    assert.equal(b.request({ ...options, headers }).response.status, 404);
  }
  assert.equal(b.forwards.length, 0);
});

test("bridge refuses every target except the exact fixed HTTPS endpoint", () => {
  const b = bridge();
  b.stdin.emit("data", token + "\n");
  for (const value of [
    undefined, [target, target], "", "not-a-url",
    "http://www.workbuddy.cn/v2/chat/completions",
    "https://evil.example/v2/chat/completions",
    "https://www.workbuddy.cn.evil.example/v2/chat/completions",
    "https://127.0.0.1/v2/chat/completions",
    "https://www.workbuddy.cn:444/v2/chat/completions",
    "https://user@www.workbuddy.cn/v2/chat/completions",
    "https://www.workbuddy.cn/v2/chat/completions?x=1",
    "https://www.workbuddy.cn/v2/chat/completions#fragment",
    "https://www.workbuddy.cn/v2/chat/completions/",
    "https://www.workbuddy.cn/v2/other",
  ]) {
    const headers = { "x-wb-bridge-token": token };
    if (value !== undefined) headers["x-wb-target"] = value;
    const status = b.request({ headers }).response.status;
    assert.ok(status === 400 || status === 403, `reject target: ${value}`);
  }
  assert.equal(b.forwards.length, 0);
});

test("bridge streams allowed requests and responses without leaking internal headers", () => {
  const b = bridge();
  b.stdin.emit("data", token + "\n");
  const { req, response } = b.request({ headers: {
    "x-wb-bridge-token": token, "x-wb-target": target,
    authorization: "Bearer test-only", "content-type": "application/json",
    host: "127.0.0.1:32123", connection: "keep-alive", "transfer-encoding": "chunked",
  } });
  assert.equal(b.forwards.length, 1);
  const { options, receive, upstream } = b.forwards[0];
  assert.equal(options.hostname, "www.workbuddy.cn");
  assert.equal(options.port, 443);
  assert.equal(options.method, "POST");
  assert.equal(options.path, "/v2/chat/completions");
  assert.equal(options.headers.authorization, "Bearer test-only");
  for (const name of ["x-wb-bridge-token", "x-wb-target", "host", "connection", "transfer-encoding"]) {
    assert.ok(!(name in options.headers), `strip ${name}`);
  }
  assert.equal(req.pipedTo, upstream);
  let streamedTo;
  receive({ statusCode: 401, headers: {
    "content-type": "text/event-stream", connection: "keep-alive",
    "transfer-encoding": "chunked", "www-authenticate": "Bearer",
  }, pipe(res) { streamedTo = res; } });
  assert.equal(response.status, 401, "preserve upstream auth response");
  assert.equal(response.headers["www-authenticate"], "Bearer");
  assert.ok(!("connection" in response.headers));
  assert.ok(!("transfer-encoding" in response.headers));
  assert.equal(streamedTo, response);
});
