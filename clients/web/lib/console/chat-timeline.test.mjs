import assert from 'node:assert/strict';
import { test } from 'node:test';

import { conversationTimeline, inspectedTurn, mediaLabel } from './chat-timeline.ts';

const action = (id, request, source) => ({ id, record: { key: { request_id: request }, source_event_id: source } });

test('an early effect attaches to its committed reply, and missing or conflicting links stay separate', () => {
  const old = { id: 'reply-1', role: 'assistant', turn_id: 'turn-1', source_event_id: 'input-1' };
  const next = { id: 'reply-2', role: 'assistant', turn_id: 'turn-2', source_event_id: 'input-2' };
  const exact = action('a-1', 'turn-2', 'input-2');
  const conflict = action('a-2', 'turn-1', 'input-2');
  const missing = action('a-3');
  const event = { turn_id: 'turn-2', sequence: 1, payload: { effect_id: 'a-1' } };
  const model = conversationTimeline([old, next], [event], [exact, conflict, missing]);
  assert.deepEqual(model.actionsByMessage.get(next.id), [exact]);
  assert.deepEqual(model.unlinked, [conflict, missing]);
  assert.equal(model.actionsByMessage.has(old.id), false);
  assert.equal(model.latestReply, next);
  assert.deepEqual(conversationTimeline([old, next], [{ turn_id: 'later', payload: {} }], []).latestReply, undefined);
});

test('events with explicit message ids resolve only within the matching turn', () => {
  const reply = { id: 'linked', role: 'assistant' };
  const events = [
    { turn_id: 'turn', sequence: 1, payload: { message_id: reply.id } },
    { turn_id: 'turn', sequence: 2, payload: { effect_id: 'proposal' } }
  ];
  const actionByEffect = { id: 'proposal', record: { key: { request_id: 'older-key' } } };
  const model = conversationTimeline([reply], events, [actionByEffect]);
  assert.deepEqual(model.eventsByMessage.get(reply.id), events);
  assert.deepEqual(model.actionsByMessage.get(reply.id), [actionByEffect]);
});

test('inspecting an earlier reply keeps its own ordered events and actions after a later turn arrives', () => {
  const previous = { id: 'one', role: 'assistant', turn_id: 'turn-1' };
  const latest = { id: 'two', role: 'assistant', turn_id: 'turn-2' };
  const first = { turn_id: previous.turn_id, sequence: 1 };
  const second = { turn_id: previous.turn_id, sequence: 2 };
  const third = { turn_id: latest.turn_id, sequence: 1 };
  const oldAction = action('a-1', previous.turn_id);
  const newAction = action('a-2', latest.turn_id);
  const model = conversationTimeline([previous, latest], [second, first, third], [oldAction, newAction, action('unlinked')]);
  assert.deepEqual(inspectedTurn(model, previous.id), { reply: previous, events: [first, second], actions: [oldAction], historical: true });
  assert.deepEqual(inspectedTurn(model, null), { reply: latest, events: [third], actions: [newAction], historical: false });
  assert.equal(inspectedTurn(model, 'missing').reply, latest);
  assert.deepEqual(model.eventsByMessage.get(previous.id), [second, first]);
});

test('history descriptions distinguish original, selected and unavailable media without altering text', () => {
  const parts = [
    { type: 'text', text: '  \n' }, { type: 'image', available: false, derived: false },
    { type: 'video', available: true, derived: true, audio_track: 0, end_ms: 7 },
    { type: 'audio', available: true, derived: true, start_ms: 4 },
    { type: 'document', mime_type: 'application/pdf', available: false, derived: true, end_page: 2 },
    { type: 'document', mime_type: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document', available: true, derived: false },
    { type: 'document', mime_type: 'application/vnd.oasis.opendocument.text', available: false, derived: false }
  ];
  assert.deepEqual(parts.map(part => (part.type === 'text' ? part.text : mediaLabel(part))), [
    '  \n', '图片 · 原件 · 已不可用', '视频 · 音轨 0 · 0 ms 至 7 ms · 选取片段',
    '音频 · 4 ms 至结尾 · 选取片段', 'PDF 文档 · 第 1 页至第 2 页 · 选取片段 · 已不可用',
    'DOCX 文档 · 原件', 'ODT 文档 · 原件 · 已不可用'
  ]);
});
