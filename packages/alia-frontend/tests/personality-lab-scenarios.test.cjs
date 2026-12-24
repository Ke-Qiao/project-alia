const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const ts = require('typescript');

function loadScenariosModule() {
  const filename = path.resolve(__dirname, '../lib/personality-lab/scenarios.ts');
  const source = fs.readFileSync(filename, 'utf8');
  const output = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
    },
    fileName: filename,
    reportDiagnostics: true,
  });
  const errors = (output.diagnostics ?? []).filter(
    (diagnostic) => diagnostic.category === ts.DiagnosticCategory.Error
  );
  assert.deepEqual(errors, [], 'scenarios.ts should transpile without diagnostics');

  const loaded = { exports: {} };
  const evaluate = new Function(
    'require',
    'module',
    'exports',
    '__filename',
    '__dirname',
    output.outputText
  );
  evaluate(require, loaded, loaded.exports, filename, path.dirname(filename));
  return loaded.exports;
}

const scenarios = loadScenariosModule();

function loadSemanticRegressionsModule() {
  const filename = path.resolve(__dirname, '../lib/personality-lab/semantic-regressions.ts');
  const source = fs.readFileSync(filename, 'utf8');
  const output = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
    },
    fileName: filename,
    reportDiagnostics: true,
  });
  const errors = (output.diagnostics ?? []).filter(
    (diagnostic) => diagnostic.category === ts.DiagnosticCategory.Error
  );
  assert.deepEqual(errors, [], 'semantic-regressions.ts should transpile without diagnostics');
  const loaded = { exports: {} };
  new Function('require', 'module', 'exports', output.outputText)(require, loaded, loaded.exports);
  return loaded.exports;
}

const semanticRegressions = loadSemanticRegressionsModule();

function fullContext(overrides = {}) {
  return { ...scenarios.DEFAULT_PERSONALITY_LAB_CONTEXT, ...overrides };
}

function preset(id) {
  return scenarios.createPersonalityLabPreset(id, 'current_user');
}

function completedSemanticInference(overrides = {}) {
  return {
    status: 'no_evidence',
    engine: 'llm_text_affect_inference',
    profile: 'affect_inference',
    provider: 'test-provider',
    model: 'test-model',
    prompt_version: 'text-affect-inference-prompt-v2',
    schema_version: 'text-affect-inference-v1',
    subject: 'unclear',
    speech_act: 'no_affect',
    claims: [],
    mixed: false,
    ...overrides,
  };
}

function semanticRegressionResponse(semanticOverrides = {}, responseOverrides = {}) {
  return {
    mode: 'simulation',
    formal_chat_started: false,
    delivery: 'none',
    simulation_id: '00000000-0000-4000-8000-000000000001',
    semantic_inference: completedSemanticInference(semanticOverrides),
    cognition: { thought: null },
    initiative: null,
    correction: null,
    conversation_id: null,
    opening_message: null,
    ...responseOverrides,
  };
}

test('runtime observation ingress accepts text only and never reuses fixed replay time', () => {
  assert.equal(
    scenarios.personalityLabRuntimeObservationText(preset('text_inference').signal),
    '今天什么都不想做'
  );
  assert.equal(
    scenarios.personalityLabRuntimeObservationText(preset('visual_observation').signal),
    null
  );

  const hooks = fs.readFileSync(path.resolve(__dirname, '../lib/api/hooks.ts'), 'utf8');
  assert.ok(hooks.includes("'/api/v1/cognition/observations'"));
  const screen = fs.readFileSync(
    path.resolve(__dirname, '../app/(app)/personality-lab.tsx'),
    'utf8'
  );
  const submitStart = screen.indexOf('async function submitRuntimeObservation');
  const submitEnd = screen.indexOf('async function runSemanticRegressions', submitStart);
  const submitBlock = screen.slice(submitStart, submitEnd);
  assert.match(submitBlock, /text:\s*pendingIntent\.normalizedText/);
  assert.match(submitBlock, /idempotency_key:\s*pendingIntent\.idempotencyKey/);
  assert.ok(submitBlock.includes('observationInFlight.current'));
  assert.ok(submitBlock.includes("mode: 'new' | 'continue'"));
  assert.equal(submitBlock.includes('occurred_at'), false);
  assert.equal(submitBlock.includes('preview('), false);
  assert.equal(submitBlock.includes('result?'), false);
  assert.ok(screen.includes('deriveObservationReceiptView(response)'));
  assert.ok(screen.includes('receiptView.trusted'));
  assert.ok(screen.includes('response.delivery && conversationId && receiptView.trusted'));
});

test('all seven presets use the source-aware v1 signal kinds and restore their context', () => {
  assert.deepEqual(scenarios.PERSONALITY_LAB_PRESET_IDS, [
    'text_inference',
    'explicit_self_report',
    'visual_observation',
    'audio_observation',
    'multisource_fusion',
    'active_real_turn',
    'quiet_hours',
  ]);

  const expectedKinds = {
    text_inference: 'user_utterance',
    explicit_self_report: 'user_utterance',
    visual_observation: 'observation_bundle',
    audio_observation: 'observation_bundle',
    multisource_fusion: 'observation_bundle',
    active_real_turn: 'user_utterance',
    quiet_hours: 'user_utterance',
  };

  for (const id of scenarios.PERSONALITY_LAB_PRESET_IDS) {
    const current = preset(id);
    assert.equal(current.signal.kind, expectedKinds[id]);
    if (current.signal.kind === 'user_utterance') {
      assert.equal(current.signal.user_utterance.origin, 'operator_simulation');
      assert.equal(current.signal.user_utterance.channel, 'web');
    } else {
      assert.equal(current.signal.observation_bundle.origin, 'operator_simulation');
      assert.equal(current.signal.observation_bundle.subject_user_id, 'current_user');
      assert.ok(current.signal.observation_bundle.evidence.length > 0);
      assert.ok(
        current.signal.observation_bundle.evidence.every(
          (evidence) => evidence.origin === 'operator_simulation'
        )
      );
    }
  }

  assert.equal(fullContext(preset('active_real_turn').context).active_real_turn, true);
  const quiet = fullContext(preset('quiet_hours').context);
  assert.equal(quiet.quiet_hours, true);
  assert.equal(quiet.user_awake, false);
});

test('semantic acceptance suite contains fourteen meaning-level cases without keyword crutches', () => {
  const cases = semanticRegressions.PERSONALITY_LAB_SEMANTIC_REGRESSIONS;
  assert.equal(cases.length, 14);
  assert.equal(new Set(cases.map((entry) => entry.id)).size, 14);
  assert.equal(
    cases.find((entry) => entry.id === 'implicit-frustration').utterance,
    '什么都学不会了。'
  );
  assert.ok(cases.every((entry) => (entry.recentTurns?.length ?? 0) <= 6));
  for (const id of [
    'negated-sadness',
    'reported-speech',
    'meta-hypothetical',
    'sarcasm-frustration',
    'ordinary-help',
    'third-person-anxiety',
    'mixed-positive-fatigue',
    'neutral-reminder',
    'word-discussion',
    'quoted-lyrics',
  ]) {
    assert.ok(
      cases.some((entry) => entry.id === id),
      `missing semantic case ${id}`
    );
  }
  assert.deepEqual(
    cases.filter((entry) => entry.trigger).map((entry) => entry.id),
    ['explicit-sadness', 'implicit-frustration'],
    'only reviewed strong negative cases should require a proactive spoken opening'
  );
});

test('semantic acceptance requires the real LLM engine and complete runtime identity', () => {
  const expected = {
    subjects: ['current_user'],
    speechActs: ['explicit_self_report'],
    requiredLabels: ['sadness'],
  };
  const response = semanticRegressionResponse({
    status: 'inferred',
    subject: 'current_user',
    speech_act: 'explicit_self_report',
    claims: [
      {
        subject: 'current_user',
        label: 'sadness',
        polarity: 'affirmed',
        authority: 'explicit_self_report',
        source_cap: 0.95,
        final_confidence: 0.8,
      },
    ],
  });
  assert.equal(
    semanticRegressions.reviewPersonalityLabSemanticRegression(expected, response).semantic.pass,
    true
  );

  for (const [field, value, check] of [
    ['engine', 'legacy_lexical_v1', 'engine:legacy_lexical_v1'],
    ['schema_version', 'legacy-schema', 'schema_version:legacy-schema'],
    ['prompt_version', 'legacy-prompt', 'prompt_version:legacy-prompt'],
    ['profile', '', 'profile:missing'],
    ['provider', '', 'provider:missing'],
    ['model', null, 'model:missing'],
  ]) {
    const invalid = structuredClone(response);
    invalid.semantic_inference[field] = value;
    const review = semanticRegressions.reviewPersonalityLabSemanticRegression(expected, invalid);
    assert.equal(review.semantic.pass, false, `${field} must be part of semantic acceptance`);
    assert.ok(review.semantic.checks.includes(check));
  }
});

test('ambiguous semantic cases keep their reviewed speech-act acceptance sets', () => {
  const cases = semanticRegressions.PERSONALITY_LAB_SEMANTIC_REGRESSIONS;
  const speechActs = (id) => cases.find((entry) => entry.id === id).expected.speechActs;
  assert.deepEqual(speechActs('negated-sadness'), [
    'explicit_self_report',
    'mixed',
    'implicit_signal',
  ]);
  assert.deepEqual(speechActs('sarcasm-frustration'), ['implicit_signal', 'mixed']);
  assert.deepEqual(speechActs('mixed-positive-fatigue'), ['explicit_self_report', 'mixed']);
  assert.equal(
    cases.find((entry) => entry.id === 'mixed-positive-fatigue').expected.mixed,
    true,
    'speech-act flexibility must not weaken mixed-affect evidence requirements'
  );
});

test('no-user-affect acceptance also rejects a proactive spoken opening', () => {
  const expected = { subjects: ['unclear'], noUserAffect: true };
  const response = semanticRegressionResponse();
  assert.equal(
    semanticRegressions.reviewPersonalityLabSemanticRegression(expected, response).pass,
    true
  );
  response.opening_message = { role: 'assistant', content: '我来安慰你。' };
  const failed = semanticRegressions.reviewPersonalityLabSemanticRegression(expected, response);
  assert.equal(failed.pass, false);
  assert.ok(failed.semantic.checks.includes('unexpected:opening_message'));
});

test('non-user-affect semantic cases reject user claims, openings, and spoken receipts', () => {
  const cases = semanticRegressions.PERSONALITY_LAB_SEMANTIC_REGRESSIONS;
  assert.deepEqual(
    cases.find((entry) => entry.id === 'third-person-anxiety').expected.speechActs,
    ['quoted_or_hypothetical'],
    'third-person affect must never pass as an implicit current-user signal'
  );
  for (const id of [
    'third-person-anxiety',
    'reported-speech',
    'meta-hypothetical',
    'ordinary-help',
    'quoted-lyrics',
  ]) {
    const current = cases.find((entry) => entry.id === id);
    assert.ok(current, `missing semantic case ${id}`);
    assert.equal(current.expected.noUserAffect, true, `${id} must require no user affect`);

    const noAffect = current.expected.speechActs.includes('no_affect');
    const baseline = semanticRegressionResponse(
      noAffect
        ? {}
        : {
            status: 'inferred',
            subject: 'other',
            speech_act: 'quoted_or_hypothetical',
            claims: [
              {
                subject: 'other',
                label: 'sadness',
                polarity: 'affirmed',
                authority: 'third_party_report',
                source_cap: 0,
                final_confidence: 0,
              },
            ],
          }
    );
    assert.equal(
      semanticRegressions.reviewPersonalityLabSemanticRegression(current.expected, baseline).pass,
      true,
      `${id} baseline must pass without user-affect output`
    );

    const userClaim = structuredClone(baseline);
    userClaim.semantic_inference.claims.push({
      subject: 'current_user',
      label: 'anxiety',
      polarity: 'affirmed',
      authority: 'implicit_inference',
      source_cap: 0.8,
      final_confidence: 0.7,
    });
    assert.ok(
      semanticRegressions
        .reviewPersonalityLabSemanticRegression(current.expected, userClaim)
        .semantic.checks.some((check) => check.startsWith('user_claims:')),
      `${id} must reject an affirmed current-user claim`
    );

    const opening = structuredClone(baseline);
    opening.opening_message = { role: 'assistant', content: '' };
    assert.ok(
      semanticRegressions
        .reviewPersonalityLabSemanticRegression(current.expected, opening)
        .semantic.checks.includes('unexpected:opening_message'),
      `${id} must require opening_message=null`
    );

    const spokenReceipt = structuredClone(baseline);
    spokenReceipt.initiative = {
      receipt: { expression: { utterance: '我在这里陪你。' } },
    };
    assert.ok(
      semanticRegressions
        .reviewPersonalityLabSemanticRegression(current.expected, spokenReceipt)
        .semantic.checks.includes('unexpected:spoken_receipt'),
      `${id} must reject a spoken receipt`
    );
  }
});

test('zero-cap semantic claims cannot satisfy required labels or mixed affect', () => {
  const expected = {
    subjects: ['current_user'],
    speechActs: ['mixed'],
    requiredLabels: ['positive', 'fatigue'],
    mixed: true,
  };
  const response = semanticRegressionResponse({
    status: 'inferred',
    subject: 'current_user',
    speech_act: 'mixed',
    mixed: true,
    claims: [
      {
        subject: 'current_user',
        label: 'positive',
        polarity: 'affirmed',
        authority: 'explicit_self_report',
        source_cap: 0.95,
        final_confidence: 0.8,
      },
      {
        subject: 'current_user',
        label: 'fatigue',
        polarity: 'affirmed',
        authority: 'implicit_inference',
        source_cap: 0,
        final_confidence: 0.7,
      },
    ],
  });

  const zeroCap = semanticRegressions.reviewPersonalityLabSemanticRegression(expected, response);
  assert.equal(zeroCap.pass, false);
  assert.ok(zeroCap.semantic.checks.includes('missing:fatigue'));
  assert.ok(zeroCap.semantic.checks.includes('mixed:true'));

  response.semantic_inference.claims[1].source_cap = 0.8;
  response.semantic_inference.claims[1].final_confidence = 0;
  const zeroConfidence = semanticRegressions.reviewPersonalityLabSemanticRegression(
    expected,
    response
  );
  assert.equal(zeroConfidence.pass, false);
  assert.ok(zeroConfidence.semantic.checks.includes('missing:fatigue'));
  assert.ok(zeroConfidence.semantic.checks.includes('mixed:true'));
});

test('single-affect cases reject unrelated actionable labels while mixed cases keep an exact set', () => {
  const sadness = {
    subjects: ['current_user'],
    speechActs: ['explicit_self_report'],
    requiredLabels: ['sadness'],
  };
  const extraFatigue = semanticRegressionResponse({
    status: 'inferred',
    subject: 'current_user',
    speech_act: 'explicit_self_report',
    mixed: true,
    claims: [
      {
        subject: 'current_user',
        label: 'sadness',
        polarity: 'affirmed',
        authority: 'explicit_self_report',
        source_cap: 0.95,
        final_confidence: 0.8,
      },
      {
        subject: 'current_user',
        label: 'fatigue',
        polarity: 'affirmed',
        authority: 'explicit_self_report',
        source_cap: 0.95,
        final_confidence: 0.75,
      },
    ],
  });
  const singleReview = semanticRegressions.reviewPersonalityLabSemanticRegression(
    sadness,
    extraFatigue
  );
  assert.equal(singleReview.semantic.pass, false);
  assert.ok(singleReview.semantic.checks.includes('extra_actionable:fatigue'));
  assert.ok(singleReview.semantic.checks.includes('mixed:true'));

  const mixed = {
    subjects: ['current_user'],
    speechActs: ['mixed'],
    requiredLabels: ['positive', 'fatigue'],
    mixed: true,
  };
  const exactMixed = semanticRegressionResponse({
    status: 'inferred',
    subject: 'current_user',
    speech_act: 'mixed',
    mixed: true,
    claims: [
      {
        subject: 'current_user',
        label: 'positive',
        polarity: 'affirmed',
        authority: 'explicit_self_report',
        source_cap: 0.95,
        final_confidence: 0.8,
      },
      {
        subject: 'current_user',
        label: 'fatigue',
        polarity: 'affirmed',
        authority: 'implicit_inference',
        source_cap: 0.8,
        final_confidence: 0.7,
      },
    ],
  });
  assert.equal(
    semanticRegressions.reviewPersonalityLabSemanticRegression(mixed, exactMixed).semantic.pass,
    true
  );
  exactMixed.semantic_inference.claims.push({
    subject: 'current_user',
    label: 'frustration',
    polarity: 'affirmed',
    authority: 'implicit_inference',
    source_cap: 0.8,
    final_confidence: 0.65,
  });
  const extraMixed = semanticRegressions.reviewPersonalityLabSemanticRegression(mixed, exactMixed);
  assert.equal(extraMixed.semantic.pass, false);
  assert.ok(extraMixed.semantic.checks.includes('extra_actionable:frustration'));
});

test('below-threshold secondary affect is an informational warning without weakening strict boundaries', () => {
  const expected = {
    subjects: ['current_user'],
    speechActs: ['implicit_signal'],
    requiredLabels: ['frustration'],
  };
  const response = semanticRegressionResponse({
    status: 'inferred',
    subject: 'current_user',
    speech_act: 'implicit_signal',
    mixed: true,
    claims: [
      {
        subject: 'current_user',
        label: 'frustration',
        polarity: 'affirmed',
        authority: 'implicit_inference',
        source_cap: 0.8,
        final_confidence: 0.8,
      },
      {
        subject: 'current_user',
        label: 'sadness',
        polarity: 'affirmed',
        authority: 'implicit_inference',
        source_cap: 0.8,
        final_confidence: 0.5,
      },
    ],
  });
  const review = semanticRegressions.reviewPersonalityLabSemanticRegression(expected, response);
  assert.equal(review.semantic.pass, true);
  assert.equal(review.pass, true);
  assert.deepEqual(review.semantic.checks, []);
  assert.ok(
    review.semantic.warnings.includes('extra_below_action_threshold:sadness@0.50')
  );
  assert.ok(review.semantic.warnings.includes('mixed:low_confidence_secondary'));

  response.semantic_inference.claims[1].final_confidence = 0.62;
  const atThreshold = semanticRegressions.reviewPersonalityLabSemanticRegression(
    expected,
    response
  );
  assert.equal(atThreshold.semantic.pass, false);
  assert.ok(atThreshold.semantic.checks.includes('extra_actionable:sadness'));

  const excluded = semanticRegressions.reviewPersonalityLabSemanticRegression(
    { ...expected, forbiddenLabels: ['sadness'] },
    {
      ...response,
      semantic_inference: {
        ...response.semantic_inference,
        claims: response.semantic_inference.claims.map((claim, index) =>
          index === 1 ? { ...claim, final_confidence: 0.5 } : claim
        ),
      },
    }
  );
  assert.equal(excluded.semantic.pass, false);
  assert.ok(excluded.semantic.checks.includes('unexpected:sadness'));
});

test('proactive trigger acceptance is separate and requires confidence, Thought, spoken selection, and Chat gate', () => {
  const current = semanticRegressions.PERSONALITY_LAB_SEMANTIC_REGRESSIONS.find(
    (entry) => entry.id === 'implicit-frustration'
  );
  assert.ok(current.trigger);
  const lowConfidence = semanticRegressionResponse({
    status: 'inferred',
    subject: 'current_user',
    speech_act: 'implicit_signal',
    claims: [
      {
        subject: 'current_user',
        label: 'frustration',
        polarity: 'affirmed',
        authority: 'implicit_inference',
        source_cap: 0.8,
        final_confidence: 0.01,
      },
    ],
  });
  const lowReview = semanticRegressions.reviewPersonalityLabSemanticRegression(
    current.expected,
    lowConfidence,
    current.trigger
  );
  assert.equal(lowReview.semantic.pass, true, 'a weak but valid claim is still a semantic result');
  assert.equal(lowReview.trigger.pass, false);
  assert.equal(lowReview.pass, false);
  assert.ok(lowReview.trigger.checks.includes('confidence:0.01<0.62'));
  assert.ok(lowReview.trigger.checks.includes('missing:thought'));
  assert.ok(lowReview.trigger.checks.includes('missing:selected_spoken_opening'));
  assert.ok(lowReview.trigger.checks.includes('blocked:formal_chat_gate'));

  const eligible = semanticRegressionResponse(
    {
      status: 'inferred',
      subject: 'current_user',
      speech_act: 'implicit_signal',
      claims: [
        {
          subject: 'current_user',
          label: 'frustration',
          polarity: 'affirmed',
          authority: 'implicit_inference',
          source_cap: 0.8,
          final_confidence: 0.7,
        },
      ],
    },
    {
      delivery: 'mock_preview',
      cognition: { thought: { id: 'thought-1' } },
      initiative: {
        decision: { outcome: 'selected', chosen_action: 'comfort_statement' },
        receipt: {
          status: 'completed',
          action: 'comfort_statement',
          expression: { utterance: '我可能猜错了，不过我在。' },
        },
      },
      opening_message: { role: 'assistant', content: '我可能猜错了，不过我在。' },
    }
  );
  const eligibleReview = semanticRegressions.reviewPersonalityLabSemanticRegression(
    current.expected,
    eligible,
    current.trigger
  );
  assert.equal(eligibleReview.semantic.pass, true);
  assert.equal(eligibleReview.trigger.pass, true);
  assert.equal(eligibleReview.pass, true);
});

test('proactive trigger progress counts request errors as completed failures', () => {
  const triggerCases = semanticRegressions.PERSONALITY_LAB_SEMANTIC_REGRESSIONS.filter(
    (entry) => entry.trigger
  );
  assert.equal(triggerCases.length, 2);

  const passingTriggerReview = {
    pass: true,
    checks: [],
    semantic: { pass: true, checks: [] },
    trigger: { pass: true, checks: [] },
  };
  const summary = semanticRegressions.summarizePersonalityLabSemanticRegressionRuns(
    semanticRegressions.PERSONALITY_LAB_SEMANTIC_REGRESSIONS,
    {
      [triggerCases[0].id]: { review: passingTriggerReview },
      [triggerCases[1].id]: { error: 'Request failed with 500' },
    }
  );

  assert.equal(summary.completed, 2);
  assert.equal(summary.semanticPassed, 1);
  assert.equal(summary.triggerTotal, 2);
  assert.equal(summary.triggerCompleted, 2);
  assert.equal(summary.triggerPassed, 1);
});

test('request normalization preserves every nested evidence payload', () => {
  const current = preset('multisource_fusion');
  current.signal.observation_bundle.evidence.push({
    kind: 'provider_affect_assertion',
    evidence_id: 'provider-assertion-1',
    origin: 'operator_simulation',
    provider: 'simulated_vision_model',
    observed_at: '2026-07-21T09:27:00Z',
    received_at: '2026-07-21T09:27:02Z',
    valid_until: '2026-07-21T09:37:00Z',
    quality: 0.8,
    correlation_group: 'camera-sequence-1',
    label: 'sadness',
    probability: 0.54,
    derived_from: ['multisource-visual-1'],
  });

  const request = scenarios.buildPersonalityLabRequest(
    current.signal,
    fullContext(current.context)
  );
  assert.equal(request.signal.kind, 'observation_bundle');
  const evidence = request.signal.observation_bundle.evidence;
  assert.deepEqual(
    new Set(evidence.map((entry) => entry.kind)),
    new Set([
      'recent_user_turn',
      'behavioral_observation',
      'sensor_observation',
      'audio_observation',
      'provider_affect_assertion',
    ])
  );
  assert.equal(
    evidence.find((entry) => entry.kind === 'behavioral_observation').summary,
    '用户持续发呆约三分钟，动作明显减少，目光固定'
  );
  assert.ok(
    evidence
      .filter((entry) => entry.kind === 'audio_observation')
      .some((entry) => entry.vad_segments.length === 1)
  );
  assert.deepEqual(
    evidence.find((entry) => entry.kind === 'provider_affect_assertion').derived_from,
    ['multisource-visual-1']
  );
});

test('scenario selection is derived from signal plus context while correction keys stay signal-only', () => {
  const current = preset('text_inference');
  const context = fullContext(current.context);
  const baseline = scenarios.fingerprintPersonalityLabScenario(current.signal, context);
  const editedSignal = structuredClone(current.signal);
  editedSignal.user_utterance.text = '改写后的用户原话';
  assert.notEqual(
    scenarios.fingerprintPersonalityLabScenario(editedSignal, context),
    baseline,
    'editing preset evidence must produce a custom scenario fingerprint'
  );

  const changedContext = { ...context, quiet_hours: true };
  assert.notEqual(
    scenarios.fingerprintPersonalityLabScenario(current.signal, changedContext),
    baseline,
    'editing preset context must produce a custom scenario fingerprint'
  );

  const normalizedSignal = scenarios.buildPersonalityLabRequest(current.signal, context).signal;
  const normalizedWithOtherContext = scenarios.buildPersonalityLabRequest(
    current.signal,
    changedContext
  ).signal;
  assert.equal(
    scenarios.fingerprintPersonalityLabEvidence(normalizedSignal),
    scenarios.fingerprintPersonalityLabEvidence(normalizedWithOtherContext),
    'wrong-inference correction fingerprint must exclude context'
  );
});

test('wrong-inference targets come from the current displayed estimate and stale results cannot submit', () => {
  const current = preset('text_inference');
  const context = fullContext(current.context);
  const currentFingerprint = scenarios.fingerprintPersonalityLabScenario(current.signal, context);
  const displayedResult = {
    cognition: {
      user_affect_estimate: {
        id: 'estimate-current',
        episode_id: 'episode-current',
        estimate_fingerprint: 'sha256:estimate-current',
      },
    },
  };

  const target = scenarios.personalityLabCorrectionTarget(
    displayedResult,
    currentFingerprint,
    currentFingerprint
  );
  assert.deepEqual(target, {
    estimate_id: 'estimate-current',
    episode_id: 'episode-current',
    estimate_fingerprint: 'sha256:estimate-current',
  });
  assert.deepEqual(
    scenarios.buildPersonalityLabRequest(current.signal, context, target).feedback,
    { kind: 'wrong_inference', target },
    'the request must carry the exact target from the displayed result'
  );

  const editedSignal = structuredClone(current.signal);
  editedSignal.user_utterance.text = '场景变化后的原话';
  const editedFingerprint = scenarios.fingerprintPersonalityLabScenario(editedSignal, context);
  assert.notEqual(editedFingerprint, currentFingerprint);
  assert.equal(
    scenarios.personalityLabCorrectionTarget(
      displayedResult,
      currentFingerprint,
      editedFingerprint
    ),
    null,
    'a scenario change must invalidate the previous displayed result target'
  );
  assert.equal(
    scenarios.personalityLabCorrectionTarget(null, null, currentFingerprint),
    null,
    'a missing displayed result cannot generate a correction target'
  );
  assert.equal(
    scenarios.buildPersonalityLabRequest(current.signal, context).feedback,
    undefined,
    'a request without a concrete target must not contain feedback'
  );
});

test('correction reliability prefers source scope and only falls back for legacy responses', () => {
  const sourceEntry = {
    source_key: 'user_utterance:cognition_text_classifier',
    observation_kind: 'user_utterance',
    provider: 'cognition_text_classifier',
    feature_keys: ['legacy_lexical_match'],
    before: 1,
    after: 0.95,
  };
  const modalityEntry = {
    modality: 'text',
    before: 1,
    after: 1,
  };

  const sourceScoped = scenarios.personalityLabCorrectionReliability({
    source_reliability: [sourceEntry],
    modality_reliability: [modalityEntry],
  });
  assert.equal(sourceScoped.kind, 'source');
  assert.deepEqual(sourceScoped.entries, [sourceEntry]);

  const legacy = scenarios.personalityLabCorrectionReliability({
    source_reliability: [],
    modality_reliability: [modalityEntry],
  });
  assert.equal(legacy.kind, 'legacy_modality');
  assert.deepEqual(legacy.entries, [modalityEntry]);

  const olderResponse = scenarios.personalityLabCorrectionReliability({
    modality_reliability: [modalityEntry],
  });
  assert.equal(olderResponse.kind, 'legacy_modality');
  assert.deepEqual(olderResponse.entries, [modalityEntry]);
});

test('source reliability review labels stay aligned across all three locales', () => {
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

  const reviewKeys = [
    'personalityLab.correction.sourceReliability',
    'personalityLab.correction.sourceScope',
    'personalityLab.correction.featureScope',
    'personalityLab.correction.legacyModalityReliability',
    'personalityLab.correction.legacyModalityFallback',
  ];
  for (const locale of ['en', 'zh', 'ja']) {
    assert.ok(localeKeys.has(locale), locale + ' dictionary must exist');
  }
  const englishKeys = [...localeKeys.get('en')].sort();
  for (const locale of ['en', 'zh', 'ja']) {
    assert.deepEqual(
      [...localeKeys.get(locale)].sort(),
      englishKeys,
      locale + ' dictionary keys must match English'
    );
    for (const key of reviewKeys) {
      assert.ok(localeKeys.get(locale).has(key), locale + ' must define ' + key);
    }
  }
});

test('preset factories deeply restore nested evidence after local edits', () => {
  const edited = preset('audio_observation');
  edited.signal.observation_bundle.evidence[0].provider = 'changed-provider';
  edited.signal.observation_bundle.evidence[0].vad_segments[0].end_ms = 9999;

  const restored = preset('audio_observation');
  const independentlyRestored = preset('audio_observation');
  assert.equal(restored.signal.observation_bundle.evidence[0].provider, 'simulated_vad');
  assert.equal(restored.signal.observation_bundle.evidence[0].vad_segments[0].end_ms, 9200);
  assert.deepEqual(restored, independentlyRestored);
});

test('all four audio subscenarios retain one clip correlation group and provider responsibilities', () => {
  for (const id of scenarios.PERSONALITY_LAB_AUDIO_SCENARIO_IDS) {
    const updated = scenarios.applyPersonalityLabAudioScenario(
      preset('audio_observation').signal,
      id
    );
    assert.equal(scenarios.detectPersonalityLabAudioScenario(updated), id);
    const audio = updated.observation_bundle.evidence.filter(
      (evidence) => evidence.kind === 'audio_observation'
    );
    assert.equal(new Set(audio.map((evidence) => evidence.clip_id)).size, 1);
    assert.equal(new Set(audio.map((evidence) => evidence.correlation_group)).size, 1);

    const vad = audio.find((evidence) => evidence.provider === 'simulated_vad');
    const acoustic = audio.find(
      (evidence) => evidence.provider === 'simulated_acoustic_classifier'
    );
    const prosody = audio.find((evidence) => evidence.provider === 'simulated_prosody_classifier');
    const stt = audio.find((evidence) => evidence.provider === 'simulated_stt');
    assert.equal(vad.vad_segments.length, 1);
    assert.equal(vad.acoustic_events.length, 0);
    assert.equal(acoustic.vad_segments.length, 0);
    assert.equal(prosody.vad_segments.length, 0);
    assert.equal(stt.vad_segments.length, 0);

    if (id === 'profanity') {
      assert.equal(acoustic.acoustic_events.length, 0);
      assert.equal(stt.transcript_evidence[0].semantic_label, 'frustration');
    } else {
      assert.equal(acoustic.acoustic_events[0].event, id);
      assert.equal(stt.transcript_evidence.length, 0);
    }
  }
});

function previewResult({
  action = 'comfort_statement',
  outcome = 'selected',
  delivery = 'mock_preview',
  utterance = '我在。',
  nonverbalCue = null,
  thought = {},
} = {}) {
  return {
    delivery,
    opening_message: utterance ? { role: 'assistant', content: utterance } : null,
    cognition: { thought },
    initiative: {
      decision: { chosen_action: action, outcome },
      receipt:
        utterance || nonverbalCue
          ? {
              action,
              expression: { utterance, nonverbal_cue: nonverbalCue },
            }
          : null,
    },
  };
}

test('only a delivered spoken opening can enter Chat and unspoken outcomes stay distinct', () => {
  assert.equal(scenarios.spokenPersonalityLabOpening(previewResult()), '我在。');
  assert.equal(
    scenarios.spokenPersonalityLabOpening(previewResult({ action: 'gentle_question' })),
    '我在。'
  );
  assert.equal(
    scenarios.spokenPersonalityLabOpening(
      previewResult({ action: 'look_at', utterance: null, nonverbalCue: 'soft gaze' })
    ),
    null
  );
  assert.equal(
    scenarios.personalityLabUnspokenPreviewKind(
      previewResult({ action: 'look_at', utterance: null, nonverbalCue: 'soft gaze' })
    ),
    'nonverbal'
  );
  assert.equal(
    scenarios.personalityLabUnspokenPreviewKind(
      previewResult({ action: 'observe', utterance: null })
    ),
    'restrained'
  );
  assert.equal(
    scenarios.personalityLabUnspokenPreviewKind(previewResult({ action: 'wait', utterance: null })),
    'restrained'
  );
  assert.equal(
    scenarios.personalityLabUnspokenPreviewKind(
      previewResult({ action: 'remain_silent', outcome: 'silent', utterance: null })
    ),
    'restrained'
  );
  assert.equal(
    scenarios.personalityLabUnspokenPreviewKind(
      previewResult({ action: 'remain_silent', outcome: 'blocked', utterance: null })
    ),
    'blocked'
  );
  assert.equal(scenarios.spokenPersonalityLabOpening(previewResult({ delivery: 'none' })), null);
  assert.equal(
    scenarios.personalityLabUnspokenPreviewKind(previewResult({ delivery: 'none' })),
    'blocked'
  );
});
