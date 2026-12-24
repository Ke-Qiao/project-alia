const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const ts = require('typescript');

function loadModule(relativePath) {
  const filename = path.resolve(__dirname, relativePath);
  const source = fs.readFileSync(filename, 'utf8');
  const output = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
    fileName: filename,
    reportDiagnostics: true,
  });
  const errors = (output.diagnostics ?? []).filter(
    (diagnostic) => diagnostic.category === ts.DiagnosticCategory.Error
  );
  assert.deepEqual(errors, [], `${relativePath} should transpile without diagnostics`);
  const loaded = { exports: {} };
  new Function('module', 'exports', output.outputText)(loaded, loaded.exports);
  return loaded.exports;
}

const intents = loadModule('../lib/personality-lab/observation-intent.ts');
const GENERATION_ID = '00000000-0000-8000-8000-000000000006';

function storage() {
  const values = new Map();
  return {
    values,
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, value),
  };
}

function response(sequence = 3) {
  return {
    event_sequence: sequence,
    reused: false,
    observation_provenance: 'operator_simulation',
    delivery_trigger: 'affective_automatic',
    delivery_status: 'not_attempted',
    event: {
      sequence,
      processing_status: 'processed',
      semantic_inference: { claims: [] },
    },
    decision: {
      id: `decision:${sequence}`,
      action: 'remain_silent',
      outcome: 'silent',
      reason_code: 'no_affect_estimate',
      runtime_mode: 'active_observation_driven',
      delivery_attempted: false,
      delivery_status: 'not_attempted',
    },
    generation: null,
    delivery: null,
  };
}

function generation(sequence = 3, status = 'generated', overrides = {}) {
  return {
    id: GENERATION_ID,
    source_event_sequence: sequence,
    decision_id: `decision:${sequence}`,
    status,
    failure_code: status === 'invalid_output' ? 'legacy_unclassified' : null,
    utterance: status === 'generated' ? '我在。' : null,
    grounding_refs: status === 'generated' ? ['thought:1'] : [],
    ...overrides,
  };
}

function persistedResponse(sequence = 3) {
  return {
    ...response(sequence),
    delivery_status: 'web_chat_persisted',
    decision: {
      id: `decision:${sequence}`,
      action: 'comfort_statement',
      outcome: 'selected',
      reason_code: 'selected:comfort_statement',
      runtime_mode: 'active_observation_driven',
      delivery_attempted: true,
      delivery_status: 'web_chat_persisted',
    },
    generation: generation(sequence),
    delivery: {
      id: '00000000-0000-8000-8000-000000000001',
      source_event_sequence: sequence,
      generation_id: GENERATION_ID,
      decision_id: `decision:${sequence}`,
      episode_id: 'episode-1',
      action: 'comfort_statement',
      delivery_kind: 'affective_automatic',
      observation_provenance: 'operator_simulation',
      channel: 'web',
      status: 'completed',
      conversation_id: '00000000-0000-8000-8000-000000000002',
      message_id: '00000000-0000-8000-8000-000000000003',
      conversation_event_id: '00000000-0000-8000-8000-000000000004',
      turn_id: '00000000-0000-8000-8000-000000000005',
      accepted_at: '2026-07-28T09:00:00Z',
      completed_at: '2026-07-28T09:00:01Z',
    },
  };
}

function voiceDelivery(sequence = 3, status = 'completed', overrides = {}) {
  const terminal = status !== 'pending';
  const reason =
    status === 'skipped' ? 'no_embedded_channel' : status === 'failed' ? 'tts_failed' : null;
  return {
    id: '00000000-0000-8000-8000-000000000007',
    source_event_sequence: sequence,
    generation_id: GENERATION_ID,
    decision_id: `decision:${sequence}`,
    episode_id: 'episode-1',
    action: 'comfort_statement',
    delivery_kind: 'affective_automatic',
    observation_provenance: 'operator_simulation',
    channel: 'embedded',
    target_channel_id: status === 'completed' ? 'embedded-primary' : null,
    status,
    reason_code: reason,
    accepted_at: '2026-07-28T09:00:00Z',
    completed_at: terminal ? '2026-07-28T09:00:01Z' : null,
    ...overrides,
  };
}

function begin(store, scope, key, text, now = '2026-07-28T09:00:00Z') {
  return intents.beginObservationIntent({ idempotencyKey: key, now, scope, store, text });
}

test('intent scope binds authenticated user and effective server while text normalization is exact', () => {
  assert.equal(intents.createObservationIntentScope('user-1', ''), 'same-origin\u001fuser-1');
  assert.notEqual(
    intents.createObservationIntentScope('user-1', 'https://alia-a.example/'),
    intents.createObservationIntentScope('user-1', 'https://alia-b.example')
  );
  assert.notEqual(
    intents.createObservationIntentScope('user-1', 'https://alia.example'),
    intents.createObservationIntentScope('user-2', 'https://alia.example')
  );
  assert.equal(intents.normalizeObservationIntentText('  a\r\nb  '), 'a\nb');
  assert.equal(intents.shouldApplyObservationIntentSettlement('scope-a', 'scope-a'), true);
  assert.equal(intents.shouldApplyObservationIntentSettlement('scope-b', 'scope-a'), false);
});

test('current and previous terminal intents survive reload without creating a new key', () => {
  const scope = 'server\u001fuser';
  let store = begin(intents.EMPTY_OBSERVATION_INTENT_STORE, scope, 'key-first-12345678', ' first ');
  store = intents.updateObservationIntent(store, 'resolved', '2026-07-28T09:00:01Z', {
    response: response(1),
  });
  store = begin(store, scope, 'key-second-87654321', 'second', '2026-07-28T09:00:02Z');
  store = intents.updateObservationIntent(store, 'resolved', '2026-07-28T09:00:03Z', {
    response: response(2),
  });

  const session = storage();
  assert.equal(intents.saveObservationIntentStore(scope, store, session), true);
  const restored = intents.loadObservationIntentStore(scope, session);
  assert.equal(restored.current.status, 'recovered');
  assert.equal(restored.current.recoveredFrom, 'resolved');
  assert.equal(restored.current.idempotencyKey, 'key-second-87654321');
  assert.equal(restored.previousTerminal.idempotencyKey, 'key-first-12345678');
  assert.equal(restored.current.response.event_sequence, 2);
  assert.equal(intents.maskedObservationRequestReference(restored.current.idempotencyKey), 'obs-…87654321');
  assert.equal(
    intents.maskedObservationRequestReference(restored.current.idempotencyKey).includes(
      restored.current.idempotencyKey
    ),
    false
  );
});

test('recovered intent actions preserve the pre-reload contract', () => {
  const base = {
    version: 1,
    scope: 'scope',
    normalizedText: 'text',
    idempotencyKey: 'key',
    status: 'recovered',
    createdAt: '2026-07-28T09:00:00Z',
    updatedAt: '2026-07-28T09:00:01Z',
  };
  const actions = (recoveredFrom) =>
    intents.deriveObservationIntentActions({ ...base, recoveredFrom }, 'recovered');
  assert.deepEqual(actions('submitting'), {
    canContinue: true,
    canCreateNew: false,
    newAction: 'new',
  });
  assert.deepEqual(actions('processing'), {
    canContinue: true,
    canCreateNew: false,
    newAction: 'new',
  });
  assert.deepEqual(actions('retryable_error'), {
    canContinue: true,
    canCreateNew: false,
    newAction: 'new',
  });
  assert.deepEqual(actions('resolved'), {
    canContinue: true,
    canCreateNew: true,
    newAction: 'same_text_new',
  });
  assert.deepEqual(actions('conflict'), {
    canContinue: false,
    canCreateNew: true,
    newAction: 'abandon_conflict',
  });
});

test('400 text/key mismatch is terminal conflict while 409 processing preserves retry intent', () => {
  assert.equal(
    intents.classifyObservationIntentFailure({
      status: 400,
      message: 'idempotency_key was reused with different observation text',
    }),
    'conflict'
  );
  assert.equal(
    intents.classifyObservationIntentFailure({
      status: 409,
      message: 'observation is still processing; retry with the same idempotency_key',
    }),
    'processing'
  );
  assert.equal(
    intents.classifyObservationIntentFailure({ status: 500, message: 'provider unavailable' }),
    'retryable_error'
  );
});

test('storage failures and malformed nested receipts fail safely', () => {
  const scope = 'server\u001fuser';
  let store = begin(intents.EMPTY_OBSERVATION_INTENT_STORE, scope, 'key-12345678', 'text');
  store = intents.updateObservationIntent(store, 'resolved', '2026-07-28T09:00:01Z', {
    response: {
      ...response(),
      event: { sequence: 3, processing_status: 'processed', semantic_inference: { claims: {} } },
    },
  });
  const session = storage();
  assert.equal(intents.saveObservationIntentStore(scope, store, session), true);
  const restored = intents.loadObservationIntentStore(scope, session);
  assert.equal(restored.current.status, 'recovered');
  assert.equal(restored.current.response, null);

  const throwing = {
    getItem() {
      throw new Error('denied');
    },
    setItem() {
      throw new Error('quota');
    },
  };
  assert.equal(intents.saveObservationIntentStore(scope, store, throwing), false);
  assert.deepEqual(intents.loadObservationIntentStore(scope, throwing), intents.EMPTY_OBSERVATION_INTENT_STORE);
});

test('recovery accepts every generation terminal silence only with matching status and identity', () => {
  const statuses = [
    ['generation_abstained', 'abstained'],
    ['generation_timed_out', 'timed_out'],
    ['generation_unavailable', 'unavailable'],
    ['generation_invalid_output', 'invalid_output'],
    ['generation_interrupted', 'interrupted'],
    ['generation_integrity_failed', 'generated'],
  ];
  for (const [deliveryStatus, generationStatus] of statuses) {
    const receipt = {
      ...response(),
      delivery_status: deliveryStatus,
      decision: {
        id: 'decision:3',
        action: 'comfort_statement',
        outcome: 'selected',
        reason_code: 'selected:comfort_statement',
        runtime_mode: 'active_observation_driven',
        delivery_attempted: false,
        delivery_status: deliveryStatus,
      },
      generation: generation(3, generationStatus, {
        utterance: null,
        grounding_refs: [],
      }),
      delivery: null,
    };
    assert.equal(intents.observationIntentResponse(receipt), receipt);
    for (const malformed of [
      { ...receipt, delivery: persistedResponse().delivery },
      { ...receipt, decision: { ...receipt.decision, delivery_attempted: true } },
      {
        ...receipt,
        generation: { ...receipt.generation, decision_id: 'decision:other' },
      },
      {
        ...receipt,
        generation: { ...receipt.generation, source_event_sequence: 4 },
      },
      {
        ...receipt,
        generation: {
          ...receipt.generation,
          status: generationStatus === 'generated' ? 'abstained' : 'generated',
        },
      },
      {
        ...receipt,
        generation: {
          ...receipt.generation,
          failure_code: generationStatus === 'invalid_output' ? null : 'non_json',
        },
      },
    ]) {
      assert.equal(intents.observationIntentResponse(malformed), null);
    }
  }

  const invalidOutput = {
    ...response(),
    delivery_status: 'generation_invalid_output',
    decision: {
      id: 'decision:3',
      action: 'comfort_statement',
      outcome: 'selected',
      reason_code: 'selected:comfort_statement',
      runtime_mode: 'active_observation_driven',
      delivery_attempted: false,
      delivery_status: 'generation_invalid_output',
    },
    generation: generation(3, 'invalid_output', { failure_code: 'non_json' }),
    delivery: null,
  };
  assert.equal(intents.observationIntentResponse(invalidOutput), invalidOutput);
  const truncatedOutput = {
    ...invalidOutput,
    generation: { ...invalidOutput.generation, failure_code: 'output_truncated' },
  };
  assert.equal(intents.observationIntentResponse(truncatedOutput), truncatedOutput);
  assert.equal(
    intents.observationIntentResponse({
      ...invalidOutput,
      generation: { ...invalidOutput.generation, failure_code: 'unknown_code' },
    }),
    null
  );
});

test('recovery trusts persisted delivery only when decision, generation, and delivery IDs agree', () => {
  const receipt = persistedResponse();
  assert.equal(intents.observationIntentResponse(receipt), receipt);
  for (const malformed of [
    { ...receipt, generation: null },
    { ...receipt, generation: { ...receipt.generation, id: 'not-a-uuid' } },
    { ...receipt, generation: { ...receipt.generation, decision_id: 'decision:other' } },
    { ...receipt, generation: { ...receipt.generation, status: 'abstained' } },
    { ...receipt, delivery: { ...receipt.delivery, generation_id: null } },
    {
      ...receipt,
      delivery: {
        ...receipt.delivery,
        generation_id: '00000000-0000-8000-8000-000000000099',
      },
    },
    { ...receipt, delivery: { ...receipt.delivery, decision_id: 'decision:other' } },
    { ...receipt, delivery: { ...receipt.delivery, source_event_sequence: 4 } },
    { ...receipt, delivery: { ...receipt.delivery, status: 'failed' } },
    {
      ...receipt,
      delivery: {
        ...receipt.delivery,
        accepted_at: '2026-07-28T09:00:02Z',
        completed_at: '2026-07-28T09:00:01Z',
      },
    },
  ]) {
    assert.equal(intents.observationIntentResponse(malformed), null);
  }
});

test('recovery preserves independent voice receipt states without changing Web delivery trust', () => {
  const scope = 'server\u001fuser';

  for (const status of ['pending', 'completed', 'skipped', 'failed']) {
    const receipt = {
      ...persistedResponse(),
      voice_delivery: voiceDelivery(3, status),
    };
    assert.equal(intents.observationIntentResponse(receipt), receipt);

    let store = begin(
      intents.EMPTY_OBSERVATION_INTENT_STORE,
      scope,
      `voice-${status}-12345678`,
      `voice ${status}`
    );
    store = intents.updateObservationIntent(store, 'resolved', '2026-07-28T09:00:02Z', {
      response: receipt,
    });
    const session = storage();
    assert.equal(intents.saveObservationIntentStore(scope, store, session), true);
    const restored = intents.loadObservationIntentStore(scope, session);
    assert.equal(restored.current.response.delivery_status, 'web_chat_persisted');
    assert.equal(restored.current.response.voice_delivery.status, status);
  }

  const malformedVoice = {
    ...persistedResponse(),
    voice_delivery: voiceDelivery(3, 'failed', { channel: 'web' }),
  };
  assert.equal(
    intents.observationIntentResponse(malformedVoice),
    malformedVoice,
    'additive voice metadata must not invalidate the existing trusted Web receipt'
  );
});
