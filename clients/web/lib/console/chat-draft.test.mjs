import assert from 'node:assert/strict';
import { test } from 'node:test';

import { attachment, budgetError, draftError, maxBytes, newText, prepareDraft, serializeDraft } from './chat-draft.ts';

const text = value => ({ ...newText(), text: value });
const file = (type, size = 2) => attachment(new File([new Uint8Array(size)], 'private-name', { type }));
const acknowledge = (blob, mime) => Promise.resolve({ media_id: crypto.randomUUID(), mime_type: mime, size: blob.size });

test('the intent preserves whitespace, order and selections without embedding bytes or file names', async () => {
  const entries = [
    text('  A\n'), file('image/png'), text('  '), { ...file('video/mp4'), start: '0', end: '240' },
    text('\nB  '), { ...file('audio/x-wav'), start: '5' }, { ...file('application/pdf'), end: '3' }
  ];
  let saved;
  const intent = await prepareDraft({ entries }, acknowledge, draft => { saved = serializeDraft(draft); });
  assert.ok(!saved.includes('private-name') && !saved.includes('"file":'));
  assert.deepEqual(JSON.parse(JSON.stringify(intent.parts)), [
    { type: 'text', text: '  A\n' }, { type: 'media', media_id: intent.parts[1].media_id }, { type: 'text', text: '  ' },
    { type: 'media', media_id: intent.parts[3].media_id, audio_track: 0, start_ms: 0, end_ms: 240 },
    { type: 'text', text: '\nB  ' }, { type: 'media', media_id: intent.parts[5].media_id, start_ms: 5 },
    { type: 'media', media_id: intent.parts[6].media_id, end_page: 3 }
  ]);
  const retry = await prepareDraft(JSON.parse(saved), () => assert.fail('a retry must not upload again'), assert.ok);
  assert.deepEqual(retry, intent);
  const edit = await prepareDraft({ entries: JSON.parse(saved).entries.toReversed() }, acknowledge, assert.ok);
  assert.notEqual(edit.request_id, intent.request_id);
  assert.deepEqual(edit.parts, intent.parts.toReversed());
});

test('partial upload failure keeps each acknowledged reference and never silently drops a missing file', async () => {
  const entries = [file('audio/wav'), file('audio/wav')];
  let saved;
  let calls = 0;
  const upload = (blob, mime) => {
    calls += 1;
    if (calls === 2) throw new Error('interrupted');
    return acknowledge(blob, mime);
  };
  await assert.rejects(prepareDraft({ entries }, upload, draft => { saved = draft; }), { message: 'interrupted' });
  assert.ok(!saved.requestId);
  assert.ok(draftError(JSON.parse(serializeDraft(saved)).entries));
  const retry = await prepareDraft(saved, upload, assert.ok);
  assert.equal(calls, 3);
  assert.equal(retry.parts[0].media_id, saved.entries[0].mediaId);
  assert.notEqual(retry.parts[0].media_id, retry.parts[1].media_id);
});

test('all parts are checked before the first upload, including per-file encoding padding and range boundaries', async () => {
  assert.equal(budgetError([file('audio/mpeg', maxBytes)]), '');
  assert.equal(draftError([text('💡'.repeat(15998)), text('a')]), '');
  const sixteen = [];
  for (let i = 0; i < 16; i++) sixteen.push(file('image/webp'));
  assert.equal(draftError(sixteen), '');
  await Promise.all([
    [file('image/png', maxBytes + 1)], [file('image/png', maxBytes - 1), file('image/png', 1)],
    [file('audio/mpeg', maxBytes), file('audio/mpeg', 1)], [file('video/mp4', 0)], [file('application/zip')],
    [file('audio/wav'), { ...file('video/mp4'), start: '1', end: '1' }], [file('image/jpeg'), { ...file('application/pdf'), start: '0' }],
    [...sixteen, text('a')], [text('💡'.repeat(15999)), text('a')], [text('  \n\t')], [text('a\0b')]
  ].map(async entries => {
    let calls = 0;
    await assert.rejects(prepareDraft({ entries }, () => { calls += 1; }, assert.ok));
    assert.equal(calls, 0);
  }));
});
