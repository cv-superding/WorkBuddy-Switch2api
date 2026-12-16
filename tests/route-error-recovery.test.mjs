import assert from "node:assert/strict";
import test from "node:test";
import { Children, isValidElement } from "react";
import { loadFrontend } from "./helpers/frontend-fixture.mjs";

function findBoundary(element) {
  if (!isValidElement(element)) return;
  if (typeof element.type?.getDerivedStateFromError === "function") return element;
  for (const child of Children.toArray(element.props.children)) {
    const found = findBoundary(child);
    if (found) return found;
  }
}

async function layout(t) {
  const fixture = await loadFrontend(t);
  fixture.mockApi("getStatus", async () => ({ running: false }));
  const driver = fixture.createHookDriver(fixture.Layout);
  return {
    render(pathname, search = "") {
      fixture.setLocation({ pathname, search });
      const boundary = findBoundary(driver.render());
      assert.ok(boundary, "the actual Layout must wrap its route outlet in an error boundary");
      return boundary;
    },
  };
}

// Check the real Layout's React reconciliation identity, not source-code text.
// React replaces a class instance when its element's key or type changes.
function reconcile(previous, element) {
  if (!previous || previous.key !== element.key || previous.type !== element.type) {
    return { key: element.key, type: element.type, instance: new element.type(element.props) };
  }
  previous.instance.props = element.props;
  return previous;
}

test("leaving a crashed route gives a healthy route a fresh error boundary without clicking Retry", async (t) => {
  const { render } = await layout(t);
  const broken = render("/credit-stats");
  let mounted = reconcile(null, broken);
  const error = new Error("synthetic render failure");
  mounted.instance.state = broken.type.getDerivedStateFromError(error);
  assert.equal(mounted.instance.render().props.role, "alert");

  const healthy = render("/settings");
  mounted = reconcile(mounted, healthy);
  assert.equal(mounted.instance.state.error, null);
  assert.equal(mounted.instance.render(), healthy.props.children);
});

test("rerendering or changing a query on the same route preserves its boundary and error state", async (t) => {
  const { render } = await layout(t);
  const element = render("/");
  const mounted = reconcile(null, element);
  const error = new Error("same route");
  mounted.instance.state = element.type.getDerivedStateFromError(error);
  const next = reconcile(mounted, render("/", "?tab=international"));
  assert.equal(next.instance, mounted.instance);
  assert.equal(next.instance.state.error, error);
});

test("manual Retry still clears a same-route error", async (t) => {
  const { render } = await layout(t);
  const element = render("/credit-stats");
  const { instance } = reconcile(null, element);
  instance.state = element.type.getDerivedStateFromError(new Error("retryable"));
  // Class setState normally delegates to React's renderer; apply its state patch here.
  instance.setState = (patch) => { instance.state = { ...instance.state, ...patch }; };
  const alert = instance.render();
  function retryButton(node) {
    if (!isValidElement(node)) return;
    if (Children.toArray(node.props.children).includes("重试")) return node;
    for (const child of Children.toArray(node.props.children)) {
      const found = retryButton(child);
      if (found) return found;
    }
  }
  const retry = retryButton(alert);
  assert.ok(retry);
  retry.props.onClick();
  assert.equal(instance.state.error, null);
  assert.equal(instance.render(), element.props.children);
});
