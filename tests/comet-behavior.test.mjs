import assert from 'node:assert/strict';
import test from 'node:test';
import { runnerImport } from 'vite';

const { module: behavior } = await runnerImport('./src/lib/comet-behavior.ts', { configFile: false });
const { reactionRemaining, hasRecentAgentActivity, cometMood, agentMood, AGENT_REACTION_MS } = behavior;
const idle = { dragging: false, interaction: null, reaction: null, sleeping: false, active: false, stretching: false };

test('task reactions use event time and never replay old, future, or invalid events', () => {
  const now = 100_000;
  assert.equal(reactionRemaining(now - 2000, AGENT_REACTION_MS, now), 6500);
  for (const at of [0, NaN, Infinity, now + 1, now - AGENT_REACTION_MS, now - 90_000]) {
    assert.equal(reactionRemaining(at, AGENT_REACTION_MS, now), 0);
  }
  for (const duration of [NaN, Infinity, -1, 0]) assert.equal(reactionRemaining(now, duration, now), 0);
});

test('recent log activity expires and missing counts cannot keep a pet working', () => {
  assert.equal(hasRecentAgentActivity(10_000, [{ active: 1 }], 99_999), true);
  assert.equal(hasRecentAgentActivity(10_000, [{ active: 1 }], 100_000), false);
  assert.equal(hasRecentAgentActivity(10_000, [{ active: 0 }, { active: NaN }, { active: Infinity }], 20_000), false);
  assert.equal(hasRecentAgentActivity(20_001, [{ active: 1 }], 20_000), false);
});

test('carrying takes priority over interactions, task reactions, and sleep', () => {
  assert.equal(cometMood({ ...idle, dragging: true, interaction: 'eat', reaction: 'alert', sleeping: true, active: true }), 'carried');
});

test('care interrupts task reactions without replacing the underlying task state', () => {
  const watching = { ...idle, active: true };
  assert.equal(cometMood({ ...watching, reaction: agentMood('error'), interaction: 'play' }), 'play');
  assert.equal(cometMood({ ...watching, reaction: agentMood('error') }), 'alert');
  assert.equal(cometMood(watching), 'working');
});

test('completion and errors temporarily interrupt a nap, then restore it', () => {
  const nap = { ...idle, sleeping: true, active: true };
  assert.equal(cometMood({ ...nap, reaction: agentMood('complete') }), 'happy');
  assert.equal(cometMood({ ...nap, reaction: agentMood('reply') }), 'happy');
  assert.equal(cometMood({ ...nap, reaction: agentMood('error') }), 'alert');
  assert.equal(cometMood({ ...nap, reaction: agentMood('cancelled') }), 'alert');
  assert.equal(cometMood(nap), 'sleep');
});

test('idle stretches never displace sleep or recent agent activity', () => {
  assert.equal(cometMood({ ...idle, stretching: true }), 'stretch');
  assert.equal(cometMood({ ...idle, stretching: true, active: true }), 'working');
  assert.equal(cometMood({ ...idle, stretching: true, sleeping: true }), 'sleep');
  assert.equal(cometMood(idle), 'awake');
});
