import assert from 'node:assert/strict';
import { test } from 'node:test';

import { actionPhase, approvalRemaining, approvalRestriction, completionText, deviceAcknowledged, matchesDecision, mergeDecision, needsOperation, observeEffect, pendingStopRequest, physicalToolName, readOperation, submittedOperationId } from './action-evidence.ts';
import { presentAction } from './action-presentation.ts';

const now = Date.parse('2026-12-21T11:30:00Z');
const identity = {
  operation_id: '00000000-0000-4000-8000-000000000001',
  owner_id: '00000000-0000-4000-8000-000000000002',
  device_id: '00000000-0000-4000-8000-000000000003',
  boot_id: '00000000-0000-4000-8000-000000000004',
  adapter_id: 'desk_arm', revision: 'v1', capability: 'move', capability_pin: 'pinned'
};
const submitted = {
  effect_id: 'start', key: { user_id: identity.owner_id }, tool_name: 'embodiment_desk_arm_start',
  status: 'succeeded', arguments: { destination: 'dock' }, approved_at: new Date(now).toISOString(),
  completion: { status: 'succeeded', receipt: { output: { identity, status: 'submitting' } } }
};
const operation = {
  identity, start_effect_id: 'start', cancel_effect_id: null,
  status: 'running', stopped: null, resources: ['elbow']
};
const stopped = { observed_at_ms: now, evidence: { operation_controller: 'stopped' } };
const proposal = {
  effect_id: 'cancel', key: submitted.key, tool_name: 'embodiment_desk_arm_cancel',
  status: 'proposed', arguments: { operation_id: identity.operation_id }, requires_confirmation: true
};

test('a successful tool call is a submission, and a cancelled device needs evidence of a physical stop', () => {
  assert.equal(submittedOperationId(submitted), identity.operation_id);
  assert.equal(actionPhase(observeEffect(submitted, []), now), 'unknown');
  for (const status of ['submitting', 'accepted', 'running', 'cancelling']) {
    assert.equal(actionPhase(observeEffect(submitted, [{ ...operation, status }]), now), 'dispatched');
  }
  for (const status of ['succeeded', 'failed', 'cancelled']) {
    for (const incomplete of [null, { observed_at_ms: now }, { ...stopped, evidence: null }, { ...stopped, observed_at_ms: 0 }]) {
      assert.equal(actionPhase(observeEffect(submitted, [{ ...operation, status, stopped: incomplete }]), now), 'unknown');
    }
    const observed = observeEffect(submitted, [{ ...operation, status, stopped }]);
    assert.equal(actionPhase(observed, now), status === 'cancelled' ? 'stopped' : status);
    assert.equal(observed.operation.stoppedAt, now);
  }
  assert.equal(submitted.completion.receipt.output.status, 'submitting');
  assert.equal(submitted.operation, undefined);
});

test('receipts from another effect, adapter, owner or device incarnation cannot confirm the original action', () => {
  const terminal = { ...operation, status: 'succeeded', stopped };
  assert.equal(actionPhase(observeEffect(submitted, [{ ...terminal, created_at_ms: now + 100 }]), now), 'unknown');
  assert.equal(actionPhase(observeEffect(submitted, [{ ...terminal, last_feedback_at_ms: now - 100 }]), now), 'unknown');
  assert.equal(readOperation(submitted, { ...terminal, start_effect_id: 'other' }), null);
  for (const key of Object.keys(identity)) {
    const replacement = key.endsWith('_id') ? '00000000-0000-4000-8000-000000000011' : 'different';
    assert.equal(readOperation(submitted, { ...terminal, identity: { ...identity, [key]: replacement } }), null, key);
  }
  const unconfirmed = { ...submitted, status: 'unknown', completion: { status: 'unknown', reason: 'timeout' } };
  assert.equal(actionPhase(observeEffect(unconfirmed, [null, {}, { ...terminal, identity: { ...identity, owner_id: 'other' } }]), now), 'unknown');
  assert.equal(actionPhase(observeEffect(unconfirmed, [terminal]), now), 'succeeded');
  assert.equal(submittedOperationId({ ...proposal, arguments: { operation_id: '../other' } }), null);
});

test('a stop proposal can only link to this active operation and a matching cancellation still waits for evidence', () => {
  const current = observeEffect(submitted, [operation]);
  const unrelated = [
    { ...proposal, key: { user_id: 'other' } },
    { ...proposal, arguments: { operation_id: identity.boot_id } },
    { ...proposal, tool_name: 'embodiment_other_cancel' },
    { ...proposal, approval_expires_at: new Date(now).toISOString() },
    { ...proposal, status: 'approved' }
  ];
  assert.equal(pendingStopRequest(current, unrelated, now), undefined);
  assert.equal(pendingStopRequest(current, [...unrelated, proposal], now), proposal);
  const cancellation = { ...proposal, status: 'succeeded', completion: submitted.completion };
  const cancelling = { ...operation, cancel_effect_id: proposal.effect_id, status: 'cancelling' };
  assert.equal(pendingStopRequest(observeEffect(submitted, [cancelling]), [proposal], now), undefined);
  assert.equal(readOperation(cancellation, operation), null);
  assert.equal(actionPhase(observeEffect(cancellation, [cancelling]), now), 'dispatched');
  assert.equal(actionPhase(observeEffect(cancellation, [{ ...cancelling, status: 'cancelled', stopped }]), now), 'stopped');
});

test('worker dispatch and host cancellation cannot prove that the device received a command', () => {
  assert.equal(deviceAcknowledged({ ...submitted, status: 'dispatched' }), false);
  const cancellation = { ...proposal, status: 'succeeded', completion: submitted.completion };
  const cancelling = { ...operation, cancel_effect_id: proposal.effect_id, status: 'cancelling' };
  const lateStart = { ...cancelling, last_confirmed_status: 'running' };
  assert.equal(deviceAcknowledged(observeEffect(submitted, [cancelling])), false);
  assert.equal(deviceAcknowledged(observeEffect(cancellation, [cancelling])), false);
  assert.equal(deviceAcknowledged(observeEffect(submitted, [lateStart])), true);
  assert.equal(deviceAcknowledged(observeEffect(cancellation, [lateStart])), false);
  assert.equal(deviceAcknowledged(observeEffect(cancellation, [{ ...cancelling, last_confirmed_status: 'cancelling' }])), true);
});

test('a late decision cannot replace a different intent or roll back the result a poll already observed', () => {
  const requested = { ...proposal, intent_digest: 'intent' };
  const approved = { ...requested, status: 'approved', approved_by: identity.owner_id };
  const dispatched = { ...approved, status: 'dispatched' };
  const finished = { ...dispatched, status: 'succeeded' };
  assert.equal(matchesDecision(requested, approved, 'approve'), true);
  assert.equal(matchesDecision(requested, finished, 'approve'), true);
  assert.equal(matchesDecision(requested, approved, 'reject'), false);
  assert.equal(matchesDecision(requested, { ...approved, status: 'cancelled' }, 'withdraw'), true);
  assert.equal(mergeDecision(requested, approved), approved);
  assert.equal(mergeDecision(dispatched, approved), dispatched);
  assert.equal(mergeDecision(finished, approved), finished);
  for (const changed of [{ effect_id: 'other' }, { key: { user_id: 'other' } }, { intent_digest: 'other' }, { tool_name: 'other' }]) {
    const mismatch = { ...approved, ...changed };
    assert.equal(matchesDecision(requested, mismatch, 'approve'), false);
    assert.equal(mergeDecision(requested, mismatch), requested);
  }
});

test('only explicit proposals allow a decision, missing expiry stays empty and a withdrawal is distinct from a physical stop', () => {
  assert.equal(approvalRemaining(proposal, now), null);
  assert.equal(approvalRemaining({ ...proposal, approval_expires_at: null }, now), null);
  assert.equal(approvalRemaining({ ...proposal, approval_expires_at: 'bad' }, now), null);
  assert.equal(actionPhase(proposal, now), 'pending');
  assert.equal(needsOperation(proposal), false);
  assert.equal(actionPhase({ ...proposal, requires_confirmation: false }, now), 'queued');
  const expires = { ...proposal, approval_expires_at: new Date(now + 1000).toISOString() };
  assert.equal(approvalRemaining(expires, now), 1000);
  assert.equal(actionPhase(expires, now + 1000), 'expired');
  assert.equal(actionPhase({ ...proposal, status: 'cancelled' }, now), 'rejected');
  assert.equal(actionPhase({ ...proposal, status: 'cancelled', approved_at: new Date(now).toISOString() }, now), 'cancelled');
  const receipt = { summary: '设备已确认停稳' };
  assert.equal(actionPhase({ ...submitted, status: 'cancelled', completion: { status: 'succeeded', receipt } }, now), 'cancelled');
  assert.equal(completionText({ completion: { status: 'failed', evidence: { message: 'Gateway offline' } } }), 'Gateway offline');
});

test('an administrative proposal cannot be approved by a member or a maintainer after a role change', () => {
  const restricted = { ...proposal, required_role: 'admin' };
  assert.equal(approvalRestriction(proposal, 'user'), null);
  assert.ok(approvalRestriction(restricted, 'user'));
  assert.ok(approvalRestriction(restricted, 'maintainer'));
  assert.equal(approvalRestriction(restricted, 'admin'), null);
  assert.ok(approvalRestriction({ ...proposal, required_role: 'unrecognized' }, 'admin'));
});

function presentation(tool, args, preview = false) {
  return presentAction({ tool_name: tool, arguments: args }, preview, physicalToolName(tool));
}

test('live light switches and gain controls show actual units, without demo brightness or target names', () => {
  const light = 'home_assistant_light_control';
  assert.equal(presentation(light, { entity_id: 'light.study', state: 'off' }).title, '关闭light.study');
  assert.equal(presentation(light, { name: '走廊灯', state: 'on' }).title, '打开走廊灯');
  assert.equal(presentation(light, { entity_id: 'light.study', brightness_pct: 40 }, true).title, '把书房灯调到 40%');
  const volume = 'embedded_volume_control';
  const change = presentation(volume, { operation: 'set', channel_id: 'embedded:one', capture_volume: 0, playback_volume: 1.5 });
  assert.equal(change.summary, '麦克风增益 0×、扬声器增益 1.5× · embedded:one');
  assert.equal(presentation(volume, { operation: 'get' }).title, '读取设备音量');
  const neck = 'embodiment_neck_start';
  const args = { target: 'user', yaw_deg: 20 };
  assert.equal(presentation(neck, args, true).title, '转头看你');
  assert.equal(presentation(neck, args).target, '设备');
  assert.equal(presentation(neck, args).summary, JSON.stringify(args));
});
