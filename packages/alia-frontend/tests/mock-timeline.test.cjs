const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const ts = require('typescript');

const moduleCache = new Map();

function loadTypeScriptModule(filename) {
  const resolvedFilename = path.resolve(filename);
  if (moduleCache.has(resolvedFilename)) return moduleCache.get(resolvedFilename).exports;

  const source = fs.readFileSync(resolvedFilename, 'utf8');
  const output = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
    },
    fileName: resolvedFilename,
    reportDiagnostics: true,
  });
  const errors = (output.diagnostics ?? []).filter(
    (diagnostic) => diagnostic.category === ts.DiagnosticCategory.Error
  );
  assert.deepEqual(errors, [], `${path.basename(resolvedFilename)} should transpile cleanly`);

  const loaded = { exports: {} };
  moduleCache.set(resolvedFilename, loaded);
  const evaluate = new Function(
    'require',
    'module',
    'exports',
    '__filename',
    '__dirname',
    output.outputText
  );
  evaluate(
    (specifier) => {
      if (!specifier.startsWith('.')) throw new Error(`Unexpected runtime import: ${specifier}`);
      return loadTypeScriptModule(path.resolve(path.dirname(resolvedFilename), `${specifier}.ts`));
    },
    loaded,
    loaded.exports,
    resolvedFilename,
    path.dirname(resolvedFilename)
  );
  return loaded.exports;
}

const timeline = loadTypeScriptModule(
  path.resolve(__dirname, '../lib/personality-lab/mock-timeline/index.ts')
);

function preset(id) {
  return timeline.getMockTimelinePreset(id);
}

function derive(id) {
  return timeline.deriveMockTimelineViewModel(preset(id).events);
}

test('six provider-neutral presets expose typed evidence and opportunity snapshots', () => {
  assert.deepEqual(timeline.MOCK_TIMELINE_PRESET_IDS, [
    'gaming_dark',
    'overheard_then_conversation_ended',
    'long_contact_gap_then_available',
    'active_conversation_blocked',
    'user_unreachable',
    'direct_to_alia_reactive',
  ]);
  assert.deepEqual(
    timeline.MOCK_TIMELINE_PRESETS.map((entry) => entry.id),
    timeline.MOCK_TIMELINE_PRESET_IDS
  );

  const eventIds = new Set();
  for (const current of timeline.MOCK_TIMELINE_PRESETS) {
    assert.ok(current.events.length > 0, `${current.id} must contain events`);
    let previousTime = Number.NEGATIVE_INFINITY;
    for (const event of current.events) {
      assert.equal(eventIds.has(event.id), false, `duplicate event id: ${event.id}`);
      eventIds.add(event.id);
      assert.ok(Number.isFinite(event.relativeTimeSeconds));
      assert.ok(event.relativeTimeSeconds >= previousTime, `${current.id} must be chronological`);
      previousTime = event.relativeTimeSeconds;
      assert.equal(typeof event.source, 'string');
      assert.equal(typeof event.addressee, 'string');
      assert.equal(typeof event.activeRealTurn, 'boolean');
      assert.ok(['present', 'absent', 'unknown'].includes(event.presence));
      assert.ok(['reachable', 'unreachable', 'unknown'].includes(event.reachability));
      assert.equal('provider' in event, false);
      if (event.kind === 'evidence') {
        assert.ok(event.evidence);
        assert.ok(
          ['activity_environment', 'overheard_conversation', 'contact_gap'].includes(
            event.evidence.observation.kind
          )
        );
        assert.equal('opportunity' in event, false);
      } else {
        assert.equal(event.kind, 'opportunity');
        assert.ok(event.opportunity);
        assert.ok(
          [
            'conversation_ended',
            'user_became_available',
            'web_session_active',
            'activity_transition',
          ].includes(event.opportunity.kind)
        );
        assert.equal('evidence' in event, false);
      }
    }
  }
});

test('environment context alone stays silent without inventing user affect', () => {
  const result = derive('gaming_dark');
  assert.equal(result.disposition, 'silent');
  assert.equal(result.silent.code, 'no_actionable_evidence');
  assert.deepEqual(result.actionableEvidenceEventIds, []);
  assert.equal(result.held, null);
  assert.equal(result.whyNow, null);
  assert.equal(result.reactive, null);
});

test('overheard evidence becomes proactive only after the real conversation ends', () => {
  const current = preset('overheard_then_conversation_ended');
  assert.equal(current.events[0].kind, 'evidence');
  assert.equal(current.events[0].addressee, 'other');
  assert.equal(current.events[0].activeRealTurn, true);
  assert.equal(current.events[1].kind, 'opportunity');
  assert.equal(current.events[1].activeRealTurn, false);

  const result = timeline.deriveMockTimelineViewModel(current.events);
  assert.equal(result.disposition, 'proactive');
  assert.equal(result.whyNow.code, 'conversation_ended');
  assert.equal(result.whyNow.eventId, 'overheard-conversation-ended');
  assert.equal(result.held, null);
  assert.equal(result.silent, null);
});

test('availability, rather than elapsed time alone, explains why a contact-gap action is now', () => {
  const current = preset('long_contact_gap_then_available');
  assert.equal(current.events[0].source, 'contact_history');
  assert.equal(current.events[0].relativeTimeSeconds, -1);
  assert.equal(current.events[0].evidence.observation.contact_gap_seconds, 64_800);
  assert.notEqual(
    Math.abs(current.events[0].relativeTimeSeconds),
    current.events[0].evidence.observation.contact_gap_seconds,
    'the observation time must not duplicate the measured contact-gap duration'
  );
  assert.equal(current.events[1].source, 'presence_state');
  assert.equal(current.events[1].relativeTimeSeconds, 0);

  const result = timeline.deriveMockTimelineViewModel(current.events);
  assert.equal(result.disposition, 'proactive');
  assert.equal(result.whyNow.code, 'user_became_available');
  assert.equal(result.whyNow.eventId, 'contact-user-available');
});

test('runtime requests preserve exact event payloads, relative time, and tri-state context', () => {
  const overheard = preset('overheard_then_conversation_ended');
  assert.deepEqual(
    timeline.buildMockTimelineRuntimeRequest(overheard.events[0], 'stable:evidence'),
    {
      kind: 'observation',
      body: {
        idempotency_key: 'stable:evidence',
        observation: {
          kind: 'overheard_conversation',
          topic_summary: '用户向他人表达当前任务带来的明显挫败。',
          addressee: 'other',
        },
        occurred_seconds_ago: 120,
        context: {
          active_real_turn: true,
          fresh_presence: true,
          active_web_session: true,
          channel_available: true,
        },
      },
    }
  );
  assert.deepEqual(
    timeline.buildMockTimelineRuntimeRequest(overheard.events[1], 'stable:opportunity'),
    {
      kind: 'opportunity',
      body: {
        idempotency_key: 'stable:opportunity',
        opportunity: { kind: 'conversation_ended' },
        context: {
          active_real_turn: false,
          fresh_presence: true,
          active_web_session: true,
          channel_available: true,
        },
      },
    }
  );

  const contactGap = preset('long_contact_gap_then_available').events[0];
  const contactRequest = timeline.buildMockTimelineRuntimeRequest(contactGap, 'stable:gap');
  assert.equal(contactRequest.body.occurred_seconds_ago, 1);
  assert.deepEqual(contactRequest.body.context, { active_real_turn: false });
  assert.equal(contactRequest.body.observation.contact_gap_seconds, 64_800);
  assert.equal('provider' in contactRequest.body, false);
});

test('temporary delivery gates hold actionable evidence with explicit reasons', () => {
  const active = derive('active_conversation_blocked');
  assert.equal(active.disposition, 'held');
  assert.equal(active.held.code, 'active_real_turn');
  assert.equal(active.whyNow, null);

  const unreachable = derive('user_unreachable');
  assert.equal(unreachable.disposition, 'held');
  assert.equal(unreachable.held.code, 'user_unreachable');
  assert.equal(unreachable.whyNow, null);
});

test('a turn addressed to Alia remains reactive and never becomes proactive', () => {
  const current = preset('direct_to_alia_reactive');
  assert.equal(current.events[0].source, 'direct_user_turn');
  assert.equal(current.events[0].addressee, 'alia');
  assert.equal(current.events[0].activeRealTurn, true);

  const result = timeline.deriveMockTimelineViewModel(current.events);
  assert.equal(result.disposition, 'reactive');
  assert.equal(result.reactive.code, 'direct_to_alia');
  assert.equal(result.reactive.eventId, 'direct-user-turn');
  assert.equal(result.held, null);
  assert.equal(result.silent, null);
  assert.equal(result.whyNow, null);
});

test('derivation is deterministic, chronological, and does not mutate input', () => {
  const source = structuredClone(preset('overheard_then_conversation_ended').events).reverse();
  const before = structuredClone(source);
  const first = timeline.deriveMockTimelineViewModel(source);
  const second = timeline.deriveMockTimelineViewModel(source);

  assert.deepEqual(source, before);
  assert.deepEqual(first, second);
  assert.deepEqual(
    first.events.map((entry) => entry.event.id),
    ['overheard-frustration', 'overheard-conversation-ended']
  );
});

test('relative time labels and missing-opportunity silence are explicit', () => {
  assert.equal(timeline.formatMockTimelineRelativeTime(0), '现在');
  assert.equal(timeline.formatMockTimelineRelativeTime(-120), '2 分钟前');
  assert.equal(timeline.formatMockTimelineRelativeTime(-64_800), '18 小时前');
  assert.equal(timeline.formatMockTimelineRelativeTime(90), '2 分钟后');

  const empty = timeline.deriveMockTimelineViewModel([]);
  assert.equal(empty.disposition, 'silent');
  assert.equal(empty.silent.code, 'no_events');

  const actionableWithoutOpportunity = [
    {
      ...preset('active_conversation_blocked').events[0],
      activeRealTurn: false,
    },
  ];
  const waiting = timeline.deriveMockTimelineViewModel(actionableWithoutOpportunity);
  assert.equal(waiting.disposition, 'silent');
  assert.equal(waiting.silent.code, 'no_open_opportunity');
});

test('Personality Lab wires both additive routes behind one explicit sequential run', () => {
  const hooks = fs.readFileSync(path.resolve(__dirname, '../lib/api/hooks.ts'), 'utf8');
  assert.ok(hooks.includes("'/api/v1/cognition/context-observations'"));
  assert.ok(hooks.includes("'/api/v1/cognition/opportunities'"));

  const screen = fs.readFileSync(
    path.resolve(__dirname, '../app/(app)/personality-lab.tsx'),
    'utf8'
  );
  const runStart = screen.indexOf('async function runMockTimeline()');
  const runEnd = screen.indexOf('\n  function clearResult()', runStart);
  assert.ok(runStart > 0 && runEnd > runStart, 'explicit timeline runner must exist');
  const runBlock = screen.slice(runStart, runEnd);
  assert.ok(runBlock.includes('for (const event of selectedTimelinePreset.events)'));
  assert.ok(runBlock.includes('await submitContextObservation.trigger(request.body)'));
  assert.ok(runBlock.includes('await submitOpportunity.trigger(request.body)'));
  assert.ok(runBlock.includes('createTimelineEventIdempotencyKey(timelineRunId, event.id)'));
  assert.equal((screen.match(/submitContextObservation\.trigger/g) ?? []).length, 1);
  assert.equal((screen.match(/submitOpportunity\.trigger/g) ?? []).length, 1);
  assert.ok(screen.includes('personalityLab.timeline.noAutomaticPost'));
  assert.ok(screen.includes('personalityLab.compatibility.title'));
  assert.ok(screen.includes('useInitiativeDecision'));
  assert.ok(screen.includes('DeliveryReceiptRows'));

  const generationStart = screen.indexOf('function timelineGenerationDetails');
  const generationEnd = screen.indexOf('function timelineRelativeTimeText', generationStart);
  const generationBlock = screen.slice(generationStart, generationEnd);
  assert.ok(generationBlock.includes('deriveGenerationAuditView('));
  assert.ok(generationBlock.includes('generation.failureCode'));
  assert.ok(generationBlock.includes('generation.provider'));
  assert.ok(screen.includes("personalityLab.timeline.generationFailure"));
  assert.ok(screen.includes("generation.failureCode === 'dialogue_act_mismatch'"));
  assert.ok(screen.includes('personalityLab.timeline.decisionSemantics.socialCheckIn'));
  assert.ok(
    screen.includes(
      'personalityLab.timeline.generationFailureExplanation.dialogueActMismatch.socialCheckIn'
    )
  );
  assert.equal(generationBlock.includes('semantic_inference'), false);
});

test('timeline UI keys exist in English, Chinese, and Japanese', () => {
  const i18n = loadTypeScriptModule(path.resolve(__dirname, '../lib/i18n/index.ts'));
  const keys = [
    'personalityLab.timeline.title',
    'personalityLab.timeline.run',
    'personalityLab.timeline.kind.evidence',
    'personalityLab.timeline.kind.opportunity',
    'personalityLab.timeline.held',
    'personalityLab.timeline.whySilent',
    'personalityLab.timeline.whyNow',
    'personalityLab.timeline.reactive',
    'personalityLab.timeline.generationStatus',
    'personalityLab.timeline.generationFailure',
    'personalityLab.timeline.generationFailureExplanation',
    'personalityLab.timeline.generationFailureExplanation.dialogueActMismatch.socialCheckIn',
    'personalityLab.timeline.decisionSemantics',
    'personalityLab.timeline.decisionSemantics.socialCheckIn',
    'personalityLab.timeline.generatedOpening',
    'personalityLab.timeline.groundingRefs',
    'personalityLab.timeline.reason.direct_to_alia',
    'personalityLab.compatibility.title',
    'deliveryReceipt.webChat',
    'deliveryReceipt.embeddedVoice',
    'deliveryReceipt.status.failed',
    ...timeline.MOCK_TIMELINE_PRESETS.flatMap((current) =>
      current.events.map((event) => `personalityLab.timeline.event.${event.id}`)
    ),
  ];
  for (const locale of ['en', 'zh', 'ja']) {
    for (const key of keys) assert.notEqual(i18n.t(locale, key), key, `${locale}: ${key}`);
  }
  const generationFailureLabels = {
    en: 'Generation failure',
    zh: '生成失败原因',
    ja: '生成失敗理由',
  };
  for (const [locale, label] of Object.entries(generationFailureLabels)) {
    assert.equal(i18n.t(locale, 'personalityLab.timeline.generationFailure'), label);
    assert.equal(i18n.t(locale, 'cognitionInspector.decisions.generation.failure'), label);
  }
});
