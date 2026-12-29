import assert from "node:assert/strict";
import crypto from "node:crypto";
import { EventEmitter, once } from "node:events";
import { readFileSync } from "node:fs";
import { PassThrough } from "node:stream";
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
      const upstream = new PassThrough();
      upstream.setTimeout = () => upstream;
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
    const response = Object.assign(new PassThrough(), {
      status: undefined,
      headers: undefined,
      body: undefined,
      headersSent: false,
      headWrites: 0,
      endWrites: 0,
      writeHead(status, values) {
        this.headWrites += 1;
        this.status = status;
        this.headers = values;
        this.headersSent = true;
      },
      end(body) {
        this.endWrites += 1;
        this.body = body;
        return PassThrough.prototype.end.call(this, body);
      },
    });
    const req = Object.assign(new PassThrough(), {
      method, url: path, headers, aborted: false,
      pipe(upstream) {
        this.pipedTo = upstream;
        return PassThrough.prototype.pipe.call(this, upstream);
      },
    });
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
  receive(Object.assign(new PassThrough(), { statusCode: 401, headers: {
    "content-type": "text/event-stream", connection: "keep-alive",
    "transfer-encoding": "chunked", "www-authenticate": "Bearer",
  }, pipe(res) { streamedTo = res; } }));
  assert.equal(response.status, 401, "preserve upstream auth response");
  assert.equal(response.headers["www-authenticate"], "Bearer");
  assert.ok(!("connection" in response.headers));
  assert.ok(!("transfer-encoding" in response.headers));
  assert.equal(streamedTo, response);
});

function authorizedRequest(b) {
  return b.request({ headers: { "x-wb-bridge-token": token, "x-wb-target": target } });
}

function upstreamResponse() {
  return Object.assign(new PassThrough(), {
    statusCode: 200, headers: { "content-type": "text/event-stream" },
  });
}

test("closing a downstream response destroys its outstanding HTTPS request and response", async () => {
  const b = bridge();
  b.stdin.emit("data", token + "\n");
  const { response } = authorizedRequest(b);
  const forward = b.forwards[0];
  const upstreamRes = upstreamResponse();
  forward.receive(upstreamRes);
  response.destroy();
  await once(response, "close");
  assert.equal(forward.upstream.destroyed, true);
  assert.equal(upstreamRes.destroyed, true);
});

test("aborting an upload destroys its outstanding HTTPS request", () => {
  const b = bridge();
  b.stdin.emit("data", token + "\n");
  const { req } = authorizedRequest(b);
  req.write("partial request body");
  req.aborted = true;
  req.emit("aborted");
  assert.equal(b.forwards[0].upstream.destroyed, true);
  assert.doesNotThrow(() => req.emit("error", new Error("upload aborted")));
});

test("late upstream errors and responses cannot write to a disconnected client", async () => {
  const b = bridge();
  b.stdin.emit("data", token + "\n");
  const { response } = authorizedRequest(b);
  response.destroy();
  await once(response, "close");
  const forward = b.forwards[0];
  forward.upstream.emit("error", new Error("late upstream failure"));
  const upstreamRes = upstreamResponse();
  forward.receive(upstreamRes);
  assert.equal(response.headWrites, 0);
  assert.equal(response.endWrites, 0);
  assert.equal(upstreamRes.destroyed, true);
  assert.doesNotThrow(() => upstreamRes.emit("error", new Error("late response failure")));
});

test("upstream response errors after cancellation are handled without writing to the client", async () => {
  const b = bridge();
  b.stdin.emit("data", token + "\n");
  const { response } = authorizedRequest(b);
  const upstreamRes = upstreamResponse();
  b.forwards[0].receive(upstreamRes);
  response.destroy();
  await once(response, "close");
  assert.doesNotThrow(() => upstreamRes.emit("error", new Error("response aborted")));
  assert.equal(response.headWrites, 1);
  assert.equal(response.endWrites, 0);
});

test("a normally finished response retains the upstream keep-alive connection", async () => {
  const b = bridge();
  b.stdin.emit("data", token + "\n");
  const { response } = authorizedRequest(b);
  const closed = once(response, "close");
  response.resume();
  response.end("complete");
  await closed;
  assert.equal(response.writableFinished, true);
  assert.equal(b.forwards[0].upstream.destroyed, false);
});

test("an upstream error keeps the initial 502 response and closes an already started stream", async () => {
  const pending = bridge();
  pending.stdin.emit("data", token + "\n");
  const initial = authorizedRequest(pending).response;
  pending.forwards[0].upstream.emit("error", new Error("fixture connection failure"));
  assert.equal(initial.status, 502);
  assert.deepEqual(JSON.parse(initial.body), { error: "fixture connection failure" });

  const streaming = bridge();
  streaming.stdin.emit("data", token + "\n");
  const { response } = authorizedRequest(streaming);
  const upstreamRes = upstreamResponse();
  streaming.forwards[0].receive(upstreamRes);
  const closed = once(response, "close");
  upstreamRes.emit("error", new Error("fixture stream failure"));
  await closed;
  assert.equal(response.status, 200);
  assert.equal(response.destroyed, true);
  assert.equal(response.endWrites, 0);
  assert.equal(streaming.forwards[0].upstream.destroyed, true);
});
