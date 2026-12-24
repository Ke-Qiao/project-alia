import assert from 'node:assert/strict';
import { test } from 'node:test';

import { DEMO_LIGHT_ID, DEMO_NECK_ID, mockDataset } from './dataset.ts';
import { createMockHost } from './host.ts';

test('the design replay preserves the session and non-demo records, and each device event follows its own request', async () => {
  const origin = 'http://alia.test';
  let at = Date.parse('2026-12-21T11:30:00Z');
  let saved;
  const host = createMockHost(mockDataset, { origin, now: () => at, persistence: {
    load: () => null, save(state) { saved = structuredClone(state); }
  } });
  const request = (path, body, token) => host.fetch(origin + '/api/v1/' + path, {
    method: body ? 'POST' : 'GET',
    body: body && JSON.stringify(body),
    headers: token ? { authorization: 'Bearer ' + token } : {}
  });
  const [admin] = mockDataset.accounts;
  const auth = await (await request('auth/login', { email: admin.user.email, password: admin.password })).json();
  const token = auth.access_token;
  await request('conversations', { title: '我的对话' }, token);
  const original = structuredClone(saved);
  const get = id => saved.effects.find(record => record.effect_id === id);
  const confirm = id => request('effects/' + id + '/confirm', { intent_digest: get(id).intent_digest }, token);
  const { controls } = host;
  at += 3_600_000;
  controls.replayApprovals();
  assert.equal(Date.parse(get(DEMO_NECK_ID).approval_expires_at) - at, 38000);
  assert.equal(Date.parse(get(DEMO_LIGHT_ID).approval_expires_at) - at, 220000);
  controls.completeEffect(DEMO_NECK_ID);
  assert.equal(get(DEMO_NECK_ID).status, 'proposed');
  controls.expireApproval(DEMO_NECK_ID);
  assert.equal((await confirm(DEMO_NECK_ID)).status, 409);
  controls.replayApprovals();
  controls.setDeviceOnline(false);
  assert.equal((await confirm(DEMO_NECK_ID)).status, 409);
  assert.equal(get(DEMO_NECK_ID).status, 'proposed');
  assert.equal((await confirm(DEMO_LIGHT_ID)).status, 200);
  controls.completeEffect(DEMO_LIGHT_ID);
  assert.ok(get(DEMO_LIGHT_ID).completion.receipt.summary.includes('40%'));
  controls.setDeviceOnline(true);
  controls.replayApprovals();
  assert.equal((await confirm(DEMO_NECK_ID)).status, 200);
  controls.expireApproval(DEMO_NECK_ID);
  assert.equal(get(DEMO_NECK_ID).status, 'dispatched');
  controls.setDeviceOnline(false);
  controls.completeEffect(DEMO_NECK_ID);
  assert.equal(get(DEMO_NECK_ID).status, 'dispatched');
  controls.timeoutEffect(DEMO_NECK_ID);
  assert.equal(controls.deviceState(), 'offline');
  assert.equal(get(DEMO_NECK_ID).status, 'unknown');
  controls.setDeviceOnline(true);
  controls.completeEffect(DEMO_NECK_ID);
  assert.equal(controls.deviceState(), 'online');
  assert.equal(get(DEMO_NECK_ID).status, 'succeeded');
  assert.equal(get(DEMO_LIGHT_ID).status, 'proposed');
  assert.deepEqual(saved.effects.slice(2), original.effects.slice(2));
  assert.deepEqual(saved.chat, original.chat);
  assert.deepEqual(saved.policy, original.policy);
  assert.deepEqual(saved.accessTokens, original.accessTokens);
});

test('read-only polling cannot overwrite another tab’s sign-in or resurrect a removed binding', async () => {
  const origin = 'http://alia.test';
  let storage = null;
  const persistence = {
    load: () => structuredClone(storage),
    save(value) { storage = structuredClone(value); }
  };
  const first = createMockHost(mockDataset, { origin, persistence });
  const second = createMockHost(mockDataset, { origin, persistence });
  const [admin] = mockDataset.accounts;
  const api = origin + '/api/v1/';
  const login = await second.fetch(api + 'auth/login', { method: 'POST', body: JSON.stringify({ email: admin.user.email, password: admin.password }) });
  const auth = await login.json();
  const headers = { Authorization: 'Bearer ' + auth.access_token };
  await first.fetch(origin + '/health');
  assert.equal(storage.accessTokens[auth.access_token], admin.user.id);
  first.reload();
  assert.equal((await first.fetch(api + 'device/status', { headers })).status, 200);
  await second.fetch(api + 'device/unbind', { method: 'POST', headers });
  await first.fetch(api + 'device/status', { headers });
  first.reload();
  assert.equal(first.controls.deviceState(), 'unbound');
  assert.equal((await first.fetch(api + 'device/status', { headers })).status, 404);
  const digest = storage.effects.find(item => item.effect_id === DEMO_NECK_ID).intent_digest;
  const confirm = await first.fetch(api + 'effects/' + DEMO_NECK_ID + '/confirm', { method: 'POST', headers, body: JSON.stringify({ intent_digest: digest }) });
  assert.equal(confirm.status, 409);
});

test('effect history pages use the last item as an exclusive cursor within the same request', async () => {
  const origin = 'http://alia.test';
  const api = origin + '/api/v1/';
  const host = createMockHost(mockDataset, { origin });
  const [admin] = mockDataset.accounts;
  const login = await host.fetch(api + 'auth/login', { method: 'POST', body: JSON.stringify({ email: admin.user.email, password: admin.password }) });
  const headers = { Authorization: 'Bearer ' + (await login.json()).access_token };
  const list = async query => (await host.fetch(api + 'effects?' + query, { headers })).json();
  const [first] = await list('limit=1');
  const [second] = await list('limit=1&before=' + first.effect_id);
  assert.equal(first.effect_id, DEMO_NECK_ID);
  assert.equal(second.effect_id, DEMO_LIGHT_ID);
  assert.deepEqual(await list('request_id=' + first.key.request_id), [first]);
  assert.deepEqual(await list('request_id=' + first.key.request_id + '&before=' + second.effect_id), []);
  assert.deepEqual(await list('before=not-my-request'), []);
  assert.equal((await host.fetch(api + 'effects?limit=0', { headers })).status, 400);
});
