const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const ts = require('typescript');

function loadViewModel() {
  const filename = path.resolve(__dirname, '../lib/cognition-inspector/view-model.ts');
  const source = fs.readFileSync(filename, 'utf8');
  const output = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
    },
    fileName: filename,
    reportDiagnostics: true,
  });
  const errors = (output.diagnostics ?? []).filter(
    (diagnostic) => diagnostic.category === ts.DiagnosticCategory.Error
  );
  assert.deepEqual(errors, [], 'view-model.ts should transpile without diagnostics');
  const loaded = { exports: {} };
  new Function('module', 'exports', output.outputText)(loaded, loaded.exports);
  return loaded.exports;
}

const viewModel = loadViewModel();

const REALISTIC_DECISION_ID = `decision:${'d'.repeat(751 - 'decision:'.length)}`;
const GENERATION_ID = '00000000-0000-8000-8000-000000000006';
assert.equal(REALISTIC_DECISION_ID.length, 751);

function openingGeneration(status = 'generated', overrides = {}) {
  const generated = status === 'generated';
  return {
    id: GENERATION_ID,
    source_event_sequence: 42,
    decision_id: REALISTIC_DECISION_ID,
    status,
    failure_code: status === 'invalid_output' ? 'legacy_unclassified' : null,
    provider: 'replaceable-provider',
    model: 'model-v1',
    utterance: generated ? '我在。' : null,
    grounding_refs: generated ? ['thought:1'] : [],
    ...overrides,
  };
}

function completedDelivery(overrides = {}) {
  return {
    id: '00000000-0000-8000-8000-000000000001',
    source_event_sequence: 42,
    generation_id: GENERATION_ID,
    decision_id: REALISTIC_DECISION_ID,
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
    accepted_at: '2026-07-27T09:00:00Z',
    completed_at: '2026-07-27T09:00:01Z',
    ...overrides,
  };
}

function voiceDelivery(status = 'completed', overrides = {}) {
  const terminal = status !== 'pending';
  const reason =
    status === 'skipped' ? 'no_eligible_target' : status === 'failed' ? 'playback_failed' : null;
  return {
    id: '00000000-0000-8000-8000-000000000031',
    source_event_sequence: 42,
    generation_id: GENERATION_ID,
    decision_id: REALISTIC_DECISION_ID,
    episode_id: 'episode-1',
    action: 'comfort_statement',
    delivery_kind: 'affective_automatic',
    observation_provenance: 'operator_simulation',
    channel: 'embedded',
    target_channel_id: status === 'skipped' ? null : 'alia-embedded-living-room',
    status,
    reason_code: reason,
    accepted_at: '2026-07-27T09:00:01Z',
    completed_at: terminal ? '2026-07-27T09:00:02Z' : null,
    ...overrides,
  };
}

function voiceIdentity(overrides = {}) {
  return {
    sourceEventSequence: 42,
    generationId: GENERATION_ID,
    decisionId: REALISTIC_DECISION_ID,
    action: 'comfort_statement',
    ...overrides,
  };
}

function persistedDecision(overrides = {}) {
  return {
    source_event_sequence: 42,
    id: REALISTIC_DECISION_ID,
    action: 'comfort_statement',
    outcome: 'selected',
    runtime_mode: 'active_observation_driven',
    delivery_attempted: true,
    delivery_status: 'web_chat_persisted',
    generation: openingGeneration(),
    delivery: completedDelivery(),
    ...overrides,
  };
}

function observationEvent(overrides = {}) {
  return {
    sequence: 42,
    id: `web-affective-observation:${'a'.repeat(64)}`,
    kind: 'dialogue.user_text',
    actor: 'user',
    origin: 'user_input',
    channel_id: 'web',
    received_at: '2026-07-27T09:00:44Z',
    evidence_refs: ['provenance:operator_simulation', 'source:personality_lab_web'],
    processing_status: 'processed',
    ...overrides,
  };
}

function repetitionBasis(overrides = {}) {
  return {
    policy_version: 'recent-affective-care-v1',
    window_seconds: 7200,
    care_family: 'inferred_negative_affective_support',
    matched_delivery_id: '00000000-0000-8000-8000-000000000021',
    matched_source_event_seq: 41,
    matched_decision_id: REALISTIC_DECISION_ID,
    matched_thought_id: 'thought:prior:41',
    matched_message_id: '00000000-0000-8000-8000-000000000022',
    prior_completed_at: '2026-07-27T09:00:02Z',
    prior_source_event_received_at: '2026-07-27T09:00:00Z',
    current_event_received_at: '2026-07-27T09:00:44Z',
    age_seconds: 44,
    same_care_family: true,
    same_content: false,
    deferred_delivery: false,
    ...overrides,
  };
}

test('cursor pages preserve server order and de-duplicate boundary rows', () => {
  const rows = viewModel.flattenCursorPages([
    {
      items: [{ id: 'event-3' }, { id: 'event-2' }],
      next_cursor: 'opaque:/+= cursor',
      has_more: true,
    },
    {
      items: [{ id: 'event-2' }, { id: 'event-1' }],
      next_cursor: null,
      has_more: false,
    },
  ]);
  assert.deepEqual(
    rows.map((row) => row.id),
    ['event-3', 'event-2', 'event-1']
  );
  assert.equal(
    viewModel.cursorHasMore([{ items: [], next_cursor: 'opaque:/+= cursor', has_more: true }]),
    true
  );
  assert.equal(viewModel.cursorHasMore([{ items: [], next_cursor: null, has_more: true }]), false);
});

test('section states retain stale data while distinguishing loading, error, and empty', () => {
  assert.equal(
    viewModel.deriveInspectorSectionState({ loading: true, error: null, hasData: false }),
    'loading'
  );
  assert.equal(
    viewModel.deriveInspectorSectionState({
      loading: false,
      error: new Error('offline'),
      hasData: false,
    }),
    'error'
  );
  assert.equal(
    viewModel.deriveInspectorSectionState({ loading: false, error: null, hasData: false }),
    'empty'
  );
  assert.equal(
    viewModel.deriveInspectorSectionState({
      loading: false,
      error: new Error('stale'),
      hasData: true,
    }),
    'data'
  );
});

test('runtime boundaries recognize explicit shadow and active observation-driven contracts', () => {
  const state = {
    runtime_mode: 'shadow',
    automatic_delivery_enabled: false,
    delivery_status: 'shadow_not_delivered',
  };
  assert.equal(viewModel.isTrustedCognitionBoundary(state), true);
  assert.equal(
    viewModel.isTrustedCognitionBoundary({ ...state, delivery_status: undefined }),
    false
  );
  assert.equal(
    viewModel.isTrustedCognitionBoundary({ ...state, automatic_delivery_enabled: true }),
    false
  );

  const active = {
    runtime_mode: 'active_observation_driven',
    automatic_delivery_enabled: true,
    delivery_status: 'web_inbox_enabled',
  };
  assert.equal(viewModel.deriveCognitionBoundaryKind(active), 'active_observation_driven');
  assert.equal(viewModel.isTrustedCognitionBoundary(active), true);
  assert.equal(
    viewModel.isTrustedCognitionBoundary({ ...active, delivery_status: 'web_chat_persisted' }),
    false
  );

  const decision = {
    runtime_mode: 'shadow',
    delivery_attempted: false,
    delivery_status: 'shadow_not_delivered',
    delivery: null,
  };
  assert.equal(viewModel.isTrustedDecisionBoundary(decision), true);
  assert.equal(
    viewModel.isTrustedDecisionBoundary({ ...decision, delivery_attempted: undefined }),
    false
  );
  assert.equal(
    viewModel.isTrustedDecisionBoundary({ ...decision, delivery_attempted: true }),
    false
  );
  assert.deepEqual(
    viewModel.deriveDecisionDeliveryView({
      ...decision,
      runtime_mode: 'active_observation_driven',
    }),
    { kind: 'untrusted', trusted: false, conversationId: null }
  );
  assert.deepEqual(
    viewModel.deriveDecisionDeliveryView({
      ...decision,
      runtime_mode: 'active_observation_driven',
      delivery_status: 'not_attempted',
    }),
    { kind: 'not_attempted', trusted: true, conversationId: null }
  );
  assert.equal(
    viewModel.isTrustedDecisionBoundary({ ...decision, delivery: completedDelivery() }),
    false
  );
  assert.equal(
    viewModel.isTrustedDecisionBoundary({
      ...decision,
      runtime_mode: 'active_observation_driven',
      delivery_status: 'not_attempted',
      delivery: completedDelivery(),
    }),
    false
  );
  assert.deepEqual(
    viewModel.deriveDecisionDeliveryView({
      runtime_mode: 'active_observation_driven',
      delivery_attempted: true,
      delivery_status: 'failed',
      delivery: null,
    }),
    { kind: 'untrusted', trusted: false, conversationId: null }
  );

  const delivered = persistedDecision();
  assert.deepEqual(viewModel.deriveDecisionDeliveryView(delivered), {
    kind: 'web_chat_persisted',
    trusted: true,
    conversationId: '00000000-0000-8000-8000-000000000002',
  });
  assert.equal(
    viewModel.deriveDecisionSummaryBoundaryState(delivered, {
      detail: undefined,
      detailLoading: false,
      selectedId: null,
    }),
    'trusted'
  );
  assert.equal(
    viewModel.deriveDecisionSummaryBoundaryState(
      { ...delivered, delivery_attempted: false },
      { detail: undefined, detailLoading: false, selectedId: null }
    ),
    'untrusted'
  );
  assert.deepEqual(
    viewModel.deriveDecisionDeliveryView({
      ...delivered,
      context: { recent_affective_care: true, repetition: 1, repetition_basis: {} },
    }),
    { kind: 'untrusted', trusted: false, conversationId: null }
  );
  assert.deepEqual(
    viewModel.deriveDecisionDeliveryView({
      ...delivered,
      delivery: null,
      conversation_id: 'must-not-be-trusted-without-receipt',
    }),
    { kind: 'untrusted', trusted: false, conversationId: null }
  );
  for (const invalidDelivery of [
    { ...delivered.delivery, status: 'failed' },
    { ...delivered.delivery, delivery_kind: 'affective_lab_manual' },
    { ...delivered.delivery, observation_provenance: 'real_sensor' },
    { ...delivered.delivery, channel: 'embedded' },
    { ...delivered.delivery, generation_id: '00000000-0000-8000-8000-000000000099' },
    { ...delivered.delivery, decision_id: 'other-decision' },
    { ...delivered.delivery, source_event_sequence: 43 },
    { ...delivered.delivery, action: 'gentle_question' },
    { ...delivered.delivery, id: '' },
    { ...delivered.delivery, episode_id: '' },
    { ...delivered.delivery, episode_id: 'x'.repeat(4097) },
    { ...delivered.delivery, conversation_id: 'not-a-uuid' },
    { ...delivered.delivery, message_id: ' ' },
    { ...delivered.delivery, conversation_event_id: '' },
    { ...delivered.delivery, turn_id: '' },
    { ...delivered.delivery, accepted_at: 'not-an-instant' },
    { ...delivered.delivery, completed_at: '' },
    {
      ...delivered.delivery,
      accepted_at: '2026-07-27T09:00:02Z',
      completed_at: '2026-07-27T09:00:01Z',
    },
  ]) {
    assert.deepEqual(
      viewModel.deriveDecisionDeliveryView({ ...delivered, delivery: invalidDelivery }),
      { kind: 'untrusted', trusted: false, conversationId: null }
    );
  }
  const oversizedDecisionId = 'x'.repeat(4097);
  assert.deepEqual(
    viewModel.deriveDecisionDeliveryView({
      ...delivered,
      id: oversizedDecisionId,
      delivery: { ...delivered.delivery, decision_id: oversizedDecisionId },
    }),
    { kind: 'untrusted', trusted: false, conversationId: null }
  );
  for (const invalidDecision of [
    { ...delivered, source_event_sequence: 43 },
    { ...delivered, action: 'gentle_question' },
    { ...delivered, runtime_mode: 'shadow' },
    { ...delivered, delivery_attempted: false },
    { ...delivered, delivery_status: 'not_attempted' },
    { ...delivered, outcome: 'silent' },
  ]) {
    assert.deepEqual(viewModel.deriveDecisionDeliveryView(invalidDecision), {
      kind: 'untrusted',
      trusted: false,
      conversationId: null,
    });
  }
});

test('observation receipt links verify both ingress and durable delivery provenance', () => {
  const response = {
    event_sequence: 42,
    delivery_status: 'web_chat_persisted',
    observation_provenance: 'operator_simulation',
    delivery_trigger: 'affective_automatic',
    event: observationEvent(),
    decision: {
      id: REALISTIC_DECISION_ID,
      action: 'comfort_statement',
      outcome: 'selected',
      runtime_mode: 'active_observation_driven',
      delivery_attempted: true,
      delivery_status: 'web_chat_persisted',
    },
    generation: openingGeneration(),
    delivery: completedDelivery(),
  };
  assert.equal(
    viewModel.deliveredObservationConversationId(response),
    '00000000-0000-8000-8000-000000000002'
  );
  for (const invalidResponse of [
    { ...response, delivery: null },
    { ...response, generation: null },
    {
      ...response,
      generation: openingGeneration('generated', { decision_id: 'other-decision' }),
    },
    {
      ...response,
      generation: openingGeneration('generated', { source_event_sequence: 43 }),
    },
    { ...response, generation: openingGeneration('abstained') },
    { ...response, event_sequence: 43, event: { ...response.event, sequence: 43 } },
    { ...response, event: { ...response.event, sequence: 43 } },
    { ...response, event: { ...response.event, processing_status: 'pending' } },
    { ...response, event: { ...response.event, id: 'other-event' } },
    { ...response, event: { ...response.event, kind: 'sensor.visual' } },
    { ...response, event: { ...response.event, actor: 'assistant' } },
    { ...response, event: { ...response.event, origin: 'system' } },
    { ...response, event: { ...response.event, channel_id: 'embedded' } },
    { ...response, event: { ...response.event, received_at: 'invalid' } },
    { ...response, event: { ...response.event, evidence_refs: [] } },
    { ...response, observation_provenance: 'real_sensor' },
    { ...response, delivery_trigger: 'affective_lab_manual' },
    { ...response, decision: null },
    { ...response, decision: { id: 'other-decision' } },
    { ...response, decision: { ...response.decision, action: 'gentle_question' } },
    { ...response, decision: { ...response.decision, runtime_mode: 'shadow' } },
    { ...response, decision: { ...response.decision, delivery_attempted: false } },
    { ...response, decision: { ...response.decision, delivery_status: 'not_attempted' } },
    { ...response, decision: { ...response.decision, outcome: 'silent' } },
    { ...response, delivery: { ...response.delivery, delivery_kind: 'affective_lab_manual' } },
    { ...response, delivery: { ...response.delivery, observation_provenance: 'real_sensor' } },
    { ...response, delivery: { ...response.delivery, channel: 'embedded' } },
    {
      ...response,
      delivery: {
        ...response.delivery,
        generation_id: '00000000-0000-8000-8000-000000000099',
      },
    },
    { ...response, delivery: { ...response.delivery, source_event_sequence: 43 } },
    { ...response, delivery: { ...response.delivery, action: 'gentle_question' } },
    { ...response, delivery: { ...response.delivery, conversation_event_id: '' } },
    { ...response, decision: { ...response.decision, recent_affective_care: true } },
    { ...response, decision: { ...response.decision, repetition: 1 } },
    { ...response, decision: { ...response.decision, repetition_basis: repetitionBasis() } },
  ]) {
    assert.equal(viewModel.deliveredObservationConversationId(invalidResponse), null);
  }
});

test('voice receipts are independent from the trusted Web delivery result', () => {
  for (const status of ['completed', 'pending', 'skipped', 'failed']) {
    const decision = persistedDecision({ voice_delivery: voiceDelivery(status) });
    assert.deepEqual(viewModel.deriveDecisionDeliveryView(decision), {
      kind: 'web_chat_persisted',
      trusted: true,
      conversationId: '00000000-0000-8000-8000-000000000002',
    });
    const voice = viewModel.deriveVoiceDeliveryView(decision.voice_delivery, voiceIdentity());
    assert.equal(voice.kind, status);
    assert.equal(voice.trusted, true);
  }

  assert.deepEqual(viewModel.deriveVoiceDeliveryView(null, voiceIdentity()), {
    kind: 'unavailable',
    trusted: true,
    id: null,
    targetChannelId: null,
    reasonCode: null,
    acceptedAt: null,
    completedAt: null,
  });

  for (const receipt of [
    voiceDelivery('pending', { target_channel_id: null }),
    voiceDelivery('failed', { target_channel_id: null }),
  ]) {
    const voice = viewModel.deriveVoiceDeliveryView(receipt, voiceIdentity());
    assert.equal(voice.kind, receipt.status);
    assert.equal(voice.trusted, true);
    assert.equal(voice.targetChannelId, null);
  }

  for (const invalid of [
    voiceDelivery('completed', { channel: 'web' }),
    voiceDelivery('completed', { source_event_sequence: 43 }),
    voiceDelivery('completed', { generation_id: '00000000-0000-8000-8000-000000000099' }),
    voiceDelivery('completed', { decision_id: 'decision:other' }),
    voiceDelivery('completed', { action: 'gentle_question' }),
    voiceDelivery('completed', { target_channel_id: null }),
    voiceDelivery('completed', { reason_code: 'unexpected' }),
    voiceDelivery('pending', { completed_at: '2026-07-27T09:00:02Z' }),
    voiceDelivery('skipped', { reason_code: null }),
    voiceDelivery('failed', { completed_at: null }),
    voiceDelivery('failed', {
      accepted_at: '2026-07-27T09:00:03Z',
      completed_at: '2026-07-27T09:00:02Z',
    }),
  ]) {
    const voice = viewModel.deriveVoiceDeliveryView(invalid, voiceIdentity());
    assert.equal(voice.kind, 'untrusted');
    assert.equal(voice.trusted, false);
    assert.equal(viewModel.deriveDecisionDeliveryView(persistedDecision()).trusted, true);
  }
});

test('pending Voice completion time must be explicit null and malformed values do not affect Web success', () => {
  const missing = voiceDelivery('pending');
  delete missing.completed_at;
  const invalidReceipts = [
    missing,
    ...[undefined, '', 'bad-date', '2026-13-27T09:00:02Z', 0, false, {}, []].map((completed_at) =>
      voiceDelivery('pending', { completed_at })
    ),
  ];
  for (const receipt of invalidReceipts) {
    const decision = persistedDecision({ voice_delivery: receipt });
    assert.equal(viewModel.deriveVoiceDeliveryView(receipt, voiceIdentity()).kind, 'untrusted');
    assert.deepEqual(viewModel.deriveDecisionDeliveryView(decision), {
      kind: 'web_chat_persisted',
      trusted: true,
      conversationId: '00000000-0000-8000-8000-000000000002',
    });
  }
  const pending = viewModel.deriveVoiceDeliveryView(voiceDelivery('pending'), voiceIdentity());
  assert.equal(pending.kind, 'pending');
  assert.equal(pending.trusted, true);
  assert.equal(pending.completedAt, null);
});

test('Voice receipts reject non-instant and impossible calendar timestamps without changing Web success', () => {
  const invalidInstants = [
    '0',
    '1',
    'July 27, 2026 09:00:02 GMT',
    '2026-07-27',
    '2026-07-27T09:00:02',
    '2026-02-29T09:00:02Z',
    '2026-02-31T09:00:02Z',
    '2026-04-31T09:00:02Z',
    '2026-13-27T09:00:02Z',
    '2026-07-00T09:00:02Z',
    '2026-07-27T24:00:00Z',
    '2026-07-27T09:60:02Z',
    '2026-07-27T09:00:02+24:00',
    '2026-07-27T09:00:02+08:60',
    '2026-07-27T09:00:02+0800',
    ' 2026-07-27T09:00:02Z ',
    '1900-02-29T09:00:02Z',
  ];
  for (const timestamp of invalidInstants) {
    const receipts = [
      voiceDelivery('pending', { accepted_at: timestamp }),
      ...['completed', 'skipped', 'failed'].flatMap((status) => [
        voiceDelivery(status, { accepted_at: timestamp, completed_at: timestamp }),
        voiceDelivery(status, { accepted_at: '0001-01-01T00:00:00Z', completed_at: timestamp }),
      ]),
    ];
    for (const receipt of receipts) {
      const voice = viewModel.deriveVoiceDeliveryView(receipt, voiceIdentity());
      assert.equal(voice.kind, 'untrusted', `${receipt.status}: ${JSON.stringify(receipt)}`);
      assert.equal(voice.trusted, false);
      assert.deepEqual(
        viewModel.deriveDecisionDeliveryView(persistedDecision({ voice_delivery: receipt })),
        {
          kind: 'web_chat_persisted',
          trusted: true,
          conversationId: '00000000-0000-8000-8000-000000000002',
        }
      );
    }
  }
});

test('Voice receipts preserve valid leap dates, fractional seconds and explicit timezone offsets', () => {
  const instants = [
    '2026-07-27T09:00:02Z',
    '2024-02-29T09:00:02Z',
    '2000-02-29T09:00:02Z',
    '2026-07-27T09:00:02.123456789Z',
    '2026-07-27T17:00:02.123456+08:00',
    '2026-07-27T05:30:02.1-03:30',
    '2026-07-27t09:00:02z',
  ];
  for (const timestamp of instants) {
    for (const status of ['pending', 'completed', 'skipped', 'failed']) {
      const receipt = voiceDelivery(status, {
        accepted_at: timestamp,
        completed_at: status === 'pending' ? null : timestamp,
      });
      const voice = viewModel.deriveVoiceDeliveryView(receipt, voiceIdentity());
      assert.equal(voice.kind, status, timestamp);
      assert.equal(voice.trusted, true);
      assert.equal(voice.acceptedAt, timestamp);
      assert.equal(voice.completedAt, receipt.completed_at);
    }
  }
  const reversed = voiceDelivery('completed', {
    accepted_at: '2026-07-27T17:00:02+08:00',
    completed_at: '2026-07-27T09:00:01Z',
  });
  assert.equal(viewModel.deriveVoiceDeliveryView(reversed, voiceIdentity()).kind, 'untrusted');
});

test('generation terminal statuses are trusted silence only with matching frozen identity', () => {
  const statuses = [
    ['generation_abstained', 'abstained'],
    ['generation_timed_out', 'timed_out'],
    ['generation_unavailable', 'unavailable'],
    ['generation_invalid_output', 'invalid_output'],
    ['generation_interrupted', 'interrupted'],
    ['generation_integrity_failed', 'generated'],
  ];

  for (const [deliveryStatus, generationStatus] of statuses) {
    const generation = openingGeneration(generationStatus, {
      utterance: null,
      grounding_refs: [],
    });
    const decision = {
      id: REALISTIC_DECISION_ID,
      source_event_sequence: 42,
      action: 'comfort_statement',
      outcome: 'selected',
      runtime_mode: 'active_observation_driven',
      delivery_attempted: false,
      delivery_status: deliveryStatus,
      generation,
      delivery: null,
    };
    assert.deepEqual(viewModel.deriveDecisionDeliveryView(decision), {
      kind: 'generation_terminal_silent',
      trusted: true,
      conversationId: null,
    });

    const response = {
      event_sequence: 42,
      delivery_status: deliveryStatus,
      observation_provenance: 'operator_simulation',
      delivery_trigger: 'affective_automatic',
      event: observationEvent(),
      decision,
      generation,
      delivery: null,
    };
    const receipt = viewModel.deriveObservationReceiptView(response);
    assert.equal(receipt.kind, 'silent');
    assert.equal(receipt.trusted, true);

    for (const invalid of [
      { ...decision, delivery_attempted: true },
      { ...decision, delivery: completedDelivery() },
      {
        ...decision,
        generation: { ...generation, decision_id: 'other-decision' },
      },
      {
        ...decision,
        generation: { ...generation, source_event_sequence: 43 },
      },
      {
        ...decision,
        generation: {
          ...generation,
          status: generationStatus === 'generated' ? 'abstained' : 'generated',
        },
      },
    ]) {
      assert.equal(viewModel.deriveDecisionDeliveryView(invalid).trusted, false);
    }
  }

  assert.deepEqual(
    viewModel.deriveGenerationAuditView(openingGeneration(), 42, REALISTIC_DECISION_ID),
    {
      id: GENERATION_ID,
      status: 'generated',
      failureCode: null,
      provider: 'replaceable-provider',
      model: 'model-v1',
      utterance: '我在。',
      groundingRefs: ['thought:1'],
    }
  );

  const invalidOutput = openingGeneration('invalid_output');
  assert.equal(
    viewModel.deriveGenerationAuditView(
      { ...invalidOutput, failure_code: 'non_json' },
      42,
      REALISTIC_DECISION_ID
    ).failureCode,
    'non_json'
  );
  assert.equal(
    viewModel.deriveGenerationAuditView(
      { ...invalidOutput, failure_code: 'output_truncated' },
      42,
      REALISTIC_DECISION_ID
    ).failureCode,
    'output_truncated'
  );
  for (const failureCode of [null, undefined, 'unknown_code']) {
    assert.equal(
      viewModel.deriveGenerationAuditView(
        { ...invalidOutput, failure_code: failureCode },
        42,
        REALISTIC_DECISION_ID
      ),
      null
    );
  }
  assert.equal(
    viewModel.deriveGenerationAuditView(
      { ...openingGeneration('generated'), failure_code: 'non_json' },
      42,
      REALISTIC_DECISION_ID
    ),
    null
  );
});

test('recent-care suppression requires a complete internally consistent repetition basis', () => {
  const response = {
    event_sequence: 42,
    delivery_status: 'not_attempted',
    observation_provenance: 'operator_simulation',
    delivery_trigger: 'affective_automatic',
    event: observationEvent(),
    decision: {
      id: REALISTIC_DECISION_ID,
      action: 'remain_silent',
      outcome: 'blocked',
      reason_code: 'hard_stop:recent_affective_care',
      runtime_mode: 'active_observation_driven',
      delivery_attempted: false,
      delivery_status: 'not_attempted',
      recent_affective_care: true,
      repetition: 1,
      repetition_basis: repetitionBasis(),
    },
    delivery: null,
  };
  const view = viewModel.deriveObservationReceiptView(response);
  assert.equal(view.kind, 'suppressed');
  assert.equal(view.trusted, true);
  assert.equal(view.conversationId, null);
  assert.equal(view.repetition.matchedSourceEventSequence, 41);

  const detail = {
    ...response.decision,
    source_event_sequence: 42,
    context: {
      recent_affective_care: true,
      repetition: 1,
      repetition_basis: repetitionBasis(),
    },
    delivery: null,
  };
  const summary = {
    source_event_sequence: detail.source_event_sequence,
    id: detail.id,
    action: detail.action,
    outcome: detail.outcome,
    reason_code: detail.reason_code,
    runtime_mode: detail.runtime_mode,
    delivery_attempted: detail.delivery_attempted,
    delivery_status: detail.delivery_status,
    delivery: detail.delivery,
  };
  assert.equal(
    viewModel.deriveDecisionSummaryBoundaryState(summary, {
      detail: undefined,
      detailLoading: false,
      selectedId: null,
    }),
    'pending_detail'
  );
  assert.equal(
    viewModel.deriveDecisionSummaryBoundaryState(summary, {
      detail: undefined,
      detailLoading: true,
      selectedId: summary.id,
    }),
    'pending_detail'
  );
  assert.equal(
    viewModel.deriveDecisionSummaryBoundaryState(summary, {
      detail: { ...detail, id: 'another-decision' },
      detailLoading: false,
      selectedId: summary.id,
    }),
    'pending_detail'
  );
  assert.equal(
    viewModel.deriveDecisionSummaryBoundaryState(summary, {
      detail,
      detailLoading: false,
      selectedId: summary.id,
    }),
    'trusted'
  );
  assert.equal(
    viewModel.deriveDecisionSummaryBoundaryState(summary, {
      detail: { ...detail, source_event_sequence: 43 },
      detailLoading: false,
      selectedId: summary.id,
    }),
    'untrusted'
  );
  assert.equal(
    viewModel.deriveDecisionSummaryBoundaryState(summary, {
      detail: { ...detail, context: null },
      detailLoading: false,
      selectedId: summary.id,
    }),
    'untrusted'
  );
  assert.equal(
    viewModel.deriveDecisionSummaryBoundaryState(
      { ...summary, action: 'comfort_statement' },
      { detail, detailLoading: false, selectedId: summary.id }
    ),
    'untrusted'
  );
  assert.deepEqual(viewModel.deriveDecisionDeliveryView(detail), {
    kind: 'not_attempted',
    trusted: true,
    conversationId: null,
  });
  assert.deepEqual(viewModel.deriveDecisionDeliveryView({ ...detail, context: undefined }), {
    kind: 'untrusted',
    trusted: false,
    conversationId: null,
  });
  assert.deepEqual(
    viewModel.deriveDecisionDeliveryView({
      ...detail,
      context: { recent_affective_care: true, repetition: 1, repetition_basis: null },
    }),
    { kind: 'untrusted', trusted: false, conversationId: null }
  );

  const invalidBases = [
    repetitionBasis({ policy_version: 'other-policy' }),
    repetitionBasis({ window_seconds: 1 }),
    repetitionBasis({ care_family: 'negative' }),
    repetitionBasis({ matched_delivery_id: 'not-a-uuid' }),
    repetitionBasis({ matched_source_event_seq: 42 }),
    repetitionBasis({ matched_decision_id: '' }),
    repetitionBasis({ matched_decision_id: 'x'.repeat(4097) }),
    repetitionBasis({ matched_thought_id: '' }),
    repetitionBasis({ matched_message_id: 'not-a-uuid' }),
    repetitionBasis({ age_seconds: 45 }),
    repetitionBasis({ age_seconds: 7200 }),
    repetitionBasis({ same_care_family: false, same_content: false }),
    repetitionBasis({ deferred_delivery: true }),
    repetitionBasis({ current_event_received_at: '2026-07-27T09:00:45Z' }),
    repetitionBasis({ prior_source_event_received_at: 'invalid' }),
  ];
  for (const basis of invalidBases) {
    const invalid = {
      ...response,
      decision: { ...response.decision, repetition_basis: basis },
    };
    const invalidView = viewModel.deriveObservationReceiptView(invalid);
    assert.equal(invalidView.kind, 'untrusted');
    assert.equal(invalidView.trusted, false);
    assert.equal(invalidView.conversationId, null);
  }
  for (const invalidDecision of [
    { ...response.decision, id: 'x'.repeat(4097) },
    { ...response.decision, recent_affective_care: false },
    { ...response.decision, repetition: 0 },
    { ...response.decision, repetition_basis: null },
    { ...response.decision, action: 'observe_and_wait' },
    { ...response.decision, outcome: 'silent' },
    { ...response.decision, delivery_attempted: true },
  ]) {
    assert.equal(
      viewModel.deriveObservationReceiptView({ ...response, decision: invalidDecision }).trusted,
      false
    );
  }

  for (const invalidDecision of [
    { ...response.decision, recent_affective_care: true, repetition: 0 },
    { ...response.decision, recent_affective_care: false, repetition: 1 },
    {
      ...response.decision,
      recent_affective_care: false,
      repetition: 0,
      repetition_basis: repetitionBasis(),
    },
  ]) {
    assert.equal(
      viewModel.deriveObservationReceiptView({ ...response, decision: invalidDecision }).trusted,
      false
    );
  }
});

test('ordinary silence rejects contradictory recent-care metadata', () => {
  const response = {
    event_sequence: 42,
    delivery_status: 'not_attempted',
    observation_provenance: 'operator_simulation',
    delivery_trigger: 'affective_automatic',
    event: observationEvent(),
    decision: {
      id: 'decision:silent:42',
      action: 'remain_silent',
      outcome: 'silent',
      reason_code: 'no_affect_estimate',
      runtime_mode: 'active_observation_driven',
      delivery_attempted: false,
      delivery_status: 'not_attempted',
      recent_affective_care: false,
      repetition: 0,
      repetition_basis: null,
    },
    delivery: null,
  };
  assert.equal(viewModel.deriveObservationReceiptView(response).kind, 'silent');
  for (const decision of [
    { ...response.decision, recent_affective_care: true },
    { ...response.decision, repetition: 1 },
    { ...response.decision, repetition_basis: repetitionBasis() },
  ]) {
    assert.equal(viewModel.deriveObservationReceiptView({ ...response, decision }).trusted, false);
  }
});

test('event to decision index is exact and rejects ambiguous sequence links', () => {
  const first = { id: 'decision-1', source_event_sequence: 42 };
  const second = { id: 'decision-2', source_event_sequence: 43 };
  assert.equal(viewModel.buildEventDecisionIndex([first, second]).get(42), first);
  assert.equal(
    viewModel.buildEventDecisionIndex([first, { ...second, source_event_sequence: 42 }]).has(42),
    false
  );
});

test('decision selection keeps a valid detail and drops stale ids', () => {
  const items = [{ id: 'decision-2' }, { id: 'decision-1' }];
  assert.equal(viewModel.reconcileDecisionSelection('decision-1', items), 'decision-1');
  assert.equal(viewModel.reconcileDecisionSelection('removed', items), 'decision-2');
  assert.equal(viewModel.reconcileDecisionSelection('removed', []), null);
});

test('would-expression preview prefers speech, falls back to a cue, and preserves silence', () => {
  assert.deepEqual(
    viewModel.selectWouldExpressionPreview({
      utterance: '  我在。  ',
      nonverbal_cue: 'soften_expression',
    }),
    { kind: 'utterance', value: '我在。' }
  );
  assert.deepEqual(
    viewModel.selectWouldExpressionPreview({ utterance: null, nonverbal_cue: ' look_at ' }),
    { kind: 'nonverbal', value: 'look_at' }
  );
  assert.deepEqual(viewModel.selectWouldExpressionPreview(null), { kind: 'none' });
});

test('semantic inference audit preserves every server audit field and normalizes JSON collections', () => {
  const audit = viewModel.buildSemanticInferenceAudit({
    status: 'inferred',
    schema_version: 'text-affect-inference-v1',
    prompt_version: 'text-affect-inference-prompt-v2',
    profile_id: 'affect_inference',
    provider_id: 'local-provider',
    model_version: 'model-v2',
    evaluator_version: 'llm_text_affect_inference',
    latency_ms: 17,
    subject: 'current_user',
    speech_act: 'implicit_signal',
    uncertainty: 0.27,
    claims: [
      {
        subject: 'current_user',
        label: 'frustration',
        polarity: 'affirmed',
        authority: 'implicit_inference',
        raw_probability: 0.91,
        source_cap: 0.8,
        uncertainty_cap: 0.73,
        final_confidence: 0.73,
      },
      'invalid-claim',
    ],
    reason_codes: ['implicit_failure_or_helplessness', 42],
  });

  assert.deepEqual(audit, {
    status: 'inferred',
    schemaVersion: 'text-affect-inference-v1',
    promptVersion: 'text-affect-inference-prompt-v2',
    profileId: 'affect_inference',
    providerId: 'local-provider',
    modelVersion: 'model-v2',
    evaluatorVersion: 'llm_text_affect_inference',
    latencyMs: 17,
    subject: 'current_user',
    speechAct: 'implicit_signal',
    uncertainty: 0.27,
    claims: [
      {
        subject: 'current_user',
        label: 'frustration',
        polarity: 'affirmed',
        authority: 'implicit_inference',
        rawProbability: 0.91,
        sourceCap: 0.8,
        uncertaintyCap: 0.73,
        finalConfidence: 0.73,
      },
    ],
    reasonCodes: ['implicit_failure_or_helplessness'],
  });
  assert.equal(viewModel.buildSemanticInferenceAudit(null), null);
});

test('cognition event DTO mirrors every semantic inference audit field', () => {
  const filename = path.resolve(__dirname, '../lib/api/types.ts');
  const source = fs.readFileSync(filename, 'utf8');
  const start = source.indexOf('export type CognitionSemanticInference =');
  const end = source.indexOf('export type CognitionEvent =', start);
  assert.ok(start >= 0 && end > start, 'semantic inference DTO must exist');
  const block = source.slice(start, end);
  for (const field of [
    'status',
    'schema_version',
    'prompt_version',
    'profile_id',
    'provider_id',
    'model_version',
    'evaluator_version',
    'latency_ms',
    'subject',
    'speech_act',
    'uncertainty',
    'claims',
    'reason_codes',
  ]) {
    assert.match(block, new RegExp(`\\b${field}\\s*:`), `missing semantic field ${field}`);
  }
  const claimStart = source.indexOf('export type CognitionSemanticInferenceClaim =');
  assert.ok(claimStart >= 0 && claimStart < start, 'semantic claim DTO must exist');
  const claimBlock = source.slice(claimStart, start);
  for (const field of [
    'subject',
    'label',
    'polarity',
    'authority',
    'raw_probability',
    'source_cap',
    'uncertainty_cap',
    'final_confidence',
  ]) {
    assert.match(claimBlock, new RegExp(`\\b${field}\\s*:`), `missing claim field ${field}`);
  }
  const eventBlock = source.slice(end, source.indexOf('export type CognitionThought =', end));
  assert.match(eventBlock, /semantic_inference:\s*CognitionSemanticInference \| null/);
});

test('semantic event card renders every confidence input without FriendlyRecord truncation', () => {
  const filename = path.resolve(__dirname, '../app/(app)/cognition.tsx');
  const source = fs.readFileSync(filename, 'utf8');
  const start = source.indexOf('function SemanticInferenceAudit');
  const end = source.indexOf('function ThoughtsSection', start);
  assert.ok(start >= 0 && end > start, 'semantic inference card must exist');
  const block = source.slice(start, end);
  for (const field of [
    'audit.uncertainty',
    'claim.rawProbability',
    'claim.sourceCap',
    'claim.uncertaintyCap',
    'claim.finalConfidence',
  ]) {
    assert.ok(block.includes(field), `semantic card must render ${field}`);
  }
  assert.equal(
    block.includes('<FriendlyRecord'),
    false,
    'claim audit fields must not be truncated'
  );
});

test('Inspector renders first expression time and exact Event to Decision links', () => {
  const filename = path.resolve(__dirname, '../app/(app)/cognition.tsx');
  const source = fs.readFileSync(filename, 'utf8');
  assert.ok(source.includes('thought.expressed_at'));
  assert.ok(source.includes('buildEventDecisionIndex(decisionItems)'));
  assert.ok(source.includes('decisionsByEvent.get(event.sequence)'));
  assert.ok(source.includes('deriveRepetitionAudit(detail.context, detail.source_event_sequence)'));
  assert.ok(source.includes('deriveDecisionSummaryBoundaryState(decision'));
  assert.ok(source.includes("boundary === 'pending_detail'"));
  assert.ok(source.includes('maskedObservationRequestReference(event.idempotency_key)'));
  assert.equal(/value:\s*event\.idempotency_key\s*[,}]/.test(source), false);
});

test('Inspector renders verified generation audit fields without a provider brand constant', () => {
  const filename = path.resolve(__dirname, '../app/(app)/cognition.tsx');
  const source = fs.readFileSync(filename, 'utf8');
  const start = source.indexOf('function GenerationAudit');
  const end = source.indexOf('type CursorSectionProps', start);
  assert.ok(start >= 0 && end > start, 'generation audit card must exist');
  const block = source.slice(start, end);
  for (const field of [
    'generation.status',
    'generation.failureCode',
    'generation.provider',
    'generation.model',
    'generation.utterance',
    'generation.groundingRefs',
  ]) {
    assert.ok(block.includes(field), `generation audit must render ${field}`);
  }
  assert.ok(source.includes('deriveGenerationAuditView('));
  assert.equal(block.includes('replaceable-provider'), false);
});

test('generation DTOs expose frozen metadata on observations and initiative decisions', () => {
  const filename = path.resolve(__dirname, '../lib/api/types.ts');
  const source = fs.readFileSync(filename, 'utf8');
  const generationStart = source.indexOf('export type CognitionGenerationMetadata =');
  const generationEnd = source.indexOf('export type CognitionTimelineResponse', generationStart);
  const generationBlock = source.slice(generationStart, generationEnd);
  for (const field of [
    'id',
    'source_event_sequence',
    'decision_id',
    'status',
    'failure_code',
    'provider',
    'model',
    'utterance',
    'grounding_refs',
  ]) {
    assert.match(generationBlock, new RegExp(`\\b${field}\\s*:`), `missing generation field ${field}`);
  }
  const observationBlock = source.slice(
    source.indexOf('export type CognitionObservationResponse ='),
    generationStart
  );
  assert.match(observationBlock, /generation\?:\s*CognitionGenerationMetadata \| null/);
  const summaryBlock = source.slice(
    source.indexOf('export type InitiativeDecisionSummary ='),
    source.indexOf('export type AffectiveShadowDecision =')
  );
  assert.match(summaryBlock, /generation\?:\s*CognitionGenerationMetadata \| null/);
  const deliveryBlock = source.slice(
    source.indexOf('export type CognitionDeliveryReceipt ='),
    source.indexOf('export type CognitionRepetitionBasis =')
  );
  assert.match(deliveryBlock, /generation_id:\s*string \| null/);
});

test('cognition hooks use the frozen GET-only endpoints and pass cursor values through', () => {
  const filename = path.resolve(__dirname, '../lib/api/hooks.ts');
  const source = fs.readFileSync(filename, 'utf8');
  const start = source.indexOf('export function useCognitionState');
  const end = source.indexOf('export function useMemories', start);
  assert.ok(start >= 0 && end > start, 'cognition hook block must exist');
  const block = source.slice(start, end);
  for (const endpoint of [
    '/api/v1/cognition/state',
    '/api/v1/cognition/events',
    '/api/v1/cognition/thoughts',
    '/api/v1/initiative/decisions',
  ]) {
    assert.ok(block.includes(endpoint), `missing endpoint ${endpoint}`);
  }
  assert.ok(block.includes('cursor: previousPage?.next_cursor'));
  assert.ok(block.includes('authedFetcher'));
  assert.ok(source.includes('COGNITION_REFRESH_INTERVAL_MS = 5000'));
  assert.ok(block.includes('{ refreshInterval }'));
  assert.equal(/useApiMutation|authedRequest|method\s*:/.test(block), false);
});

test('Chat polls conversations and selected messages without selecting a new conversation', () => {
  const filename = path.resolve(__dirname, '../app/(app)/chat.tsx');
  const source = fs.readFileSync(filename, 'utf8');
  assert.match(source, /useConversations\(100, 5000\)/);
  assert.match(source, /useConversationMessages\(selectedId, 1000, pending \? 0 : 5000\)/);
  assert.match(source, /useConversationEvents\(selectedId, 500, undefined, 5000\)/);
  assert.ok(source.includes('indexTrustedInitiativeMessageSources'));
  assert.ok(source.includes('message.initiativeSource.eventSequence'));
  assert.equal(source.includes('router.push(`/chat?conversation='), false);
});

test('all Inspector labels exist in English, Chinese, and Japanese', () => {
  const filename = path.resolve(__dirname, '../lib/i18n/index.ts');
  const source = fs.readFileSync(filename, 'utf8');
  const sourceFile = ts.createSourceFile(filename, source, ts.ScriptTarget.Latest, true);
  const localeKeys = new Map();
  for (const statement of sourceFile.statements) {
    if (!ts.isVariableStatement(statement)) continue;
    for (const declaration of statement.declarationList.declarations) {
      if (
        !ts.isIdentifier(declaration.name) ||
        !['en', 'zh', 'ja'].includes(declaration.name.text) ||
        !declaration.initializer ||
        !ts.isObjectLiteralExpression(declaration.initializer)
      ) {
        continue;
      }
      localeKeys.set(
        declaration.name.text,
        new Set(
          declaration.initializer.properties
            .filter(ts.isPropertyAssignment)
            .map((property) => property.name)
            .filter((name) => ts.isStringLiteral(name))
            .map((name) => name.text)
        )
      );
    }
  }
  const required = [
    'nav.cognitionInspector',
    'runtime.cognitionInspector',
    'cognitionInspector.title',
    'cognitionInspector.boundary.untrustedDescription',
    'cognitionInspector.boundary.activeDescription',
    'cognitionInspector.status.observationDriven',
    'cognitionInspector.status.webInbox',
    'cognitionInspector.tab.events',
    'cognitionInspector.tab.thoughts',
    'cognitionInspector.tab.decisions',
    'cognitionInspector.state.currentHypothesis',
    'cognitionInspector.events.empty.title',
    'cognitionInspector.events.linkedDecision',
    'cognitionInspector.events.openDecision',
    'cognitionInspector.events.semantic.title',
    'cognitionInspector.events.semantic.description',
    'cognitionInspector.events.semantic.status',
    'cognitionInspector.events.semantic.provider',
    'cognitionInspector.events.semantic.model',
    'cognitionInspector.events.semantic.profile',
    'cognitionInspector.events.semantic.schemaVersion',
    'cognitionInspector.events.semantic.promptVersion',
    'cognitionInspector.events.semantic.evaluatorVersion',
    'cognitionInspector.events.semantic.latency',
    'cognitionInspector.events.semantic.subject',
    'cognitionInspector.events.semantic.speechAct',
    'cognitionInspector.events.semantic.uncertainty',
    'cognitionInspector.events.semantic.claims',
    'cognitionInspector.events.semantic.claimSubject',
    'cognitionInspector.events.semantic.claimLabel',
    'cognitionInspector.events.semantic.claimPolarity',
    'cognitionInspector.events.semantic.claimAuthority',
    'cognitionInspector.events.semantic.rawProbability',
    'cognitionInspector.events.semantic.sourceCap',
    'cognitionInspector.events.semantic.uncertaintyCap',
    'cognitionInspector.events.semantic.finalConfidence',
    'cognitionInspector.events.semantic.reasons',
    'cognitionInspector.thoughts.empty.title',
    'cognitionInspector.thoughts.sourceEventSeq',
    'cognitionInspector.thoughts.expressedAt',
    'cognitionInspector.thoughts.notExpressed',
    'cognitionInspector.decisions.detail.empty',
    'cognitionInspector.decisions.expression.title',
    'cognitionInspector.decisions.expression.previewBoundary',
    'cognitionInspector.decisions.expression.none',
    'cognitionInspector.decisions.expression.nonverbal',
    'cognitionInspector.decisions.delivery.web_chat_persisted',
    'cognitionInspector.decisions.delivery.generation_terminal_silent',
    'cognitionInspector.decisions.delivery.failed',
    'deliveryReceipt.title',
    'deliveryReceipt.webChat',
    'deliveryReceipt.embeddedVoice',
    'deliveryReceipt.status.completed',
    'deliveryReceipt.status.pending',
    'deliveryReceipt.status.skipped',
    'deliveryReceipt.status.failed',
    'deliveryReceipt.status.unavailable',
    'deliveryReceipt.status.untrusted',
    'deliveryReceipt.status.not_delivered',
    'deliveryReceipt.targetChannel',
    'deliveryReceipt.reason',
    'cognitionInspector.decisions.generation.title',
    'cognitionInspector.decisions.generation.verified',
    'cognitionInspector.decisions.generation.untrusted',
    'cognitionInspector.decisions.generation.untrustedDescription',
    'cognitionInspector.decisions.generation.status',
    'cognitionInspector.decisions.generation.failure',
    'cognitionInspector.decisions.generation.provider',
    'cognitionInspector.decisions.generation.model',
    'cognitionInspector.decisions.generation.utterance',
    'cognitionInspector.decisions.generation.groundingRefs',
    'cognitionInspector.decisions.generation.none',
    'cognitionInspector.decisions.openConversation',
    'cognitionInspector.decisions.repetition.title',
    'cognitionInspector.decisions.repetition.verifyDetail',
    'cognitionInspector.decisions.repetition.terminal',
    'cognitionInspector.decisions.repetition.currentAffect',
    'cognitionInspector.decisions.repetition.careFamily',
  ];
  for (const locale of ['en', 'zh', 'ja']) {
    for (const key of required) {
      assert.ok(localeKeys.get(locale)?.has(key), `${locale} must define ${key}`);
    }
  }
});
