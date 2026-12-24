import assert from 'node:assert/strict';
import { test } from 'node:test';

import { summarizeDevice, summarizeHealth } from './telemetry.ts';

test('a discovery name never proves a device is online and cannot follow a different probe identity', () => {
  const info = { device_id: 'old', device_name: '旧设备', status: 'bound' };
  const probe = { device_id: 'new', online: true };
  assert.equal(summarizeDevice(info, undefined).online, null);
  assert.deepEqual(summarizeDevice(info, probe), { name: 'new', online: true, state: 'online', id: 'new' });
  assert.equal(summarizeDevice(info, { device_id: 'old', online: false }).state, 'offline');
  assert.equal(summarizeDevice(info, probe, 503).online, null);
  assert.equal(summarizeDevice(info, probe, 0).state, 'unknown');
  for (const status of [401, 403, 404]) {
    assert.deepEqual(summarizeDevice(info, probe, status), { name: '设备', online: null, id: null, state: 'unavailable' });
  }
});

test('empty, stale and degraded health reports do not become a green all-clear', () => {
  const data = { status: 'ok', version: 'test', modules: { interaction: { status: 'healthy' }, execution: { status: 'healthy' } } };
  const summary = summarizeHealth(data, false);
  assert.equal(summary.ok, true);
  assert.equal(summary.healthy, 2);
  assert.equal(summary.interactionReady, true);
  assert.equal(summarizeHealth({ ...data, modules: {} }, false).ok, null);
  assert.equal(summarizeHealth(data, true).interactionReady, null);
  assert.equal(summarizeHealth(data, true).ok, null);
  assert.equal(summarizeHealth({ ...data, status: 'degraded' }, false).ok, false);
  data.modules.interaction.status = 'unhealthy';
  assert.equal(summarizeHealth(data, false).ok, false);
  assert.equal(summarizeHealth(data, false).interactionReady, false);
});

test('the server registry names the conversation module independently of speech and the harness', () => {
  const data = {
    version: '0.1.0', status: 'ok',
    modules: { conversation: { status: 'healthy' }, stt: { status: 'healthy' }, harness: { status: 'healthy' } }
  };
  assert.equal(summarizeHealth(data, false).interactionReady, true);
  data.modules.conversation.status = 'unhealthy';
  assert.equal(summarizeHealth(data, false).interactionReady, false);
  assert.equal(summarizeHealth(data, true).interactionReady, null);
});
