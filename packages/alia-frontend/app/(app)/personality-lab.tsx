import { Page } from '@/components/app/page';
import { DeliveryReceiptRows } from '@/components/data/delivery-receipt-rows';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Icon } from '@/components/ui/icon';
import { Input } from '@/components/ui/input';
import { Progress } from '@/components/ui/progress';
import { Separator } from '@/components/ui/separator';
import { Switch } from '@/components/ui/switch';
import { Text } from '@/components/ui/text';
import { Textarea } from '@/components/ui/textarea';
import {
  useConversations,
  useInitiativeDecision,
  useSimulateAffectiveLab,
  useStartAffectiveLabChat,
  useSubmitCognitionContextObservation,
  useSubmitCognitionObservation,
  useSubmitCognitionOpportunity,
} from '@/lib/api/hooks';
import type {
  AffectiveLabEvidence,
  AffectiveLabFeedbackTarget,
  AffectiveLabRequest,
  AffectiveLabResponse,
  AffectiveLabSignal,
  CognitionObservationResponse,
  CognitionTimelineResponse,
  InitiativeDecisionDetail,
} from '@/lib/api/types';
import { ApiError } from '@/lib/api/types';
import {
  deriveGenerationAuditView,
  deriveObservationReceiptView,
  deliveredObservationConversationId,
  deriveVoiceDeliveryView,
} from '@/lib/cognition-inspector/view-model';
import {
  beginObservationIntent,
  classifyObservationIntentFailure,
  createObservationIntentScope,
  deriveObservationIntentActions,
  deriveObservationIntentViewState,
  EMPTY_OBSERVATION_INTENT_STORE,
  loadObservationIntentStore,
  maskedObservationRequestReference,
  memoryObservationIntentStorage,
  normalizeObservationIntentText,
  observationIntentResponse,
  saveObservationIntentStore,
  shouldApplyObservationIntentSettlement,
  updateObservationIntent,
  type ObservationIntentStorage,
  type ObservationIntentStore,
  type ObservationIntentViewState,
  type ObservationIntentRecoverableStatus,
  type ObservationSubmissionIntent,
} from '@/lib/personality-lab/observation-intent';
import {
  buildMockTimelineRuntimeRequest,
  deriveMockTimelineViewModel,
  getMockTimelinePreset,
  MOCK_TIMELINE_PRESET_IDS,
  type MockTimelinePreset,
  type MockTimelinePresetId,
  type MockTimelineViewModel,
} from '@/lib/personality-lab/mock-timeline';
import {
  applyPersonalityLabAudioScenario,
  buildPersonalityLabRequest,
  createPersonalityLabPreset,
  DEFAULT_PERSONALITY_LAB_CONTEXT,
  detectPersonalityLabAudioScenario,
  fingerprintPersonalityLabEvidence,
  fingerprintPersonalityLabScenario,
  hasUsablePersonalityLabSignal,
  PERSONALITY_LAB_AUDIO_SCENARIO_IDS,
  PERSONALITY_LAB_PRESET_IDS,
  personalityLabCorrectionReliability,
  personalityLabCorrectionTarget,
  personalityLabRuntimeObservationText,
  personalityLabUnspokenPreviewKind,
  spokenPersonalityLabOpening,
  type PersonalityLabContextState,
  type PersonalityLabPresetId,
} from '@/lib/personality-lab/scenarios';
import {
  PERSONALITY_LAB_SEMANTIC_REGRESSIONS,
  reviewPersonalityLabSemanticRegression,
  summarizePersonalityLabSemanticRegressionRuns,
  type PersonalityLabSemanticRegressionResult,
} from '@/lib/personality-lab/semantic-regressions';
import { useTranslation } from '@/lib/session/use-translation';
import { useSession } from '@/lib/session/provider';
import { router, type Href } from 'expo-router';
import {
  ArrowRight,
  Brain,
  CircleAlert,
  HeartPulse,
  MessageCircle,
  Minus,
  Plus,
  Radio,
  RotateCcw,
  ShieldCheck,
  Sparkles,
} from 'lucide-react-native';
import * as React from 'react';
import { Platform, View } from 'react-native';

type BooleanContextKey =
  | 'explicit_boundary'
  | 'master_mute'
  | 'active_real_turn'
  | 'episode_already_addressed'
  | 'quiet_hours'
  | 'user_awake'
  | 'awake_evidence_fresh'
  | 'fresh_presence'
  | 'active_web_session';
type NumericContextKey = 'interruption_risk' | 'relationship_fit' | 'modality_cost';

type SemanticRegressionRun = {
  response?: AffectiveLabResponse;
  review?: PersonalityLabSemanticRegressionResult;
  error?: string;
};

type TimelineEventRun = {
  idempotencyKey: string;
  status: 'submitting' | 'completed' | 'failed';
  response: CognitionTimelineResponse | null;
  error: string | null;
};

export default function PersonalityLabScreen() {
  const tr = useTranslation();
  const session = useSession();
  const simulate = useSimulateAffectiveLab();
  const startChat = useStartAffectiveLabChat();
  const submitObservation = useSubmitCognitionObservation();
  const submitContextObservation = useSubmitCognitionContextObservation();
  const submitOpportunity = useSubmitCognitionOpportunity();
  const conversations = useConversations();
  const subjectUserId = 'current_user';
  const [timelinePresetId, setTimelinePresetId] = React.useState<MockTimelinePresetId>(
    'overheard_then_conversation_ended'
  );
  const [timelineRunId, setTimelineRunId] = React.useState(createTimelineRunId);
  const [timelineEventRuns, setTimelineEventRuns] = React.useState<
    Record<string, TimelineEventRun>
  >({});
  const [timelineRunning, setTimelineRunning] = React.useState(false);
  const [signal, setSignal] = React.useState<AffectiveLabSignal>(
    () => createPersonalityLabPreset('text_inference', subjectUserId).signal
  );
  const [context, setContext] = React.useState<PersonalityLabContextState>(
    DEFAULT_PERSONALITY_LAB_CONTEXT
  );
  const [result, setResult] = React.useState<AffectiveLabResponse | null>(null);
  const [resultScenarioFingerprint, setResultScenarioFingerprint] = React.useState<string | null>(
    null
  );
  const [actionError, setActionError] = React.useState<string | null>(null);
  const [observationIntentStore, setObservationIntentStore] = React.useState<ObservationIntentStore>(
    EMPTY_OBSERVATION_INTENT_STORE
  );
  const [correctedScenarios, setCorrectedScenarios] = React.useState<Set<string>>(() => new Set());
  const [semanticRegressionRuns, setSemanticRegressionRuns] = React.useState<
    Record<string, SemanticRegressionRun>
  >({});
  const [semanticRegressionsRunning, setSemanticRegressionsRunning] = React.useState(false);
  const startChatIdempotencyKey = React.useRef<string | null>(null);
  const observationInFlight = React.useRef(false);
  const timelineInFlight = React.useRef(false);
  const timelineRevision = React.useRef(0);
  const resultRevision = React.useRef(0);
  const observationIntentScope = React.useMemo(
    () =>
      session.user
        ? createObservationIntentScope(session.user.id, session.effectiveBaseUrl)
        : null,
    [session.effectiveBaseUrl, session.user]
  );
  const observationIntentStorage = React.useMemo<ObservationIntentStorage>(() => {
    if (Platform.OS === 'web' && typeof globalThis.sessionStorage !== 'undefined') {
      return globalThis.sessionStorage;
    }
    return memoryObservationIntentStorage();
  }, []);
  const observationIntentScopeRef = React.useRef(observationIntentScope);
  observationIntentScopeRef.current = observationIntentScope;

  React.useEffect(() => {
    if (!observationIntentScope) {
      setObservationIntentStore(EMPTY_OBSERVATION_INTENT_STORE);
      return;
    }
    setObservationIntentStore(
      loadObservationIntentStore(observationIntentScope, observationIntentStorage)
    );
  }, [observationIntentScope, observationIntentStorage]);

  const activePresetId = PERSONALITY_LAB_PRESET_IDS.find((id) => {
    const preset = createPersonalityLabPreset(id, subjectUserId);
    return (
      fingerprintPersonalityLabScenario(signal, context) ===
      fingerprintPersonalityLabScenario(preset.signal, {
        ...DEFAULT_PERSONALITY_LAB_CONTEXT,
        ...preset.context,
      })
    );
  });
  const selectedTimelinePreset = getMockTimelinePreset(timelinePresetId);
  const timelineViewModel = deriveMockTimelineViewModel(selectedTimelinePreset.events);

  const currentScenarioFingerprint = fingerprintPersonalityLabScenario(signal, context);
  const resultMatchesScenario = Boolean(
    result && resultScenarioFingerprint === currentScenarioFingerprint
  );
  const opening = spokenPersonalityLabOpening(result);
  const unspokenPreviewKind = personalityLabUnspokenPreviewKind(result);
  const scenarioFingerprint = fingerprintPersonalityLabEvidence(
    buildPersonalityLabRequest(signal, context).signal
  );
  const scenarioWasCorrected = correctedScenarios.has(scenarioFingerprint);
  const correctionTarget = personalityLabCorrectionTarget(
    result,
    resultScenarioFingerprint,
    currentScenarioFingerprint
  );
  const canPreview = hasUsablePersonalityLabSignal(signal);
  const runtimeObservationText = personalityLabRuntimeObservationText(signal);
  const observationIntent = observationIntentStore.current;
  const observationIntentState = deriveObservationIntentViewState(
    observationIntent,
    runtimeObservationText ?? ''
  );
  const observationReceiptIntent = observationIntent?.response
    ? observationIntent
    : observationIntentStore.previousTerminal;
  const observationResult = observationIntentResponse(observationReceiptIntent?.response);
  const observationError = observationIntent?.error ?? null;
  const canStartFormalChat = Boolean(
    opening &&
    result?.simulation_id &&
    resultMatchesScenario &&
    !result?.correction &&
    !scenarioWasCorrected
  );
  const canCorrectInference = Boolean(
    correctionTarget &&
    result?.simulation_id &&
    result?.cognition.user_affect_estimate &&
    !result.cognition.user_affect_estimate.self_report &&
    !result.correction &&
    !scenarioWasCorrected
  );
  const busy =
    simulate.isMutating ||
    startChat.isMutating ||
    submitObservation.isMutating ||
    submitContextObservation.isMutating ||
    submitOpportunity.isMutating ||
    timelineRunning ||
    semanticRegressionsRunning;

  function selectTimelinePreset(nextPresetId: MockTimelinePresetId) {
    if (nextPresetId === timelinePresetId) return;
    timelineRevision.current += 1;
    setTimelinePresetId(nextPresetId);
    setTimelineRunId(createTimelineRunId());
    setTimelineEventRuns({});
  }

  function resetTimelineRun() {
    timelineRevision.current += 1;
    setTimelineRunId(createTimelineRunId());
    setTimelineEventRuns({});
  }

  async function runMockTimeline() {
    if (timelineInFlight.current) return;
    const runRevision = timelineRevision.current + 1;
    timelineRevision.current = runRevision;
    timelineInFlight.current = true;
    setTimelineRunning(true);
    const resumingFailedRun = selectedTimelinePreset.events.some(
      (event) => timelineEventRuns[event.id]?.status === 'failed'
    );

    try {
      for (const event of selectedTimelinePreset.events) {
        const idempotencyKey = createTimelineEventIdempotencyKey(timelineRunId, event.id);
        const existing = timelineEventRuns[event.id];
        if (
          resumingFailedRun &&
          existing?.status === 'completed' &&
          existing.idempotencyKey === idempotencyKey
        ) {
          continue;
        }
        setTimelineEventRuns((current) => ({
          ...current,
          [event.id]: {
            idempotencyKey,
            status: 'submitting',
            response: null,
            error: null,
          },
        }));

        try {
          const request = buildMockTimelineRuntimeRequest(event, idempotencyKey);
          const response =
            request.kind === 'observation'
              ? await submitContextObservation.trigger(request.body)
              : await submitOpportunity.trigger(request.body);
          if (timelineRevision.current !== runRevision) return;
          setTimelineEventRuns((current) => ({
            ...current,
            [event.id]: {
              idempotencyKey,
              status: 'completed',
              response,
              error: null,
            },
          }));
          if (response.delivery?.status === 'completed') {
            await conversations.mutate().catch(() => undefined);
          }
        } catch (error) {
          if (timelineRevision.current !== runRevision) return;
          setTimelineEventRuns((current) => ({
            ...current,
            [event.id]: {
              idempotencyKey,
              status: 'failed',
              response: null,
              error: errorMessage(error, tr('personalityLab.timeline.error')),
            },
          }));
          return;
        }
      }
    } finally {
      timelineInFlight.current = false;
      if (timelineRevision.current === runRevision) setTimelineRunning(false);
    }
  }

  function clearResult() {
    resultRevision.current += 1;
    startChatIdempotencyKey.current = null;
    setResult(null);
    setResultScenarioFingerprint(null);
    setActionError(null);
  }

  function applyPreset(nextPresetId: PersonalityLabPresetId) {
    const preset = createPersonalityLabPreset(nextPresetId, subjectUserId);
    setSignal(preset.signal);
    setContext({ ...DEFAULT_PERSONALITY_LAB_CONTEXT, ...preset.context });
    clearResult();
  }

  function updateSignal(updater: (current: AffectiveLabSignal) => AffectiveLabSignal) {
    setSignal(updater);
    clearResult();
  }

  function updateEvidence(
    evidenceId: string,
    updater: (evidence: AffectiveLabEvidence) => AffectiveLabEvidence
  ) {
    updateSignal((current) => {
      if (current.kind !== 'observation_bundle') return current;
      return {
        ...current,
        observation_bundle: {
          ...current.observation_bundle,
          evidence: current.observation_bundle.evidence.map((evidence) =>
            evidence.evidence_id === evidenceId ? updater(evidence) : evidence
          ),
        },
      };
    });
  }

  function updateBooleanContext(key: BooleanContextKey, checked: boolean) {
    setContext((current) => ({ ...current, [key]: checked }));
    clearResult();
  }

  function updateNumericContext(key: NumericContextKey, value: number) {
    setContext((current) => ({ ...current, [key]: clampUnit(value) }));
    clearResult();
  }

  function request(feedbackTarget?: AffectiveLabFeedbackTarget): AffectiveLabRequest {
    return {
      ...buildPersonalityLabRequest(signal, context, feedbackTarget),
      ...(feedbackTarget && result?.simulation_id ? { simulation_id: result.simulation_id } : {}),
    };
  }

  async function preview(feedbackTarget?: AffectiveLabFeedbackTarget) {
    const previewRevision = resultRevision.current + 1;
    resultRevision.current = previewRevision;
    const requestedScenarioFingerprint = currentScenarioFingerprint;
    const previewRequest = request(feedbackTarget);
    setActionError(null);
    setResult(null);
    setResultScenarioFingerprint(null);
    try {
      const response = await simulate.trigger(previewRequest);
      if (resultRevision.current !== previewRevision) return;
      startChatIdempotencyKey.current = createStartChatIdempotencyKey();
      setResult(response);
      setResultScenarioFingerprint(requestedScenarioFingerprint);
      if (feedbackTarget && response.correction) {
        setCorrectedScenarios((current) => {
          const next = new Set(current);
          next.add(scenarioFingerprint);
          return next;
        });
      }
    } catch (error) {
      if (resultRevision.current !== previewRevision) return;
      setActionError(errorMessage(error, tr('personalityLab.error.preview')));
    }
  }

  async function correctInference() {
    if (!correctionTarget) return;
    await preview(correctionTarget);
  }

  async function openFormalChat() {
    if (!canStartFormalChat) return;
    setActionError(null);
    const idempotencyKey = startChatIdempotencyKey.current ?? createStartChatIdempotencyKey();
    startChatIdempotencyKey.current = idempotencyKey;
    try {
      const response = await startChat.trigger({
        ...request(),
        idempotency_key: idempotencyKey,
        simulation_id: result?.simulation_id ?? undefined,
      });
      if (response.formal_chat_started && response.conversation_id) {
        await conversations.mutate().catch(() => undefined);
        router.push(`/chat?conversation=${response.conversation_id}` as Href);
        return;
      }
      setResult(response);
      setActionError(response.reason || tr('personalityLab.error.start'));
    } catch (error) {
      setActionError(errorMessage(error, tr('personalityLab.error.start')));
    }
  }

  function commitObservationIntentStore(next: ObservationIntentStore, scope: string) {
    saveObservationIntentStore(scope, next, observationIntentStorage);
    if (shouldApplyObservationIntentSettlement(observationIntentScopeRef.current, scope)) {
      setObservationIntentStore(next);
    }
  }

  async function submitRuntimeObservation(mode: 'new' | 'continue') {
    if (!runtimeObservationText || !observationIntentScope || observationInFlight.current) return;
    const normalizedText = normalizeObservationIntentText(runtimeObservationText);
    if (!normalizedText) return;
    const now = new Date().toISOString();
    let pendingStore: ObservationIntentStore;
    if (mode === 'continue') {
      if (!observationIntent || observationIntent.normalizedText !== normalizedText) return;
      pendingStore = updateObservationIntent(observationIntentStore, 'submitting', now);
    } else {
      pendingStore = beginObservationIntent({
        idempotencyKey: createObservationIdempotencyKey(),
        now,
        scope: observationIntentScope,
        store: observationIntentStore,
        text: normalizedText,
      });
    }
    const pendingIntent = pendingStore.current;
    if (!pendingIntent) return;
    observationInFlight.current = true;
    commitObservationIntentStore(pendingStore, observationIntentScope);
    try {
      const response = await submitObservation.trigger({
        text: pendingIntent.normalizedText,
        idempotency_key: pendingIntent.idempotencyKey,
      });
      commitObservationIntentStore(
        updateObservationIntent(pendingStore, 'resolved', new Date().toISOString(), { response }),
        observationIntentScope
      );
      if (deliveredObservationConversationId(response)) {
        await conversations.mutate().catch(() => undefined);
      }
    } catch (error) {
      const status = observationFailureStatus(error);
      commitObservationIntentStore(
        updateObservationIntent(pendingStore, status, new Date().toISOString(), {
          error:
            status === 'processing'
              ? undefined
              : errorMessage(error, tr('personalityLab.error.observation')),
        }),
        observationIntentScope
      );
    } finally {
      observationInFlight.current = false;
    }
  }

  async function runSemanticRegressions() {
    setSemanticRegressionsRunning(true);
    setSemanticRegressionRuns({});
    for (const scenario of PERSONALITY_LAB_SEMANTIC_REGRESSIONS) {
      try {
        const response = await simulate.trigger({
          signal: {
            kind: 'user_utterance',
            user_utterance: {
              utterance_id: `semantic-regression-${scenario.id}`,
              text: scenario.utterance,
              origin: 'operator_simulation',
              channel: 'web',
              occurred_at: '2026-07-21T09:29:30Z',
              received_at: '2026-07-21T09:30:00Z',
            },
          },
          recent_turns: scenario.recentTurns,
          context: { ...DEFAULT_PERSONALITY_LAB_CONTEXT },
        });
        const review = reviewPersonalityLabSemanticRegression(
          scenario.expected,
          response,
          scenario.trigger
        );
        setSemanticRegressionRuns((current) => ({
          ...current,
          [scenario.id]: { response, review },
        }));
      } catch (error) {
        setSemanticRegressionRuns((current) => ({
          ...current,
          [scenario.id]: { error: errorMessage(error, tr('personalityLab.error.preview')) },
        }));
      }
    }
    setSemanticRegressionsRunning(false);
  }

  return (
    <Page title={tr('personalityLab.title')} description={tr('personalityLab.description')}>
      <Card className="border-primary/20 bg-primary/5">
        <CardContent className="gap-3 p-5 md:flex-row md:items-start md:justify-between">
          <View className="min-w-0 flex-1 gap-2">
            <View className="flex-row flex-wrap items-center gap-2">
              <Badge>
                <Text>{tr('personalityLab.phaseBadge')}</Text>
              </Badge>
              <Badge variant="outline">
                <Text>{tr('personalityLab.deterministicBadge')}</Text>
              </Badge>
            </View>
            <Text className="text-base font-semibold">{tr('personalityLab.boundary.title')}</Text>
            <Text className="text-muted-foreground max-w-4xl text-sm leading-5">
              {tr('personalityLab.boundary.description')}
            </Text>
          </View>
          <View className="bg-background/70 size-11 items-center justify-center rounded-lg">
            <Icon as={ShieldCheck} className="text-primary size-5" />
          </View>
        </CardContent>
      </Card>

      <MockTimelineExperience
        busy={busy}
        eventRuns={timelineEventRuns}
        onOpenConversation={(conversationId) =>
          router.push(`/chat?conversation=${conversationId}` as Href)
        }
        onReset={resetTimelineRun}
        onRun={runMockTimeline}
        onSelectPreset={selectTimelinePreset}
        preset={selectedTimelinePreset}
        running={timelineRunning}
        tr={tr}
        viewModel={timelineViewModel}
      />

      <Card className="border-dashed">
        <CardHeader>
          <View className="flex-row flex-wrap items-center gap-2">
            <Badge variant="outline">
              <Text>{tr('personalityLab.compatibility.badge')}</Text>
            </Badge>
          </View>
          <CardTitle>{tr('personalityLab.compatibility.title')}</CardTitle>
          <CardDescription>{tr('personalityLab.compatibility.description')}</CardDescription>
        </CardHeader>
      </Card>

      <SemanticRegressionCard
        runs={semanticRegressionRuns}
        running={semanticRegressionsRunning}
        onRun={runSemanticRegressions}
        tr={tr}
      />

      <View className="gap-5 xl:flex-row xl:items-start">
        <Card className="xl:w-[42%]">
          <CardHeader>
            <CardTitle>{tr('personalityLab.setup.title')}</CardTitle>
            <CardDescription>{tr('personalityLab.setup.description')}</CardDescription>
          </CardHeader>
          <CardContent className="gap-6">
            <View className="gap-3">
              <Text className="text-sm font-medium">{tr('personalityLab.presets.title')}</Text>
              <View className="flex-row flex-wrap gap-2">
                {PERSONALITY_LAB_PRESET_IDS.map((id) => (
                  <Button
                    key={id}
                    size="sm"
                    variant={activePresetId === id ? 'secondary' : 'outline'}
                    onPress={() => applyPreset(id)}
                    disabled={busy}>
                    <Text>{tr(`personalityLab.preset.${id}`)}</Text>
                  </Button>
                ))}
                {activePresetId === undefined ? (
                  <Badge variant="secondary">
                    <Text>{tr('personalityLab.preset.custom')}</Text>
                  </Badge>
                ) : null}
              </View>
            </View>

            <SignalEditor
              signal={signal}
              busy={busy}
              tr={tr}
              onSignalChange={updateSignal}
              onEvidenceChange={updateEvidence}
            />

            <View className="gap-3">
              <Text className="text-sm font-medium">{tr('personalityLab.context.title')}</Text>
              <SwitchRow
                checked={context.explicit_boundary}
                disabled={busy}
                label={tr('personalityLab.context.explicitBoundary')}
                onCheckedChange={(checked) => updateBooleanContext('explicit_boundary', checked)}
              />
              <SwitchRow
                checked={context.master_mute}
                disabled={busy}
                label={tr('personalityLab.context.masterMute')}
                onCheckedChange={(checked) => updateBooleanContext('master_mute', checked)}
              />
              <SwitchRow
                checked={context.active_real_turn}
                disabled={busy}
                label={tr('personalityLab.context.activeRealTurn')}
                onCheckedChange={(checked) => updateBooleanContext('active_real_turn', checked)}
              />
              <SwitchRow
                checked={context.episode_already_addressed}
                disabled={busy}
                label={tr('personalityLab.context.episodeAlreadyAddressed')}
                onCheckedChange={(checked) =>
                  updateBooleanContext('episode_already_addressed', checked)
                }
              />
              <SwitchRow
                checked={context.quiet_hours}
                disabled={busy}
                label={tr('personalityLab.context.quietHours')}
                onCheckedChange={(checked) => updateBooleanContext('quiet_hours', checked)}
              />
              <SwitchRow
                checked={context.user_awake}
                disabled={busy}
                label={tr('personalityLab.context.userAwake')}
                onCheckedChange={(checked) => updateBooleanContext('user_awake', checked)}
              />
              <SwitchRow
                checked={context.awake_evidence_fresh}
                disabled={busy}
                label={tr('personalityLab.context.awakeEvidenceFresh')}
                onCheckedChange={(checked) => updateBooleanContext('awake_evidence_fresh', checked)}
              />
              <SwitchRow
                checked={context.fresh_presence}
                disabled={busy}
                label={tr('personalityLab.context.freshPresence')}
                onCheckedChange={(checked) => updateBooleanContext('fresh_presence', checked)}
              />
              <SwitchRow
                checked={context.active_web_session}
                disabled={busy}
                label={tr('personalityLab.context.activeWebSession')}
                onCheckedChange={(checked) => updateBooleanContext('active_web_session', checked)}
              />
            </View>

            <View className="gap-5">
              <LevelControl
                label={tr('personalityLab.context.interruptionRisk')}
                value={context.interruption_risk}
                onChange={(value) => updateNumericContext('interruption_risk', value)}
                disabled={busy}
              />
              <LevelControl
                label={tr('personalityLab.context.relationshipFit')}
                value={context.relationship_fit}
                onChange={(value) => updateNumericContext('relationship_fit', value)}
                disabled={busy}
              />
              <LevelControl
                label={tr('personalityLab.context.modalityCost')}
                value={context.modality_cost}
                onChange={(value) => updateNumericContext('modality_cost', value)}
                disabled={busy}
              />
            </View>

            <Button
              onPress={() => preview()}
              disabled={!canPreview || busy || scenarioWasCorrected}>
              <Icon as={Sparkles} className="size-4" />
              <Text>
                {simulate.isMutating
                  ? tr('personalityLab.action.previewing')
                  : tr('personalityLab.action.preview')}
              </Text>
            </Button>

            <Separator />

            <View className="border-primary/30 bg-primary/5 gap-3 rounded-xl border p-4">
              <View className="flex-row flex-wrap gap-2">
                <Badge>
                  <Text>{tr('personalityLab.observation.runtimeBadge')}</Text>
                </Badge>
                <Badge variant="outline">
                  <Text>{tr('personalityLab.observation.provenanceBadge')}</Text>
                </Badge>
              </View>
              <View className="gap-1">
                <Text className="font-semibold">{tr('personalityLab.observation.title')}</Text>
                <Text className="text-muted-foreground text-xs leading-4">
                  {tr('personalityLab.observation.description')}
                </Text>
              </View>
              {!runtimeObservationText ? (
                <Text className="text-muted-foreground text-xs leading-4">
                  {tr('personalityLab.observation.textRequired')}
                </Text>
              ) : null}
              <ObservationIntentActions
                busy={busy}
                hasText={Boolean(runtimeObservationText)}
                intent={observationIntent}
                state={observationIntentState}
                onContinue={() => submitRuntimeObservation('continue')}
                onNew={() => submitRuntimeObservation('new')}
                tr={tr}
              />
              <Text className="text-muted-foreground text-xs leading-4">
                {tr('personalityLab.observation.contextBoundary')}
              </Text>
            </View>
          </CardContent>
        </Card>

        <View className="min-w-0 flex-1 gap-5">
          <RuntimeObservationReceipt
            error={observationError}
            intent={observationReceiptIntent}
            intentState={observationIntentState}
            loading={observationIntentState === 'submitting'}
            previous={Boolean(
              observationReceiptIntent && observationReceiptIntent !== observationIntent
            )}
            response={observationResult}
            onOpenConversation={(conversationId) =>
              router.push(`/chat?conversation=${conversationId}` as Href)
            }
            tr={tr}
          />

          <Card>
            <CardHeader>
              <CardTitle>{tr('personalityLab.stage.title')}</CardTitle>
              <CardDescription>{tr('personalityLab.stage.description')}</CardDescription>
            </CardHeader>
            <CardContent className="gap-5">
              <View className="bg-muted/40 min-h-52 justify-center rounded-xl p-4 md:p-6">
                {!result && !simulate.isMutating && !actionError ? <StageEmpty tr={tr} /> : null}
                {simulate.isMutating ? (
                  <View className="items-center gap-3">
                    <View className="bg-primary/10 size-11 items-center justify-center rounded-full">
                      <Icon as={Brain} className="text-primary size-5" />
                    </View>
                    <Text className="text-muted-foreground text-center text-sm">
                      {tr('personalityLab.stage.deliberating')}
                    </Text>
                  </View>
                ) : null}
                {result && opening ? (
                  <View className="items-start gap-2">
                    <View className="flex-row items-center gap-2">
                      <View className="bg-primary size-8 items-center justify-center rounded-full">
                        <Icon as={Sparkles} className="text-primary-foreground size-4" />
                      </View>
                      <Text className="text-sm font-semibold">Alia</Text>
                    </View>
                    <View className="bg-background border-border max-w-2xl rounded-2xl rounded-tl-sm border p-4">
                      <Text className="text-base leading-6">{opening}</Text>
                    </View>
                    <Text className="text-muted-foreground text-xs">
                      {tr('personalityLab.stage.previewOnly')}
                    </Text>
                  </View>
                ) : null}
                {result && unspokenPreviewKind === 'nonverbal' ? (
                  <NonverbalPreview result={result} tr={tr} />
                ) : null}
                {result && unspokenPreviewKind === 'restrained' ? (
                  <RestrainedPreview result={result} tr={tr} />
                ) : null}
                {result && unspokenPreviewKind === 'blocked' ? (
                  <BlockedPreview result={result} tr={tr} />
                ) : null}
                {actionError ? (
                  <View className="items-center gap-2">
                    <Icon as={CircleAlert} className="text-destructive size-5" />
                    <Text className="text-destructive text-center text-sm leading-5">
                      {actionError}
                    </Text>
                  </View>
                ) : null}
              </View>

              {result ? (
                <View className="gap-3">
                  <View className="flex-row flex-wrap gap-2">
                    <Badge variant="outline">
                      <Text>{result.delivery}</Text>
                    </Badge>
                    <Badge variant={opening ? 'secondary' : 'outline'}>
                      <Text>{result.reason}</Text>
                    </Badge>
                  </View>
                  <Text className="text-muted-foreground text-xs leading-4">
                    {formatText(tr('personalityLab.stage.clock'), { clock: result.clock })}
                  </Text>
                </View>
              ) : null}

              <View className="gap-2 md:flex-row">
                <Button
                  variant="outline"
                  className="flex-1"
                  onPress={correctInference}
                  disabled={!canCorrectInference || busy}>
                  <Icon as={RotateCcw} className="size-4" />
                  <Text>{tr('personalityLab.action.wrongInference')}</Text>
                </Button>
                <Button
                  className="flex-1"
                  onPress={openFormalChat}
                  disabled={!canStartFormalChat || busy}>
                  <Icon as={MessageCircle} className="size-4" />
                  <Text>
                    {startChat.isMutating
                      ? tr('personalityLab.action.starting')
                      : tr('personalityLab.action.startChat')}
                  </Text>
                  <Icon as={ArrowRight} className="size-4" />
                </Button>
              </View>

              <Text className="text-muted-foreground text-xs leading-4">
                {tr('personalityLab.formalChat.note')}
              </Text>
            </CardContent>
          </Card>

          {result ? <ReviewTrace result={result} tr={tr} /> : null}
        </View>
      </View>
    </Page>
  );
}

function MockTimelineExperience({
  busy,
  eventRuns,
  onOpenConversation,
  onReset,
  onRun,
  onSelectPreset,
  preset,
  running,
  tr,
  viewModel,
}: {
  busy: boolean;
  eventRuns: Record<string, TimelineEventRun>;
  onOpenConversation: (conversationId: string) => void;
  onReset: () => void;
  onRun: () => void;
  onSelectPreset: (id: MockTimelinePresetId) => void;
  preset: MockTimelinePreset;
  running: boolean;
  tr: Translation;
  viewModel: MockTimelineViewModel;
}) {
  const responses = viewModel.events
    .map(({ event }) => eventRuns[event.id]?.response)
    .filter((response): response is CognitionTimelineResponse => Boolean(response));
  const latestResponse = responses.at(-1) ?? null;
  const latestDecisionDetail = useInitiativeDecision(latestResponse?.decision?.id);
  const voiceDelivery = cognitionVoiceDeliveryView(latestResponse, latestDecisionDetail.data);
  const completedDelivery =
    [...responses].reverse().find((response) => response.delivery?.status === 'completed')
      ?.delivery ?? null;
  const generation = timelineGenerationDetails(latestResponse);
  const complete = preset.events.every((event) => eventRuns[event.id]?.status === 'completed');
  const failed = preset.events.some((event) => eventRuns[event.id]?.status === 'failed');
  const actualDecision = latestResponse?.decision ?? null;
  const socialCheckInDecision = actualDecision?.reason_code === 'selected:social_check_in';
  const socialCheckInDialogueActMismatch =
    socialCheckInDecision &&
    generation.status === 'invalid_output' &&
    generation.failureCode === 'dialogue_act_mismatch';
  const held =
    actualDecision?.outcome === 'blocked'
      ? actualDecision.reason_code
      : timelineExplanationText(viewModel.held, tr);
  const whySilent =
    actualDecision?.outcome === 'silent'
      ? actualDecision.reason_code
      : generation.status && generation.status !== 'generated'
        ? `generation:${generation.status}`
      : timelineExplanationText(viewModel.silent, tr);

  return (
    <Card className="border-primary/30 overflow-hidden">
      <CardHeader className="bg-primary/5">
        <View className="flex-row flex-wrap items-center gap-2">
          <Badge>
            <Text>{tr('personalityLab.timeline.badge')}</Text>
          </Badge>
          <Badge variant="outline">
            <Text>{tr('personalityLab.timeline.explicitRunBadge')}</Text>
          </Badge>
        </View>
        <CardTitle>{tr('personalityLab.timeline.title')}</CardTitle>
        <CardDescription>{tr('personalityLab.timeline.description')}</CardDescription>
      </CardHeader>
      <CardContent className="gap-6 p-4 md:p-6">
        <View className="gap-3">
          <Text className="text-sm font-medium">{tr('personalityLab.timeline.presets')}</Text>
          <View className="flex-row flex-wrap gap-2">
            {MOCK_TIMELINE_PRESET_IDS.map((id) => (
              <Button
                key={id}
                size="sm"
                variant={preset.id === id ? 'secondary' : 'outline'}
                onPress={() => onSelectPreset(id)}
                disabled={busy}>
                <Text>{tr(`personalityLab.timeline.preset.${id}`)}</Text>
              </Button>
            ))}
          </View>
          <Text className="text-muted-foreground text-sm leading-5">
            {tr(`personalityLab.timeline.preset.${preset.id}.description`)}
          </Text>
        </View>

        <View className="gap-5 xl:flex-row xl:items-start">
          <View className="min-w-0 flex-1 gap-3">
            <Text className="text-sm font-medium">{tr('personalityLab.timeline.events')}</Text>
            {viewModel.events.map(({ event }) => {
              const run = eventRuns[event.id];
              return (
                <View key={event.id} className="border-border gap-3 rounded-xl border p-4">
                  <View className="flex-row flex-wrap items-center gap-2">
                    <Badge variant={event.kind === 'evidence' ? 'secondary' : 'outline'}>
                      <Text>{tr(`personalityLab.timeline.kind.${event.kind}`)}</Text>
                    </Badge>
                    <Badge variant="outline">
                      <Text>{timelineRelativeTimeText(event.relativeTimeSeconds, tr)}</Text>
                    </Badge>
                    <Badge
                      variant={
                        run?.status === 'failed'
                          ? 'destructive'
                          : run?.status === 'completed'
                            ? 'secondary'
                            : 'outline'
                      }>
                      <Text>
                        {tr(`personalityLab.timeline.status.${run?.status ?? 'pending'}`)}
                      </Text>
                    </Badge>
                  </View>
                  <View className="gap-1">
                    <Text className="font-medium">
                      {tr(`personalityLab.timeline.event.${event.id}`)}
                    </Text>
                    <Text className="text-muted-foreground text-xs leading-4">
                      {tr(`personalityLab.timeline.source.${event.source}`)} ·{' '}
                      {tr(`personalityLab.timeline.addressee.${event.addressee}`)}
                    </Text>
                  </View>
                  <View className="bg-muted/40 gap-2 rounded-lg p-3">
                    <MetricRow
                      label={tr('personalityLab.timeline.activeRealTurn')}
                      value={tr(event.activeRealTurn ? 'common.yes' : 'common.no')}
                    />
                    <MetricRow
                      label={tr('personalityLab.timeline.presence')}
                      value={tr(`personalityLab.timeline.presence.${event.presence}`)}
                    />
                    <MetricRow
                      label={tr('personalityLab.timeline.reachability')}
                      value={tr(`personalityLab.timeline.reachability.${event.reachability}`)}
                    />
                    <MetricRow
                      label={tr('personalityLab.timeline.payloadKind')}
                      value={
                        event.kind === 'evidence'
                          ? event.evidence.observation.kind
                          : event.opportunity.kind
                      }
                    />
                    {run ? (
                      <MetricRow
                        label={tr('personalityLab.timeline.requestReference')}
                        value={maskedTimelineRequestReference(run.idempotencyKey)}
                      />
                    ) : null}
                    {run?.response ? (
                      <>
                        <MetricRow
                          label={tr('personalityLab.timeline.decision')}
                          value={timelineDecisionText(run.response, tr)}
                        />
                        <MetricRow
                          label={tr('personalityLab.timeline.delivery')}
                          value={run.response.delivery_status}
                        />
                      </>
                    ) : null}
                  </View>
                  {run?.error ? (
                    <Text className="text-destructive text-xs leading-4">{run.error}</Text>
                  ) : null}
                </View>
              );
            })}
          </View>

          <View className="min-w-0 flex-1 gap-4">
            <View className="bg-muted/40 gap-3 rounded-xl p-4">
              <Text className="font-semibold">{tr('personalityLab.timeline.explanation')}</Text>
              <MetricRow label={tr('personalityLab.timeline.held')} value={held} />
              <MetricRow label={tr('personalityLab.timeline.whySilent')} value={whySilent} />
              <MetricRow
                label={tr('personalityLab.timeline.whyNow')}
                value={timelineExplanationText(viewModel.whyNow, tr)}
              />
              <MetricRow
                label={tr('personalityLab.timeline.reactive')}
                value={timelineExplanationText(viewModel.reactive, tr)}
              />
              <Separator />
              <MetricRow
                label={tr('personalityLab.timeline.decision')}
                value={timelineDecisionText(latestResponse, tr)}
              />
              {socialCheckInDecision ? (
                <MetricRow
                  label={tr('personalityLab.timeline.decisionSemantics')}
                  value={tr('personalityLab.timeline.decisionSemantics.socialCheckIn')}
                />
              ) : null}
              <MetricRow
                label={tr('personalityLab.timeline.delivery')}
                value={latestResponse?.delivery_status ?? '—'}
              />
              {generation.status ? (
                <MetricRow
                  label={tr('personalityLab.timeline.generationStatus')}
                  value={generation.status}
                />
              ) : null}
              {generation.failureCode ? (
                <MetricRow
                  label={tr('personalityLab.timeline.generationFailure')}
                  value={generation.failureCode}
                />
              ) : null}
              {socialCheckInDialogueActMismatch ? (
                <MetricRow
                  label={tr('personalityLab.timeline.generationFailureExplanation')}
                  value={tr(
                    'personalityLab.timeline.generationFailureExplanation.dialogueActMismatch.socialCheckIn'
                  )}
                />
              ) : null}
              {generation.provider ? (
                <MetricRow
                  label={tr('personalityLab.timeline.generationProvider')}
                  value={generation.provider}
                />
              ) : null}
              {generation.model ? (
                <MetricRow
                  label={tr('personalityLab.timeline.generationModel')}
                  value={generation.model}
                />
              ) : null}
              {generation.utterance ? (
                <MetricRow
                  label={tr('personalityLab.timeline.generatedOpening')}
                  value={generation.utterance}
                />
              ) : null}
              {generation.groundingRefs.length > 0 ? (
                <MetricRow
                  label={tr('personalityLab.timeline.groundingRefs')}
                  value={generation.groundingRefs.join(', ')}
                />
              ) : null}
            </View>

            <DeliveryReceiptRows
              web={
                latestResponse?.delivery_status === 'web_chat_persisted' &&
                latestResponse.delivery?.status === 'completed'
                  ? 'completed'
                  : latestResponse?.delivery_status === 'web_chat_persisted'
                    ? 'untrusted'
                    : 'not_delivered'
              }
              voice={voiceDelivery}
            />

            <View className="gap-2 md:flex-row">
              <Button className="flex-1" onPress={onRun} disabled={busy}>
                <Icon as={Sparkles} className="size-4" />
                <Text>
                  {running
                    ? tr('personalityLab.timeline.running')
                    : failed
                      ? tr('personalityLab.timeline.continue')
                      : complete
                        ? tr('personalityLab.timeline.replay')
                        : tr('personalityLab.timeline.run')}
                </Text>
              </Button>
              <Button variant="outline" onPress={onReset} disabled={busy}>
                <Icon as={RotateCcw} className="size-4" />
                <Text>{tr('personalityLab.timeline.newRun')}</Text>
              </Button>
            </View>
            <Text className="text-muted-foreground text-xs leading-4">
              {tr('personalityLab.timeline.noAutomaticPost')}
            </Text>
            {completedDelivery?.conversation_id ? (
              <Button
                variant="outline"
                onPress={() => onOpenConversation(completedDelivery.conversation_id)}>
                <Icon as={MessageCircle} className="size-4" />
                <Text>{tr('personalityLab.action.openDeliveredConversation')}</Text>
                <Icon as={ArrowRight} className="size-4" />
              </Button>
            ) : null}
          </View>
        </View>
      </CardContent>
    </Card>
  );
}

function ObservationIntentActions({
  busy,
  hasText,
  intent,
  onContinue,
  onNew,
  state,
  tr,
}: {
  busy: boolean;
  hasText: boolean;
  intent: ObservationSubmissionIntent | null;
  onContinue: () => void;
  onNew: () => void;
  state: ObservationIntentViewState;
  tr: Translation;
}) {
  const actions = deriveObservationIntentActions(intent, state);
  const newLabel =
    actions.newAction === 'abandon_conflict'
      ? tr('personalityLab.action.abandonAndNewObservation')
      : actions.newAction === 'same_text_new'
        ? tr('personalityLab.action.sameTextNewObservation')
        : tr('personalityLab.action.submitNewObservation');
  return (
    <View className="gap-2">
      {intent ? (
        <View className="flex-row flex-wrap items-center gap-2">
          <Badge variant="outline">
            <Text>{tr(`personalityLab.observation.intent.${state}`)}</Text>
          </Badge>
          <Text className="text-muted-foreground text-xs" selectable>
            {maskedObservationRequestReference(intent.idempotencyKey)}
          </Text>
        </View>
      ) : null}
      {actions.canContinue ? (
        <Button variant="outline" onPress={onContinue} disabled={!hasText || busy}>
          <Icon as={RotateCcw} className="size-4" />
          <Text>{tr('personalityLab.action.continueObservation')}</Text>
        </Button>
      ) : null}
      {actions.canCreateNew ? (
        <Button onPress={onNew} disabled={!hasText || busy}>
          <Icon as={Radio} className="size-4" />
          <Text>{newLabel}</Text>
        </Button>
      ) : null}
      {state === 'submitting' ? (
        <Button disabled>
          <Icon as={Radio} className="size-4" />
          <Text>{tr('personalityLab.action.submittingObservation')}</Text>
        </Button>
      ) : null}
      {state === 'draft_changed' ? (
        <Text className="text-muted-foreground text-xs leading-4">
          {tr('personalityLab.observation.draftChanged')}
        </Text>
      ) : null}
    </View>
  );
}

function RuntimeObservationReceipt({
  error,
  intent,
  intentState,
  loading,
  onOpenConversation,
  previous,
  response,
  tr,
}: {
  error: string | null;
  intent: ObservationSubmissionIntent | null;
  intentState: ObservationIntentViewState;
  loading: boolean;
  onOpenConversation: (conversationId: string) => void;
  previous: boolean;
  response: CognitionObservationResponse | null;
  tr: Translation;
}) {
  const receiptView = deriveObservationReceiptView(response);
  const decisionDetail = useInitiativeDecision(response?.decision?.id);
  const voiceDelivery = cognitionVoiceDeliveryView(response, decisionDetail.data);
  const conversationId = receiptView.conversationId;
  const requestReference = intent
    ? maskedObservationRequestReference(intent.idempotencyKey)
    : null;
  const processing = loading || intentState === 'processing';
  const concreteAffects =
    response?.event.semantic_inference?.claims
      .filter(
        (claim) =>
          claim.subject === 'current_user' &&
          claim.polarity === 'affirmed' &&
          claim.final_confidence > 0
      )
      .map((claim) => `${claim.label} C=${claim.final_confidence.toFixed(3)}`) ?? [];
  return (
    <Card className="border-primary/20">
      <CardHeader>
        <View className="flex-row flex-wrap gap-2">
          <Badge variant="outline">
            <Text>{tr('personalityLab.observation.provenanceBadge')}</Text>
          </Badge>
          <Badge variant="outline">
            <Text>{tr('personalityLab.observation.triggerBadge')}</Text>
          </Badge>
        </View>
        <CardTitle>{tr('personalityLab.observation.receiptTitle')}</CardTitle>
        <CardDescription>{tr('personalityLab.observation.receiptDescription')}</CardDescription>
      </CardHeader>
      <CardContent className="gap-4">
        {processing ? (
          <View className="bg-muted/40 items-center gap-3 rounded-lg p-5">
            <Icon as={Brain} className="text-primary size-5" />
            <Text className="text-muted-foreground text-center text-sm">
              {tr('personalityLab.observation.processing')}
            </Text>
          </View>
        ) : null}
        {!processing && !response && !error ? (
          <Text className="text-muted-foreground text-sm leading-5">
            {tr('personalityLab.observation.empty')}
          </Text>
        ) : null}
        {error ? (
          <View className="border-destructive/40 gap-2 rounded-lg border p-4">
            <View className="flex-row items-center gap-2">
              <Icon as={CircleAlert} className="text-destructive size-4" />
              <Text className="text-destructive text-sm font-medium">
                {tr('personalityLab.observation.failed')}
              </Text>
            </View>
            <Text className="text-destructive text-xs leading-4">{error}</Text>
          </View>
        ) : null}
        {response ? (
          <View className="gap-4">
            <View className="flex-row flex-wrap gap-2">
              <Badge variant={receiptView.trusted ? 'secondary' : 'destructive'}>
                <Text>{tr(`personalityLab.observation.receipt.${receiptView.kind}`)}</Text>
              </Badge>
              <Badge variant="outline">
                <Text>
                  {tr(
                    response.reused
                      ? 'personalityLab.observation.replayObservation'
                      : 'personalityLab.observation.newObservation'
                  )}
                </Text>
              </Badge>
              {previous ? (
                <Badge variant="outline">
                  <Text>{tr('personalityLab.observation.previousReceipt')}</Text>
                </Badge>
              ) : null}
            </View>
            <View className="bg-muted/40 gap-2 rounded-lg p-3">
              <MetricRow
                label={tr('personalityLab.observation.requestReference')}
                value={requestReference ?? '—'}
              />
              <MetricRow
                label={tr('personalityLab.observation.eventSequence')}
                value={String(response.event_sequence)}
              />
              <MetricRow
                label={tr('personalityLab.observation.provenance')}
                value={response.observation_provenance}
              />
              <MetricRow
                label={tr('personalityLab.observation.deliveryTrigger')}
                value={response.delivery_trigger}
              />
              <MetricRow
                label={tr('personalityLab.observation.decision')}
                value={response.decision?.action ?? tr('personalityLab.observation.noDecision')}
              />
              <MetricRow
                label={tr('personalityLab.observation.affect')}
                value={concreteAffects.join(', ') || '—'}
              />
              {receiptView.trusted && receiptView.decisionId ? (
                <MetricRow
                  label={tr('personalityLab.observation.decisionId')}
                  value={receiptView.decisionId}
                />
              ) : null}
              {receiptView.kind === 'suppressed' && receiptView.repetition?.trusted ? (
                <>
                  <MetricRow
                    label={tr('personalityLab.observation.priorEvent')}
                    value={String(receiptView.repetition.matchedSourceEventSequence)}
                  />
                  <MetricRow
                    label={tr('personalityLab.observation.priorDelivery')}
                    value={receiptView.repetition.matchedDeliveryId ?? '—'}
                  />
                  <MetricRow
                    label={tr('personalityLab.observation.priorMessage')}
                    value={receiptView.repetition.matchedMessageId ?? '—'}
                  />
                  <MetricRow
                    label={tr('personalityLab.observation.repetitionAge')}
                    value={`${receiptView.repetition.ageSeconds ?? 0}s / ${receiptView.repetition.windowSeconds ?? 0}s`}
                  />
                </>
              ) : null}
              {response.delivery && conversationId && receiptView.trusted ? (
                <>
                  <MetricRow
                    label={tr('personalityLab.observation.conversationId')}
                    value={response.delivery.conversation_id}
                  />
                  <MetricRow
                    label={tr('personalityLab.observation.messageId')}
                    value={receiptView.messageId ?? '—'}
                  />
                  <MetricRow
                    label={tr('personalityLab.observation.deliveryId')}
                    value={receiptView.deliveryId ?? '—'}
                  />
                </>
              ) : null}
            </View>
            <DeliveryReceiptRows
              web={
                receiptView.kind === 'delivered'
                  ? 'completed'
                  : receiptView.kind === 'untrusted'
                    ? 'untrusted'
                    : 'not_delivered'
              }
              voice={voiceDelivery}
            />
            <Text className="text-muted-foreground text-xs leading-4">
              {tr(`personalityLab.observation.receiptDescription.${receiptView.kind}`)}
            </Text>
            {conversationId ? (
              <Button variant="outline" onPress={() => onOpenConversation(conversationId)}>
                <Icon as={MessageCircle} className="size-4" />
                <Text>{tr('personalityLab.action.openDeliveredConversation')}</Text>
                <Icon as={ArrowRight} className="size-4" />
              </Button>
            ) : null}
          </View>
        ) : null}
      </CardContent>
    </Card>
  );
}

function SemanticRegressionCard({
  onRun,
  running,
  runs,
  tr,
}: {
  onRun: () => void;
  running: boolean;
  runs: Record<string, SemanticRegressionRun>;
  tr: Translation;
}) {
  const { completed, semanticPassed, triggerCompleted, triggerPassed, triggerTotal } =
    summarizePersonalityLabSemanticRegressionRuns(PERSONALITY_LAB_SEMANTIC_REGRESSIONS, runs);
  return (
    <Card>
      <CardHeader className="gap-3 md:flex-row md:items-start md:justify-between">
        <View className="min-w-0 flex-1 gap-1">
          <CardTitle>{tr('personalityLab.semanticRegression.title')}</CardTitle>
          <CardDescription>{tr('personalityLab.semanticRegression.description')}</CardDescription>
        </View>
        <Button onPress={onRun} disabled={running}>
          <Icon as={Brain} className="size-4" />
          <Text>
            {running
              ? `${tr('personalityLab.semanticRegression.running')} ${completed}/14`
              : tr('personalityLab.semanticRegression.runAll')}
          </Text>
        </Button>
      </CardHeader>
      <CardContent className="gap-3">
        {completed ? (
          <View className="flex-row flex-wrap gap-2">
            <Badge
              variant={semanticPassed === completed && completed === 14 ? 'secondary' : 'outline'}>
              <Text>{`${tr('personalityLab.semanticRegression.semanticContract')} ${semanticPassed}/${completed} ${tr('personalityLab.semanticRegression.passed')}`}</Text>
            </Badge>
            <Badge
              variant={
                triggerPassed === triggerCompleted && triggerCompleted === triggerTotal
                  ? 'secondary'
                  : 'outline'
              }>
              <Text>{`${tr('personalityLab.semanticRegression.triggerContract')} ${triggerPassed}/${triggerCompleted} ${tr('personalityLab.semanticRegression.passed')}`}</Text>
            </Badge>
          </View>
        ) : null}
        <View className="gap-2 md:flex-row md:flex-wrap">
          {PERSONALITY_LAB_SEMANTIC_REGRESSIONS.map((scenario) => {
            const run = runs[scenario.id];
            const inference = run?.response?.semantic_inference;
            return (
              <View
                key={scenario.id}
                className="border-border gap-2 rounded-lg border p-3 md:w-[49%]">
                <View className="flex-row flex-wrap items-center gap-2">
                  <Text className="mr-auto text-sm font-medium">{scenario.title}</Text>
                  {run?.review ? (
                    <Badge variant={run.review.semantic.pass ? 'secondary' : 'destructive'}>
                      <Text>{`${tr('personalityLab.semanticRegression.semanticContract')} ${run.review.semantic.pass ? 'PASS' : 'FAIL'}`}</Text>
                    </Badge>
                  ) : null}
                  {run?.review?.trigger ? (
                    <Badge variant={run.review.trigger.pass ? 'secondary' : 'destructive'}>
                      <Text>{`${tr('personalityLab.semanticRegression.triggerContract')} ${run.review.trigger.pass ? 'PASS' : 'FAIL'}`}</Text>
                    </Badge>
                  ) : null}
                  {run?.error ? (
                    <Badge variant="destructive">
                      <Text>ERROR</Text>
                    </Badge>
                  ) : null}
                </View>
                <Text className="text-muted-foreground text-xs leading-4">
                  {scenario.utterance}
                </Text>
                {scenario.recentTurns?.length ? (
                  <Text className="text-muted-foreground text-xs leading-4">
                    {scenario.recentTurns.map((turn) => `${turn.role}: ${turn.text}`).join(' · ')}
                  </Text>
                ) : null}
                <MetricRow
                  label={tr('personalityLab.semanticRegression.expected')}
                  value={formatSemanticExpectation(scenario.expected, scenario.trigger)}
                />
                <MetricRow
                  label={tr('personalityLab.semanticRegression.actual')}
                  value={
                    inference
                      ? `${inference.status} · ${inference.subject} · ${inference.speech_act} · ${
                          inference.claims
                            .map(
                              (claim) => `${claim.label}:${formatDecimal(claim.final_confidence)}`
                            )
                            .join(', ') || 'no claims'
                        }`
                      : (run?.error ?? '—')
                  }
                />
                {run?.review && !run.review.semantic.pass ? (
                  <Text className="text-destructive text-xs">
                    {`${tr('personalityLab.semanticRegression.semanticContract')}: ${run.review.semantic.checks.join(' · ')}`}
                  </Text>
                ) : null}
                {run?.review?.semantic.warnings.length ? (
                  <View className="bg-muted/40 gap-1 rounded-md p-2">
                    <Text className="text-xs font-medium">
                      {tr('personalityLab.semanticRegression.warning')}
                    </Text>
                    <Text className="text-muted-foreground text-xs leading-4">
                      {`${tr('personalityLab.semanticRegression.lowConfidenceSecondary')}: ${run.review.semantic.warnings.join(' · ')}`}
                    </Text>
                  </View>
                ) : null}
                {run?.review?.trigger && !run.review.trigger.pass ? (
                  <Text className="text-destructive text-xs">
                    {`${tr('personalityLab.semanticRegression.triggerContract')}: ${run.review.trigger.checks.join(' · ')}`}
                  </Text>
                ) : null}
              </View>
            );
          })}
        </View>
      </CardContent>
    </Card>
  );
}

function formatSemanticExpectation(
  expected: (typeof PERSONALITY_LAB_SEMANTIC_REGRESSIONS)[number]['expected'],
  trigger: (typeof PERSONALITY_LAB_SEMANTIC_REGRESSIONS)[number]['trigger']
) {
  return [
    `subject=${expected.subjects.join('|')}`,
    expected.speechActs?.length ? `act=${expected.speechActs.join('|')}` : null,
    expected.requiredLabels?.length ? `include=${expected.requiredLabels.join('|')}` : null,
    expected.forbiddenLabels?.length ? `exclude=${expected.forbiddenLabels.join('|')}` : null,
    expected.noUserAffect ? 'no current-user affect' : null,
    `mixed=${expected.mixed === true}`,
    trigger
      ? `trigger=${trigger.requiredLabels.join('|')}@C>=${formatDecimal(trigger.minimumFinalConfidence)} + Thought + spoken + Chat gate`
      : null,
  ]
    .filter(Boolean)
    .join(' · ');
}

function SignalEditor({
  busy,
  onEvidenceChange,
  onSignalChange,
  signal,
  tr,
}: {
  busy: boolean;
  onEvidenceChange: (
    evidenceId: string,
    updater: (evidence: AffectiveLabEvidence) => AffectiveLabEvidence
  ) => void;
  onSignalChange: (updater: (current: AffectiveLabSignal) => AffectiveLabSignal) => void;
  signal: AffectiveLabSignal;
  tr: Translation;
}) {
  if (signal.kind === 'user_utterance') {
    const utterance = signal.user_utterance;
    return (
      <View className="gap-3">
        <View className="gap-1">
          <Text className="text-sm font-medium">
            {tr('personalityLab.signal.userUtteranceTitle')}
          </Text>
          <Text className="text-muted-foreground text-xs leading-4">
            {tr('personalityLab.signal.userUtteranceDescription')}
          </Text>
        </View>
        <Textarea
          value={utterance.text}
          onChangeText={(text) =>
            onSignalChange((current) =>
              current.kind === 'user_utterance'
                ? {
                    ...current,
                    user_utterance: { ...current.user_utterance, text },
                  }
                : current
            )
          }
          editable={!busy}
          placeholder={tr('personalityLab.signal.userUtterancePlaceholder')}
          numberOfLines={4}
          maxLength={4000}
        />
        <View className="bg-muted/40 gap-2 rounded-lg p-3">
          <View className="flex-row flex-wrap gap-2">
            <Badge variant="outline">
              <Text>user_utterance</Text>
            </Badge>
            <Badge variant="secondary">
              <Text>{utterance.origin}</Text>
            </Badge>
          </View>
          <MetricRow label={tr('personalityLab.meta.channel')} value={utterance.channel} />
          <MetricRow label={tr('personalityLab.meta.occurredAt')} value={utterance.occurred_at} />
          <MetricRow label={tr('personalityLab.meta.receivedAt')} value={utterance.received_at} />
        </View>
        <SimulationNotice tr={tr} />
      </View>
    );
  }

  if (signal.kind === 'observation_bundle') {
    const bundle = signal.observation_bundle;
    const audioScenario = detectPersonalityLabAudioScenario(signal);
    const hasAudio = bundle.evidence.some((evidence) => evidence.kind === 'audio_observation');
    return (
      <View className="gap-4">
        <View className="gap-1">
          <Text className="text-sm font-medium">
            {tr('personalityLab.signal.observationBundleTitle')}
          </Text>
          <Text className="text-muted-foreground text-xs leading-4">
            {tr('personalityLab.signal.observationBundleDescription')}
          </Text>
        </View>
        <View className="bg-muted/40 gap-2 rounded-lg p-3">
          <View className="flex-row flex-wrap gap-2">
            <Badge variant="outline">
              <Text>observation_bundle</Text>
            </Badge>
            <Badge variant="secondary">
              <Text>{bundle.origin}</Text>
            </Badge>
          </View>
          <MetricRow label={tr('personalityLab.meta.bundleId')} value={bundle.bundle_id} />
          <MetricRow label={tr('personalityLab.meta.subject')} value={bundle.subject_user_id} />
          <MetricRow label={tr('personalityLab.meta.evaluatedAt')} value={bundle.evaluated_at} />
        </View>
        <SimulationNotice tr={tr} />
        {hasAudio ? (
          <View className="border-border gap-2 rounded-xl border p-3">
            <Text className="text-sm font-medium">{tr('personalityLab.audioScenario.title')}</Text>
            <Text className="text-muted-foreground text-xs leading-4">
              {tr('personalityLab.audioScenario.description')}
            </Text>
            <View className="flex-row flex-wrap gap-2">
              {PERSONALITY_LAB_AUDIO_SCENARIO_IDS.map((id) => (
                <Button
                  key={id}
                  size="sm"
                  variant={audioScenario === id ? 'secondary' : 'outline'}
                  onPress={() =>
                    onSignalChange((current) => applyPersonalityLabAudioScenario(current, id))
                  }
                  disabled={busy}>
                  <Text>{tr(`personalityLab.audioScenario.${id}`)}</Text>
                </Button>
              ))}
            </View>
          </View>
        ) : null}
        {bundle.evidence.map((evidence) => (
          <EvidenceEditor
            key={evidence.evidence_id}
            busy={busy}
            evidence={evidence}
            onChange={(updater) => onEvidenceChange(evidence.evidence_id, updater)}
            tr={tr}
          />
        ))}
      </View>
    );
  }

  return (
    <View className="gap-2">
      <Text className="text-sm font-medium">{tr('personalityLab.signal.legacyTitle')}</Text>
      <Text className="text-muted-foreground text-xs leading-4">
        {tr('personalityLab.signal.legacyDescription')}
      </Text>
      <Badge variant="outline">
        <Text>{signal.kind}</Text>
      </Badge>
    </View>
  );
}

function SimulationNotice({ tr }: { tr: Translation }) {
  return (
    <View className="border-primary/20 bg-primary/5 gap-1 rounded-lg border p-3">
      <Text className="text-xs font-medium">{tr('personalityLab.simulation.title')}</Text>
      <Text className="text-muted-foreground text-xs leading-4">
        {tr('personalityLab.simulation.description')}
      </Text>
    </View>
  );
}

function EvidenceEditor({
  busy,
  evidence,
  onChange,
  tr,
}: {
  busy: boolean;
  evidence: AffectiveLabEvidence;
  onChange: (updater: (evidence: AffectiveLabEvidence) => AffectiveLabEvidence) => void;
  tr: Translation;
}) {
  return (
    <View className="border-border gap-3 rounded-xl border p-3">
      <View className="flex-row flex-wrap items-center gap-2">
        <Text className="mr-auto text-sm font-medium">
          {tr(`personalityLab.source.${evidence.kind}`)}
        </Text>
        <Badge variant="outline">
          <Text>{evidence.kind}</Text>
        </Badge>
        <Badge variant="secondary">
          <Text>{evidence.origin}</Text>
        </Badge>
      </View>

      <View className="gap-1">
        <Text className="text-muted-foreground text-xs">{tr('personalityLab.meta.provider')}</Text>
        <Input
          value={evidence.provider}
          onChangeText={(provider) => onChange((current) => ({ ...current, provider }))}
          editable={!busy}
        />
      </View>

      <LevelControl
        label={tr('personalityLab.meta.quality')}
        value={evidence.quality}
        onChange={(quality) => onChange((current) => ({ ...current, quality }))}
        disabled={busy}
      />

      <View className="bg-muted/40 gap-2 rounded-lg p-3">
        <MetricRow label={tr('personalityLab.meta.observedAt')} value={evidence.observed_at} />
        <MetricRow label={tr('personalityLab.meta.receivedAt')} value={evidence.received_at} />
        <MetricRow label={tr('personalityLab.meta.validUntil')} value={evidence.valid_until} />
        <MetricRow
          label={tr('personalityLab.meta.correlationGroup')}
          value={evidence.correlation_group}
        />
      </View>

      {evidence.kind === 'recent_user_turn' ? (
        <View className="gap-2">
          <Text className="text-xs font-medium">
            {tr('personalityLab.source.recentUserTurnReadOnly')}
          </Text>
          <Textarea value={evidence.text} editable={false} numberOfLines={3} />
          <View className="flex-row flex-wrap gap-2">
            <Badge variant="outline">
              <Text>actor:{evidence.actor}</Text>
            </Badge>
            <Badge variant="outline">
              <Text>turn_origin:{evidence.turn_origin}</Text>
            </Badge>
            <Badge variant="outline">
              <Text>channel:{evidence.channel}</Text>
            </Badge>
          </View>
        </View>
      ) : null}

      {evidence.kind === 'behavioral_observation' ? (
        <View className="gap-3">
          <View className="gap-1">
            <Text className="text-xs font-medium">
              {tr('personalityLab.source.behaviorSummary')}
            </Text>
            <Textarea
              value={evidence.summary}
              onChangeText={(summary) =>
                onChange((current) =>
                  current.kind === 'behavioral_observation' ? { ...current, summary } : current
                )
              }
              editable={!busy}
              numberOfLines={4}
              maxLength={4000}
            />
          </View>
          <FeatureList features={evidence.features} tr={tr} />
        </View>
      ) : null}

      {evidence.kind === 'sensor_observation' ? (
        <View className="gap-2">
          <Text className="text-xs font-medium">{tr('personalityLab.source.sensorReadings')}</Text>
          <SensorFeatureList features={evidence.features} tr={tr} />
        </View>
      ) : null}

      {evidence.kind === 'audio_observation' ? (
        <AudioEvidenceDetails evidence={evidence} tr={tr} />
      ) : null}

      {evidence.kind === 'provider_affect_assertion' ? (
        <View className="gap-2">
          <Text className="text-xs font-medium">
            {tr('personalityLab.source.providerAssertion')}
          </Text>
          <MetricRow label={tr('personalityLab.trace.label')} value={evidence.label} />
          <MetricRow
            label={tr('personalityLab.trace.probability')}
            value={formatPercent(evidence.probability)}
          />
          <MetricRow
            label={tr('personalityLab.source.derivedFrom')}
            value={evidence.derived_from.join(', ') || '—'}
          />
        </View>
      ) : null}
    </View>
  );
}

function FeatureList({
  features,
  tr,
}: {
  features: Array<{ name: string; value?: unknown; confidence?: number }>;
  tr: Translation;
}) {
  return (
    <View className="bg-muted/40 gap-2 rounded-lg p-3">
      <Text className="text-xs font-medium">{tr('personalityLab.source.structuredFacts')}</Text>
      {features.map((feature, index) => (
        <MetricRow
          key={`${feature.name}-${index}`}
          label={feature.name}
          value={`${formatUnknown(feature.value)}${
            feature.confidence === undefined ? '' : ` · ${formatPercent(feature.confidence)}`
          }`}
        />
      ))}
    </View>
  );
}

function SensorFeatureList({
  features,
  tr,
}: {
  features: Array<{ name: string; value?: unknown; confidence?: number }>;
  tr: Translation;
}) {
  return (
    <View className="gap-2">
      {features.map((feature, index) => {
        const role =
          feature.name === 'user_present'
            ? tr('personalityLab.source.gateOnly')
            : feature.name === 'interaction_rate_reduced' ||
                feature.name === 'interaction_rhythm_reduced'
              ? tr('personalityLab.source.affectFusion')
              : tr('personalityLab.source.contextualFact');
        return (
          <View key={`${feature.name}-${index}`} className="bg-muted/40 gap-2 rounded-lg p-3">
            <View className="flex-row flex-wrap items-center gap-2">
              <Text className="mr-auto text-xs font-medium">{feature.name}</Text>
              <Badge variant={feature.name === 'user_present' ? 'outline' : 'secondary'}>
                <Text>{role}</Text>
              </Badge>
            </View>
            <MetricRow
              label={tr('personalityLab.source.reading')}
              value={`${formatUnknown(feature.value)}${
                feature.confidence === undefined ? '' : ` · ${formatPercent(feature.confidence)}`
              }`}
            />
          </View>
        );
      })}
    </View>
  );
}

function AudioEvidenceDetails({
  evidence,
  tr,
}: {
  evidence: Extract<AffectiveLabEvidence, { kind: 'audio_observation' }>;
  tr: Translation;
}) {
  return (
    <View className="gap-3">
      <MetricRow label={tr('personalityLab.source.clipId')} value={evidence.clip_id} />
      <MetricRow
        label={tr('personalityLab.source.speakerMatch')}
        value={formatPercent(evidence.speaker_match_confidence)}
      />
      {evidence.vad_segments.length ? (
        <SourceDetailSection title={tr('personalityLab.source.vadSegments')}>
          {evidence.vad_segments.map((segment, index) => (
            <MetricRow
              key={`${segment.start_ms}-${segment.end_ms}-${index}`}
              label={`segment ${index + 1}`}
              value={`${segment.start_ms}–${segment.end_ms} ms`}
            />
          ))}
        </SourceDetailSection>
      ) : null}
      {evidence.acoustic_events.length ? (
        <SourceDetailSection title={tr('personalityLab.source.acousticEvents')}>
          {evidence.acoustic_events.map((event, index) => (
            <MetricRow
              key={`${event.event}-${index}`}
              label={event.event}
              value={`${formatPercent(event.confidence)} · ${event.start_ms}–${event.end_ms} ms`}
            />
          ))}
        </SourceDetailSection>
      ) : null}
      {evidence.prosody.length ? (
        <SourceDetailSection title={tr('personalityLab.source.prosody')}>
          {evidence.prosody.map((entry, index) => (
            <MetricRow
              key={`${entry.name}-${index}`}
              label={entry.name}
              value={`${formatUnknown(entry.value)}${
                entry.confidence === undefined ? '' : ` · ${formatPercent(entry.confidence)}`
              }`}
            />
          ))}
        </SourceDetailSection>
      ) : null}
      {evidence.transcript_evidence.length ? (
        <SourceDetailSection title={tr('personalityLab.source.sttEvidence')}>
          {evidence.transcript_evidence.map((entry, index) => (
            <View key={`${entry.text}-${index}`} className="gap-1">
              <Text className="text-xs font-medium">{entry.text}</Text>
              <Text className="text-muted-foreground text-xs">
                {[
                  entry.semantic_label,
                  entry.target,
                  entry.context,
                  formatOptionalPercent(entry.confidence),
                ]
                  .filter(Boolean)
                  .join(' · ')}
              </Text>
            </View>
          ))}
        </SourceDetailSection>
      ) : null}
    </View>
  );
}

function SourceDetailSection({ children, title }: { children: React.ReactNode; title: string }) {
  return (
    <View className="bg-muted/40 gap-2 rounded-lg p-3">
      <Text className="text-xs font-medium">{title}</Text>
      {children}
    </View>
  );
}

function StageEmpty({ tr }: { tr: Translation }) {
  return (
    <View className="items-center gap-3">
      <View className="bg-secondary size-12 items-center justify-center rounded-full">
        <Icon as={HeartPulse} className="size-5" />
      </View>
      <Text className="text-center font-medium">{tr('personalityLab.stage.empty.title')}</Text>
      <Text className="text-muted-foreground max-w-md text-center text-sm leading-5">
        {tr('personalityLab.stage.empty.description')}
      </Text>
    </View>
  );
}

function BlockedPreview({ result, tr }: { result: AffectiveLabResponse; tr: Translation }) {
  const decision = result.initiative?.decision;
  return (
    <View className="items-center gap-3">
      <View className="bg-secondary size-11 items-center justify-center rounded-full">
        <Icon as={CircleAlert} className="size-5" />
      </View>
      <Badge variant={decision?.outcome === 'blocked' ? 'destructive' : 'outline'}>
        <Text>{decision?.outcome ?? tr('personalityLab.stage.noThought')}</Text>
      </Badge>
      <Text className="text-center font-medium">{decision?.reason_code ?? result.reason}</Text>
      <Text className="text-muted-foreground max-w-lg text-center text-sm leading-5">
        {tr('personalityLab.stage.blockedDescription')}
      </Text>
    </View>
  );
}

function NonverbalPreview({ result, tr }: { result: AffectiveLabResponse; tr: Translation }) {
  const receipt = result.initiative?.receipt;
  if (!receipt) return null;

  return (
    <View className="items-center gap-3">
      <View className="bg-primary/10 size-11 items-center justify-center rounded-full">
        <Icon as={HeartPulse} className="text-primary size-5" />
      </View>
      <Badge variant="secondary">
        <Text>{receipt.action}</Text>
      </Badge>
      <Text className="text-center font-medium">
        {receipt.expression.nonverbal_cue ?? receipt.action}
      </Text>
      <Text className="text-muted-foreground max-w-lg text-center text-sm leading-5">
        {tr('personalityLab.stage.nonverbalDescription')}
      </Text>
    </View>
  );
}

function RestrainedPreview({ result, tr }: { result: AffectiveLabResponse; tr: Translation }) {
  const decision = result.initiative?.decision;
  if (!decision) return null;

  return (
    <View className="items-center gap-3">
      <View className="bg-secondary size-11 items-center justify-center rounded-full">
        <Icon as={HeartPulse} className="size-5" />
      </View>
      <Badge variant="outline">
        <Text>{decision.chosen_action}</Text>
      </Badge>
      <Text className="text-center font-medium">{decision.reason_code}</Text>
      <Text className="text-muted-foreground max-w-lg text-center text-sm leading-5">
        {tr('personalityLab.stage.restrainedDescription')}
      </Text>
    </View>
  );
}

function ReviewTrace({ result, tr }: { result: AffectiveLabResponse; tr: Translation }) {
  const estimate = result.cognition.user_affect_estimate;
  const affect = result.cognition.affect_state;
  const appraisal = result.cognition.appraisal;
  const thought = result.cognition.thought;
  const decision = result.initiative?.decision ?? null;

  return (
    <View className="gap-4">
      <SemanticInferenceCard inference={result.semantic_inference} tr={tr} />
      <ObservationTraceCard result={result} tr={tr} />

      <View className="gap-4 md:flex-row">
        <AuditCard
          title={tr('personalityLab.trace.hypothesis.title')}
          description={tr('personalityLab.trace.hypothesis.description')}>
          {result.evidence_trace?.hypotheses.length ? (
            result.evidence_trace.hypotheses.map((hypothesis) => (
              <View
                key={`${hypothesis.label}-${hypothesis.probability}`}
                className="bg-muted/40 gap-2 rounded-lg p-3">
                <View className="flex-row items-center justify-between gap-2">
                  <Text className="text-xs font-medium">{hypothesis.label}</Text>
                  <Badge variant={hypothesis.selected ? 'secondary' : 'outline'}>
                    <Text>{formatPercent(hypothesis.probability)}</Text>
                  </Badge>
                </View>
                <MetricRow
                  label={tr('personalityLab.trace.sourceEvidence')}
                  value={hypothesis.source_evidence_ids.join(', ') || '—'}
                />
                <ReasonCodes codes={hypothesis.reason_codes} tr={tr} />
              </View>
            ))
          ) : estimate ? (
            estimate.candidates.map((hypothesis) => (
              <View
                key={`${hypothesis.label}-${hypothesis.probability}`}
                className="bg-muted/40 gap-2 rounded-lg p-3">
                <MetricRow label={tr('personalityLab.trace.label')} value={hypothesis.label} />
                <MetricRow
                  label={tr('personalityLab.trace.probability')}
                  value={formatPercent(hypothesis.probability)}
                />
              </View>
            ))
          ) : (
            <Text className="text-muted-foreground text-sm">{result.reason}</Text>
          )}
          {estimate ? (
            <View className="gap-2">
              <MetricRow
                label={tr('personalityLab.trace.selfReport')}
                value={estimate.self_report ? tr('common.yes') : tr('common.no')}
              />
              <MetricRow
                label={tr('personalityLab.trace.source')}
                value={estimate.source_modalities.join(', ') || '—'}
              />
              <MetricRow
                label={tr('personalityLab.trace.ttl')}
                value={formatTtl(estimate.observed_at, estimate.valid_until)}
              />
            </View>
          ) : null}
        </AuditCard>

        <FusionTraceCard result={result} tr={tr} />
      </View>

      <View className="gap-4 md:flex-row">
        <AuditCard
          title={tr('personalityLab.trace.affect.title')}
          description={tr('personalityLab.trace.affect.description')}>
          {appraisal ? (
            <View className="gap-2">
              <Text className="text-xs font-medium">{tr('personalityLab.trace.appraisal')}</Text>
              <Text className="text-sm leading-5">{appraisal.interpretation}</Text>
              <MetricRow
                label={tr('personalityLab.trace.socialMeaning')}
                value={appraisal.social_meaning}
              />
              <MetricRow
                label={tr('personalityLab.trace.certainty')}
                value={formatDecimal(appraisal.certainty)}
              />
              <MetricRow
                label={tr('personalityLab.trace.uncertainty')}
                value={appraisal.uncertainty_note ?? '—'}
              />
            </View>
          ) : (
            <Text className="text-muted-foreground text-sm">
              {tr('personalityLab.trace.noAppraisal')}
            </Text>
          )}
          <Separator />
          <MetricRow label={tr('personalityLab.trace.emotion')} value={affect.emotion} />
          <MetricRow
            label={tr('personalityLab.trace.intensity')}
            value={formatDecimal(affect.emotion_intensity)}
          />
          <MetricRow
            label={tr('personalityLab.trace.mood')}
            value={`V ${formatDecimal(affect.mood.valence)} · A ${formatDecimal(
              affect.mood.arousal
            )} · C ${formatDecimal(affect.mood.calmness)}`}
          />
          <MetricRow
            label={tr('personalityLab.trace.careDrive')}
            value={formatDecimal(affect.drives.care)}
          />
          <MetricRow
            label={tr('personalityLab.trace.socialDrive')}
            value={formatDecimal(affect.drives.social_connection)}
          />
          <MetricRow
            label={tr('personalityLab.trace.stabilityDrive')}
            value={formatDecimal(affect.drives.stability)}
          />
        </AuditCard>

        <AuditCard
          title={tr('personalityLab.trace.thought.title')}
          description={tr('personalityLab.trace.thought.description')}>
          {thought ? (
            <>
              <Text className="text-sm leading-5">{thought.content}</Text>
              <MetricRow label={tr('personalityLab.trace.kind')} value={thought.kind} />
              <MetricRow
                label={tr('personalityLab.trace.confidence')}
                value={formatDecimal(thought.confidence)}
              />
              <MetricRow
                label={tr('personalityLab.trace.motivation')}
                value={formatDecimal(thought.expression_motivation)}
              />
            </>
          ) : (
            <Text className="text-muted-foreground text-sm">
              {tr('personalityLab.trace.noThought')}
            </Text>
          )}
        </AuditCard>
      </View>

      <View className="gap-4 md:flex-row">
        <AuditCard
          title={tr('personalityLab.trace.candidates.title')}
          description={tr('personalityLab.trace.candidates.description')}>
          {result.initiative?.candidates.length ? (
            result.initiative.candidates.map((candidate) => (
              <View key={candidate.id} className="bg-muted/40 gap-2 rounded-lg p-3">
                <MetricRow label={tr('personalityLab.trace.action')} value={candidate.action} />
                <MetricRow
                  label={tr('personalityLab.trace.motiveStrength')}
                  value={formatDecimal(candidate.motive_strength)}
                />
                <MetricRow
                  label={tr('personalityLab.trace.numericInputs')}
                  value={candidate.source_numeric_inputs_valid ? tr('common.yes') : tr('common.no')}
                />
              </View>
            ))
          ) : (
            <Text className="text-muted-foreground text-sm">{result.reason}</Text>
          )}
        </AuditCard>

        <AuditCard
          title={tr('personalityLab.trace.decision.title')}
          description={tr('personalityLab.trace.decision.description')}>
          {decision ? (
            <>
              <MetricRow label={tr('personalityLab.trace.action')} value={decision.chosen_action} />
              <MetricRow label={tr('personalityLab.trace.outcome')} value={decision.outcome} />
              <MetricRow label={tr('personalityLab.trace.reason')} value={decision.reason_code} />
              <View className="bg-muted/50 gap-2 rounded-lg p-3">
                <MetricRow
                  label={tr('personalityLab.trace.positive')}
                  value={formatDecimal(decision.score.positive)}
                />
                <MetricRow
                  label={tr('personalityLab.trace.penalty')}
                  value={formatDecimal(decision.score.penalty)}
                />
                <MetricRow
                  label={tr('personalityLab.trace.utility')}
                  value={formatDecimal(decision.score.utility)}
                />
              </View>
              <ScoreDetails decision={decision} tr={tr} />
            </>
          ) : (
            <Text className="text-muted-foreground text-sm">{result.reason}</Text>
          )}
        </AuditCard>
      </View>

      <DeliveryTraceCard result={result} tr={tr} />

      {result.correction ? <CorrectionCard result={result} tr={tr} /> : null}
    </View>
  );
}

function SemanticInferenceCard({
  inference,
  tr,
}: {
  inference: AffectiveLabResponse['semantic_inference'];
  tr: Translation;
}) {
  return (
    <AuditCard
      title={tr('personalityLab.semantic.title')}
      description={tr('personalityLab.semantic.description')}>
      <View className="flex-row flex-wrap gap-2">
        <Badge
          variant={
            inference.status === 'inferred' ||
            inference.status === 'no_evidence' ||
            inference.status === 'not_applicable'
              ? 'secondary'
              : 'destructive'
          }>
          <Text>{inference.status}</Text>
        </Badge>
        <Badge variant="outline">
          <Text>{`${inference.latency_ms} ms`}</Text>
        </Badge>
      </View>
      <View className="gap-2 md:flex-row">
        <View className="bg-muted/40 flex-1 gap-2 rounded-lg p-3">
          <MetricRow label={tr('personalityLab.semantic.engine')} value={inference.engine} />
          <MetricRow label={tr('personalityLab.semantic.profile')} value={inference.profile} />
          <MetricRow label={tr('personalityLab.meta.provider')} value={inference.provider} />
          <MetricRow label={tr('personalityLab.semantic.model')} value={inference.model ?? '—'} />
          <MetricRow label="prompt" value={inference.prompt_version} />
          <MetricRow label="schema" value={inference.schema_version} />
        </View>
        <View className="bg-muted/40 flex-1 gap-2 rounded-lg p-3">
          <MetricRow label={tr('personalityLab.meta.subject')} value={inference.subject} />
          <MetricRow label={tr('personalityLab.semantic.speechAct')} value={inference.speech_act} />
          <MetricRow
            label={tr('personalityLab.semantic.mixed')}
            value={inference.mixed ? tr('common.yes') : tr('common.no')}
          />
          <MetricRow
            label={tr('personalityLab.trace.uncertainty')}
            value={formatDecimal(inference.uncertainty)}
          />
          <ReasonCodes codes={inference.reason_codes} tr={tr} />
        </View>
      </View>
      <Separator />
      <Text className="text-xs font-medium">{tr('personalityLab.semantic.claims')}</Text>
      {inference.claims.length ? (
        inference.claims.map((claim, index) => (
          <View
            key={`${claim.subject}-${claim.label}-${index}`}
            className="border-border gap-2 rounded-lg border p-3">
            <View className="flex-row flex-wrap gap-2">
              <Badge variant={claim.subject === 'current_user' ? 'secondary' : 'outline'}>
                <Text>{claim.subject}</Text>
              </Badge>
              <Badge variant="outline">
                <Text>{claim.label}</Text>
              </Badge>
              <Badge variant="outline">
                <Text>{claim.authority}</Text>
              </Badge>
              <Badge variant="outline">
                <Text>{claim.polarity}</Text>
              </Badge>
            </View>
            <MetricRow label="raw score" value={formatDecimal(claim.raw_score)} />
            <MetricRow label="source cap" value={formatDecimal(claim.source_cap)} />
            <MetricRow label="uncertainty cap" value={formatDecimal(claim.uncertainty_cap)} />
            <MetricRow label="final C" value={formatDecimal(claim.final_confidence)} />
          </View>
        ))
      ) : (
        <Text className="text-muted-foreground text-sm">
          {tr('personalityLab.semantic.noClaims')}
        </Text>
      )}
      {inference.evidence_spans.length ? (
        <MetricRow
          label={tr('personalityLab.semantic.evidenceSpans')}
          value={inference.evidence_spans.join(' · ')}
        />
      ) : null}
    </AuditCard>
  );
}

function ObservationTraceCard({ result, tr }: { result: AffectiveLabResponse; tr: Translation }) {
  const trace = result.evidence_trace;
  return (
    <AuditCard
      title={tr('personalityLab.trace.observations.title')}
      description={tr('personalityLab.trace.observations.description')}>
      {!trace ? (
        <Text className="text-muted-foreground text-sm">
          {tr('personalityLab.trace.noEvidenceTrace')}
        </Text>
      ) : (
        <>
          <View className="flex-row flex-wrap gap-2">
            <Badge variant="outline">
              <Text>{trace.contract_version}</Text>
            </Badge>
          </View>
          <View className="gap-2">
            <Text className="text-xs font-medium">{tr('personalityLab.trace.sourceStatus')}</Text>
            {trace.source_status.map((source) => (
              <View
                key={source.kind}
                className="bg-muted/40 flex-row flex-wrap items-center gap-2 rounded-lg p-3">
                <Text className="min-w-32 flex-1 text-xs font-medium">{source.kind}</Text>
                <Badge variant={source.status === 'missing' ? 'outline' : 'secondary'}>
                  <Text>{source.status}</Text>
                </Badge>
                <Text className="text-muted-foreground w-full text-xs">
                  {[...source.evidence_ids, ...source.reason_codes].join(' · ') || '—'}
                </Text>
              </View>
            ))}
          </View>
          <Separator />
          {trace.observations.map((observation) => (
            <View
              key={observation.evidence_id}
              className="border-border gap-2 rounded-lg border p-3">
              <View className="flex-row flex-wrap items-center gap-2">
                <Text className="mr-auto text-xs font-medium">{observation.kind}</Text>
                <Badge variant="outline">
                  <Text>{observation.status}</Text>
                </Badge>
                <Badge variant="secondary">
                  <Text>{observation.origin}</Text>
                </Badge>
              </View>
              {observation.summary ? <Text className="text-sm">{observation.summary}</Text> : null}
              <MetricRow label={tr('personalityLab.meta.provider')} value={observation.provider} />
              <MetricRow
                label={tr('personalityLab.meta.quality')}
                value={formatDecimal(observation.quality)}
              />
              <MetricRow
                label={tr('personalityLab.meta.correlationGroup')}
                value={observation.correlation_group}
              />
              <MetricRow
                label={tr('personalityLab.trace.source')}
                value={observation.modalities.join(', ') || '—'}
              />
              <MetricRow
                label={tr('personalityLab.trace.ttl')}
                value={formatTtl(observation.observed_at, observation.valid_until)}
              />
              <JsonFacts value={observation.facts} tr={tr} />
              <ReasonCodes codes={observation.reason_codes} tr={tr} />
            </View>
          ))}
        </>
      )}
    </AuditCard>
  );
}

function FusionTraceCard({ result, tr }: { result: AffectiveLabResponse; tr: Translation }) {
  const fusion = result.evidence_trace?.fusion;
  return (
    <AuditCard
      title={tr('personalityLab.trace.fusion.title')}
      description={tr('personalityLab.trace.fusion.description')}>
      {!fusion ? (
        <Text className="text-muted-foreground text-sm">
          {tr('personalityLab.trace.noEvidenceTrace')}
        </Text>
      ) : (
        <>
          <MetricRow
            label={tr('personalityLab.trace.selectedHypothesis')}
            value={
              fusion.selected_label
                ? `${fusion.selected_label} · ${formatPercent(fusion.selected_probability ?? 0)}`
                : '—'
            }
          />
          <MetricRow
            label={tr('personalityLab.trace.sourceCap')}
            value={formatPercent(fusion.source_cap)}
          />
          <MetricRow
            label={tr('personalityLab.trace.independentSources')}
            value={String(fusion.independent_sources)}
          />
          <MetricRow
            label={tr('personalityLab.trace.conflict')}
            value={fusion.conflict ? tr('common.yes') : tr('common.no')}
          />
          <MetricRow
            label={tr('personalityLab.trace.conflictingEvidence')}
            value={fusion.conflicting_evidence_ids.join(', ') || '—'}
          />
          <ReasonCodes codes={fusion.reason_codes} tr={tr} />
          <Separator />
          <Text className="text-xs font-medium">{tr('personalityLab.trace.contributions')}</Text>
          {fusion.contributions.map((contribution) => (
            <View
              key={`${contribution.evidence_id}-${contribution.label}`}
              className="bg-muted/40 gap-2 rounded-lg p-3">
              <MetricRow label={tr('personalityLab.meta.provider')} value={contribution.provider} />
              <MetricRow label={tr('personalityLab.trace.label')} value={contribution.label} />
              <MetricRow
                label={tr('personalityLab.trace.rawProbability')}
                value={formatDecimal(contribution.raw_probability)}
              />
              <MetricRow
                label={tr('personalityLab.meta.quality')}
                value={formatDecimal(contribution.quality)}
              />
              <MetricRow
                label={tr('personalityLab.trace.recencyDecay')}
                value={formatDecimal(contribution.recency_decay)}
              />
              <MetricRow
                label={tr('personalityLab.trace.effectiveContribution')}
                value={formatDecimal(contribution.effective_contribution)}
              />
              <MetricRow
                label={tr('personalityLab.trace.independent')}
                value={contribution.independent ? tr('common.yes') : tr('common.no')}
              />
            </View>
          ))}
          <Separator />
          <Text className="text-xs font-medium">
            {tr('personalityLab.trace.correlationGroups')}
          </Text>
          {fusion.correlation_groups.map((group) => (
            <View key={`${group.provider}-${group.correlation_group}`} className="gap-2">
              <MetricRow label={group.provider} value={group.correlation_group} />
              <MetricRow
                label={tr('personalityLab.trace.countedOnce')}
                value={group.counted_once ? tr('common.yes') : tr('common.no')}
              />
              <Text className="text-muted-foreground text-xs">
                {group.evidence_ids.join(', ') || '—'}
              </Text>
            </View>
          ))}
        </>
      )}
    </AuditCard>
  );
}

function ScoreDetails({
  decision,
  tr,
}: {
  decision: NonNullable<AffectiveLabResponse['initiative']>['decision'];
  tr: Translation;
}) {
  const score = decision.score;
  const components = [
    'motive_strength',
    'hypothesis_confidence',
    'care_drive',
    'urgency',
    'novelty',
    'social_opening',
    'relationship_fit',
    'interruption_risk',
    'repetition',
    'recent_correction',
    'interaction_load',
    'evidence_conflict',
    'modality_cost',
  ] as const;
  return (
    <View className="gap-2">
      <Text className="text-xs font-medium">{tr('personalityLab.trace.scoreDetails')}</Text>
      {components.map((component) => (
        <MetricRow
          key={component}
          label={component}
          value={`${formatDecimal(score[component])} × ${formatDecimal(score.weights[component])}`}
        />
      ))}
    </View>
  );
}

function DeliveryTraceCard({ result, tr }: { result: AffectiveLabResponse; tr: Translation }) {
  return (
    <AuditCard
      title={tr('personalityLab.trace.delivery.title')}
      description={tr('personalityLab.trace.delivery.description')}>
      <View className="gap-3 md:flex-row">
        <View className="bg-muted/40 flex-1 gap-2 rounded-lg p-3">
          <MetricRow label={tr('personalityLab.trace.mode')} value={result.mode} />
          <MetricRow label={tr('personalityLab.trace.deliveryValue')} value={result.delivery} />
          <MetricRow
            label={tr('personalityLab.trace.simulationOnly')}
            value={result.simulation_only ? tr('common.yes') : tr('common.no')}
          />
          <MetricRow
            label={tr('personalityLab.trace.formalChatStarted')}
            value={result.formal_chat_started ? tr('common.yes') : tr('common.no')}
          />
          <MetricRow
            label={tr('personalityLab.trace.conversationId')}
            value={result.conversation_id ?? '—'}
          />
        </View>
        <View className="bg-muted/40 flex-1 gap-2 rounded-lg p-3">
          <MetricRow label={tr('personalityLab.trace.automaticTrigger')} value="false" />
          <MetricRow label={tr('personalityLab.trace.tts')} value="false" />
          <MetricRow label={tr('personalityLab.trace.cognitionPersisted')} value="false" />
          <MetricRow
            label={tr('personalityLab.trace.receiptSemantics')}
            value={result.initiative?.receipt_semantics ?? '—'}
          />
        </View>
      </View>
    </AuditCard>
  );
}

function JsonFacts({ value, tr }: { value: unknown; tr: Translation }) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    return <MetricRow label={tr('personalityLab.trace.facts')} value={formatUnknown(value)} />;
  }
  return (
    <View className="bg-muted/40 gap-2 rounded-lg p-3">
      <Text className="text-xs font-medium">{tr('personalityLab.trace.facts')}</Text>
      {Object.entries(value).map(([key, fact]) => (
        <MetricRow key={key} label={key} value={formatUnknown(fact)} />
      ))}
    </View>
  );
}

function ReasonCodes({ codes, tr }: { codes: string[]; tr: Translation }) {
  if (!codes.length) return null;
  return <MetricRow label={tr('personalityLab.trace.reasonCodes')} value={codes.join(', ')} />;
}

function CorrectionCard({ result, tr }: { result: AffectiveLabResponse; tr: Translation }) {
  const correction = result.correction;
  if (!correction) return null;

  const correctedEstimate = correction.cognitive_step.user_affect_estimate;
  const correctedThought = correction.cognitive_step.thought;
  const reliability = personalityLabCorrectionReliability(correction);

  return (
    <Card className="border-primary/20">
      <CardHeader>
        <CardTitle>{tr('personalityLab.correction.title')}</CardTitle>
        <CardDescription>{tr('personalityLab.correction.description')}</CardDescription>
      </CardHeader>
      <CardContent className="gap-4">
        <View className="gap-3 md:flex-row">
          <View className="bg-muted/40 flex-1 gap-2 rounded-lg p-3">
            <MetricRow
              label={tr('personalityLab.correction.estimate')}
              value={correctedEstimate?.status ?? 'contradicted'}
            />
            <MetricRow
              label={tr('personalityLab.correction.thought')}
              value={correctedThought?.status ?? 'discarded'}
            />
            <MetricRow
              label={tr('personalityLab.correction.futureActions')}
              value={correction.outcome.future_actions_blocked ? tr('common.yes') : tr('common.no')}
            />
          </View>
          <View className="bg-muted/40 flex-1 gap-2 rounded-lg p-3">
            <MetricRow
              label={tr('personalityLab.correction.trust')}
              value={`${formatDecimal(correction.relationship_trust.before)} → ${formatDecimal(
                correction.relationship_trust.after
              )}`}
            />
            {reliability.kind === 'source' ? (
              reliability.entries.map((entry, index) => (
                <View
                  key={`${entry.observation_kind}:${entry.provider}:${entry.source_key}:${index}`}
                  className="border-border gap-2 rounded-lg border p-3">
                  <MetricRow
                    label={formatText(tr('personalityLab.correction.sourceReliability'), {
                      provider: entry.provider,
                    })}
                    value={`${formatDecimal(entry.before)} → ${formatDecimal(entry.after)}`}
                  />
                  <MetricRow
                    label={tr('personalityLab.correction.sourceScope')}
                    value={`${entry.observation_kind} · ${entry.source_key}`}
                  />
                  <MetricRow
                    label={tr('personalityLab.correction.featureScope')}
                    value={entry.feature_keys.join(', ') || '—'}
                  />
                </View>
              ))
            ) : (
              <View className="gap-2">
                <Text className="text-muted-foreground text-xs leading-4">
                  {tr('personalityLab.correction.legacyModalityFallback')}
                </Text>
                {reliability.entries.map((entry) => (
                  <MetricRow
                    key={entry.modality}
                    label={formatText(tr('personalityLab.correction.legacyModalityReliability'), {
                      modality: entry.modality,
                    })}
                    value={`${formatDecimal(entry.before)} → ${formatDecimal(entry.after)}`}
                  />
                ))}
              </View>
            )}
            <MetricRow
              label={tr('personalityLab.correction.reliabilityScope')}
              value={
                correction.reliability_scope === 'runtime_only'
                  ? tr('personalityLab.correction.runtimeOnly')
                  : correction.reliability_scope
              }
            />
          </View>
        </View>
        <View className="bg-muted/40 gap-2 rounded-lg p-3">
          <MetricRow
            label={tr('personalityLab.correction.affectedSources')}
            value={String(correction.affected_sources.length)}
          />
          {correction.affected_sources.map((source, index) => (
            <MetricRow
              key={`${source.source_key}:${source.evidence_id}:${index}`}
              label={`${source.provider} · ${source.modality}`}
              value={`${source.source_key} · ${source.evidence_id}`}
            />
          ))}
        </View>
        <Text className="text-muted-foreground text-xs leading-4">
          {tr('personalityLab.correction.notPersisted')}
        </Text>
      </CardContent>
    </Card>
  );
}

function AuditCard({
  children,
  description,
  title,
}: {
  children: React.ReactNode;
  description: string;
  title: string;
}) {
  return (
    <Card className="flex-1">
      <CardHeader>
        <CardTitle>{title}</CardTitle>
        <CardDescription>{description}</CardDescription>
      </CardHeader>
      <CardContent className="gap-3">{children}</CardContent>
    </Card>
  );
}

function MetricRow({ label, value }: { label: string; value: string }) {
  return (
    <View className="flex-row items-start justify-between gap-3">
      <Text className="text-muted-foreground min-w-0 flex-1 text-xs">{label}</Text>
      <Text className="max-w-[65%] text-right text-xs font-medium" selectable>
        {value}
      </Text>
    </View>
  );
}

function SwitchRow({
  checked,
  disabled,
  label,
  onCheckedChange,
}: {
  checked: boolean;
  disabled: boolean;
  label: string;
  onCheckedChange: (checked: boolean) => void;
}) {
  return (
    <View className="flex-row items-center justify-between gap-3">
      <Text className="min-w-0 flex-1 text-sm">{label}</Text>
      <Switch checked={checked} disabled={disabled} onCheckedChange={onCheckedChange} />
    </View>
  );
}

function LevelControl({
  disabled,
  label,
  onChange,
  value,
}: {
  disabled: boolean;
  label: string;
  onChange: (value: number) => void;
  value: number;
}) {
  return (
    <View className="gap-2">
      <View className="flex-row items-center justify-between gap-3">
        <Text className="text-sm">{label}</Text>
        <Text className="text-muted-foreground text-xs font-medium">{formatDecimal(value)}</Text>
      </View>
      <View className="flex-row items-center gap-3">
        <Button
          variant="outline"
          size="icon"
          onPress={() => onChange(value - 0.05)}
          disabled={disabled || value <= 0}
          accessibilityLabel={`${label} -`}>
          <Icon as={Minus} className="size-4" />
        </Button>
        <Progress value={value * 100} className="flex-1" />
        <Button
          variant="outline"
          size="icon"
          onPress={() => onChange(value + 0.05)}
          disabled={disabled || value >= 1}
          accessibilityLabel={`${label} +`}>
          <Icon as={Plus} className="size-4" />
        </Button>
      </View>
    </View>
  );
}

type Translation = (key: string) => string;

function timelineExplanationText(explanation: { code: string } | null, tr: Translation): string {
  return explanation ? tr(`personalityLab.timeline.reason.${explanation.code}`) : '—';
}

function timelineDecisionText(response: CognitionTimelineResponse | null, tr: Translation): string {
  if (!response) return '—';
  if (!response.decision) return tr('personalityLab.timeline.noDecision');
  return `${response.decision.action} · ${response.decision.outcome} · ${response.decision.reason_code}`;
}

function timelineGenerationDetails(response: CognitionTimelineResponse | null) {
  const generation = deriveGenerationAuditView(
    response?.generation,
    response?.event_sequence,
    response?.decision?.id
  );
  if (!generation) {
    return {
      status: null,
      failureCode: null,
      provider: null,
      model: null,
      utterance: null,
      groundingRefs: [] as string[],
    };
  }
  return {
    status: generation.status,
    failureCode: generation.failureCode,
    provider: generation.provider,
    model: generation.model,
    utterance: generation.utterance,
    groundingRefs: generation.groundingRefs,
  };
}

function timelineRelativeTimeText(relativeTimeSeconds: number, tr: Translation): string {
  if (!Number.isFinite(relativeTimeSeconds)) return tr('personalityLab.timeline.time.unknown');
  if (relativeTimeSeconds === 0) return tr('personalityLab.timeline.time.now');

  const absoluteSeconds = Math.abs(relativeTimeSeconds);
  let count: number;
  let unit: 'seconds' | 'minutes' | 'hours' | 'days';
  if (absoluteSeconds < 60) {
    count = Math.max(1, Math.round(absoluteSeconds));
    unit = 'seconds';
  } else if (absoluteSeconds < 3_600) {
    count = Math.max(1, Math.round(absoluteSeconds / 60));
    unit = 'minutes';
  } else if (absoluteSeconds < 86_400) {
    count = Math.max(1, Math.round(absoluteSeconds / 3_600));
    unit = 'hours';
  } else {
    count = Math.max(1, Math.round(absoluteSeconds / 86_400));
    unit = 'days';
  }
  const direction = relativeTimeSeconds < 0 ? 'ago' : 'later';
  return formatText(tr(`personalityLab.timeline.time.${unit}.${direction}`), { count });
}

function createTimelineRunId() {
  return createStartChatIdempotencyKey();
}

function createTimelineEventIdempotencyKey(runId: string, eventId: string) {
  return `personality-lab-timeline:${runId}:${eventId}`;
}

function maskedTimelineRequestReference(idempotencyKey: string) {
  return `timeline:…${idempotencyKey.slice(-12)}`;
}

function clampUnit(value: number) {
  return Math.round(Math.min(1, Math.max(0, value)) * 100) / 100;
}

function formatPercent(value: number) {
  return `${Math.round(clampUnit(value) * 100)}%`;
}

function formatOptionalPercent(value: number | undefined) {
  return value === undefined ? '' : formatPercent(value);
}

function formatUnknown(value: unknown) {
  if (value === undefined || value === null || value === '') return '—';
  if (typeof value === 'string') return value;
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  try {
    return JSON.stringify(value);
  } catch {
    return '—';
  }
}

function formatDecimal(value: number) {
  return Number.isFinite(value) ? value.toFixed(3) : '—';
}

function formatTtl(observedAt: string, validUntil: string) {
  const duration = new Date(validUntil).getTime() - new Date(observedAt).getTime();
  if (!Number.isFinite(duration) || duration < 0) return '—';
  const hours = duration / 3_600_000;
  return hours >= 1 ? `${hours.toFixed(hours % 1 === 0 ? 0 : 1)}h` : `${Math.round(hours * 60)}m`;
}

function formatText(template: string, values: Record<string, string | number>) {
  return Object.entries(values).reduce(
    (text, [key, value]) => text.replace(`{${key}}`, String(value)),
    template
  );
}

function createStartChatIdempotencyKey() {
  const randomUUID = globalThis.crypto?.randomUUID?.bind(globalThis.crypto);
  if (randomUUID) return randomUUID();
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (char) => {
    const value = Math.floor(Math.random() * 16);
    const nibble = char === 'x' ? value : (value & 0x3) | 0x8;
    return nibble.toString(16);
  });
}

function createObservationIdempotencyKey() {
  return createStartChatIdempotencyKey();
}

function cognitionVoiceDeliveryView(
  response: CognitionObservationResponse | CognitionTimelineResponse | null,
  detail?: InitiativeDecisionDetail
) {
  if (detail) {
    return deriveVoiceDeliveryView(detail.voice_delivery, {
      sourceEventSequence: detail.source_event_sequence,
      generationId: detail.generation?.id,
      decisionId: detail.id,
      action: detail.action,
    });
  }
  return deriveVoiceDeliveryView(response?.voice_delivery, {
    sourceEventSequence: response?.event_sequence,
    generationId: response?.generation?.id,
    decisionId: response?.decision?.id,
    action: response?.decision?.action,
  });
}

function errorMessage(error: unknown, fallback: string) {
  return error instanceof Error && error.message ? error.message : fallback;
}

function observationFailureStatus(error: unknown): ObservationIntentRecoverableStatus {
  if (error instanceof ApiError) {
    return classifyObservationIntentFailure({
      status: error.status,
      message: error.message,
      payload: error.payload,
    });
  }
  return classifyObservationIntentFailure({
    message: error instanceof Error ? error.message : undefined,
  });
}
