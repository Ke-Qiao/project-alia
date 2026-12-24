import assert from 'node:assert/strict';
import { test } from 'node:test';

import { previewCompanionPolicy } from '../../components/views/settings-shadow.ts';
import { createPreviewState } from '../preview/data.ts';

import { mockDataset } from './dataset.ts';
import { createMockHost } from './host.ts';

const origin = 'http://alia.test';
const [admin, member] = mockDataset.accounts;
const policyPath = '/companion/policy';

test('local companion examples reflect unsaved changes without changing the saved policy or counters', () => {
  const now = Date.now();
  const { companion } = createPreviewState(now);
  const { policy } = mockDataset.createRecords(now).policy;
  const before = structuredClone({ companion, policy });
  const check = (edits) => previewCompanionPolicy(companion.shadow, { ...policy, ...edits }).map(record => record.wouldTrigger);
  assert.deepEqual(check({}), [true, false, false]);
  assert.deepEqual(check({ cooldown_seconds: 300, require_response_before_next: false, daily_budget: 4 }), [true, true, true]);
  assert.deepEqual(check({ cooldown_seconds: 300, require_response_before_next: true }), [true, false, false]);
  for (const edit of [{ mode: 'disabled' }, { quiet: true }, { paused: true }, { daily_budget: 0 }, { candidate_ttl_seconds: 5 }]) {
    assert.deepEqual(check(edit), [false, false, false]);
  }
  assert.deepEqual({ companion, policy }, before);
});

async function request(host, path, token, body, method = 'PUT') {
  const response = await host.fetch(`${origin}/api/v1${path}`, {
    method: body ? method : 'GET',
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${token}` },
    body: body && JSON.stringify(body)
  });
  return { status: response.status, data: await response.json() };
}

async function login(host, account) {
  const result = await request(host, '/auth/login', '', { email: account.user.email, password: account.password }, 'POST');
  assert.equal(result.status, 200);
  return result.data.access_token;
}

test('administrators can assign the maintainer role without granting account management', async () => {
  const host = createMockHost(mockDataset, { origin });
  const adminToken = await login(host, admin);
  const path = `/users/${member.user.id}`;
  const updated = await request(host, path, adminToken, { role: 'maintainer' }, 'PATCH');
  assert.equal(updated.status, 200);
  assert.equal(updated.data.role, 'maintainer');
  const staffToken = await login(host, member);
  assert.equal((await request(host, '/users/me', staffToken)).data.role, 'maintainer');
  assert.equal((await request(host, path, staffToken, { role: 'admin' }, 'PATCH')).status, 403);
  assert.equal((await request(host, path, adminToken, { role: 'owner' }, 'PATCH')).status, 400);
});

test('companion revisions, edits and conflict simulation stay with the owner through reload and reset', async () => {
  let saved;
  const open = () => createMockHost(mockDataset, { origin, persistence: {
    load: () => structuredClone(saved),
    save(state) { saved = structuredClone(state); }
  } });
  const host = open();
  const a = await login(host, admin);
  const b = await login(host, member);
  const original = (await request(host, policyPath, a)).data;
  const changed = await request(host, policyPath, a, { expected_revision: original.revision, policy: { ...original.policy, quiet: true } });
  assert.equal(changed.status, 200);
  const second = (await request(host, policyPath, b)).data;
  assert.equal(second.policy.quiet, false);
  host.controls.bumpPolicyRevision();
  const edit = { expected_revision: second.revision, policy: { ...second.policy, daily_budget: 21 } };
  assert.equal((await request(host, policyPath, b, edit)).status, 409);
  const newPolicy = await request(host, policyPath, b, { ...edit, expected_revision: second.revision + 1 });
  assert.equal(newPolicy.status, 200);
  const reloaded = open();
  assert.deepEqual((await request(reloaded, policyPath, a)).data, changed.data);
  assert.deepEqual((await request(reloaded, policyPath, b)).data, newPolicy.data);
  reloaded.controls.reset();
  const token = await login(reloaded, member);
  assert.deepEqual((await request(reloaded, policyPath, token)).data, second);
});

test('companion preview enforces the server’s integer ranges and accepts both endpoints', async () => {
  const host = createMockHost(mockDataset, { origin });
  const token = await login(host, admin);
  const original = (await request(host, policyPath, token)).data;
  const save = (settings, revision = original.revision) => request(host, policyPath, token, { expected_revision: revision, policy: { ...original.policy, ...settings } });
  const invalid = [
    { daily_budget: -1 }, { daily_budget: 25 }, { daily_budget: 1.5 },
    { cooldown_seconds: 29 }, { cooldown_seconds: 86401 },
    { candidate_ttl_seconds: 0 }, { candidate_ttl_seconds: 301 }
  ];
  const results = await Promise.all(invalid.map(value => save(value)));
  results.forEach(result => assert.equal(result.status, 400));
  const minimum = await save({ daily_budget: 0, cooldown_seconds: 30, candidate_ttl_seconds: 1 });
  assert.equal(minimum.status, 200);
  const maximum = await save({ daily_budget: 24, cooldown_seconds: 86400, candidate_ttl_seconds: 300 }, minimum.data.revision);
  assert.equal(maximum.status, 200);
});

test('only admins can publish a deployment and stale drafts cannot replace a committed version', async () => {
  const host = createMockHost(mockDataset, { origin });
  const a = await login(host, admin);
  const b = await login(host, member);
  const path = '/deployment';
  const original = (await request(host, path, a)).data;
  assert.equal(original.active_version, 1);
  const body = { expected_version: 1, deployment: { ...original.deployment, version: 2, cache_review: 'chat' } };
  assert.equal((await request(host, path, b)).status, 403);
  assert.equal((await request(host, path, b, body)).status, 403);
  assert.equal((await request(host, path, a, body)).data.active_version, 2);
  assert.equal((await request(host, path, a, body)).status, 200);
  const stale = { ...body, deployment: { ...body.deployment, cache_review: null } };
  assert.equal((await request(host, path, a, stale)).status, 409);
  const after = (await request(host, path, a)).data;
  assert.equal(after.committed_version, 2);
  assert.equal(after.deployment.cache_review, 'chat');
});
