const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const ts = require('typescript');

const filename = path.resolve(__dirname, '../lib/chat/initiative-message.ts');
const output = ts.transpileModule(fs.readFileSync(filename, 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  fileName: filename,
  reportDiagnostics: true,
});
assert.deepEqual(
  (output.diagnostics ?? []).filter(
    (diagnostic) => diagnostic.category === ts.DiagnosticCategory.Error
  ),
  []
);
const loaded = { exports: {} };
new Function('module', 'exports', output.outputText)(loaded, loaded.exports);
const initiative = loaded.exports;

const REALISTIC_DECISION_ID = `decision:${'d'.repeat(751 - 'decision:'.length)}`;
assert.equal(REALISTIC_DECISION_ID.length, 751);

function automaticEvent(overrides = {}) {
  return {
    id: '00000000-0000-4000-8000-000000000010',
    turn_id: '00000000-0000-4000-8000-000000000011',
    sequence: 0,
    event_type: 'affective_automatic_opening',
    actor: 'initiative',
    payload: {
      turn_origin: 'initiative',
      cognitive_origin: 'initiative_assistant',
      delivery: 'web_chat_persisted',
      delivery_kind: 'affective_automatic',
      automatic_trigger: true,
      observation_provenance: 'operator_simulation',
      message_id: '00000000-0000-4000-8000-000000000012',
      delivery_id: '00000000-0000-4000-8000-000000000013',
      source: {
        cognitive_event_seq: 42,
        cognitive_event_id: `web-affective-observation:${'a'.repeat(64)}`,
        decision_id: REALISTIC_DECISION_ID,
        episode_id: 'episode:web-affective-observation:42',
        thought_id: 'thought:current-user:42',
      },
      tts: false,
    },
    ...overrides,
  };
}

test('Chat source uses exact message and delivery ids with domain cognitive ids', () => {
  const event = automaticEvent();
  assert.deepEqual(initiative.trustedInitiativeMessageSource(event), {
    messageId: '00000000-0000-4000-8000-000000000012',
    deliveryId: '00000000-0000-4000-8000-000000000013',
    eventSequence: 42,
  });
  const index = initiative.indexTrustedInitiativeMessageSources([event]);
  assert.deepEqual(index.get('00000000-0000-4000-8000-000000000012'), {
    messageId: '00000000-0000-4000-8000-000000000012',
    deliveryId: '00000000-0000-4000-8000-000000000013',
    eventSequence: 42,
  });
});

test('Chat never guesses initiative source when exact provenance is missing or tampered', () => {
  const baseline = automaticEvent();
  const payload = baseline.payload;
  for (const event of [
    { ...baseline, event_type: 'assistant_message' },
    { ...baseline, actor: 'assistant' },
    { ...baseline, id: 'not-a-uuid' },
    { ...baseline, turn_id: 'not-a-uuid' },
    { ...baseline, payload: { ...payload, message_id: undefined } },
    { ...baseline, payload: { ...payload, delivery_id: 'not-a-uuid' } },
    { ...baseline, payload: { ...payload, automatic_trigger: false } },
    { ...baseline, payload: { ...payload, observation_provenance: 'real_sensor' } },
    { ...baseline, payload: { ...payload, source: { ...payload.source, cognitive_event_seq: 0 } } },
    {
      ...baseline,
      payload: {
        ...payload,
        source: { ...payload.source, cognitive_event_id: 'x'.repeat(4097) },
      },
    },
    {
      ...baseline,
      payload: {
        ...payload,
        source: { ...payload.source, decision_id: 'x'.repeat(4097) },
      },
    },
  ]) {
    assert.equal(initiative.trustedInitiativeMessageSource(event), null);
  }
});

test('ambiguous duplicate conversation events remove the source label', () => {
  const first = automaticEvent();
  const duplicate = automaticEvent({ id: '00000000-0000-4000-8000-000000000099' });
  assert.equal(
    initiative
      .indexTrustedInitiativeMessageSources([first, duplicate])
      .has('00000000-0000-4000-8000-000000000012'),
    false
  );
});
