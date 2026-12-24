import { Page } from '@/components/app/page';
import { EmptyState } from '@/components/data/empty-state';
import { DeliveryReceiptRows } from '@/components/data/delivery-receipt-rows';
import { FriendlyRecord, InfoRows } from '@/components/data/friendly-data';
import { StatusBadge } from '@/components/data/status-badge';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card';
import { Icon } from '@/components/ui/icon';
import { Progress } from '@/components/ui/progress';
import { Text } from '@/components/ui/text';
import {
  useCognitionEvents,
  useCognitionState,
  useCognitionThoughts,
  useInitiativeDecision,
  useInitiativeDecisions,
} from '@/lib/api/hooks';
import type {
  CognitionEvent,
  CognitionSemanticInference,
  CognitionStateResponse,
  CognitionThought,
  InitiativeDecisionDetail,
  InitiativeDecisionSummary,
} from '@/lib/api/types';
import {
  buildSemanticInferenceAudit,
  buildEventDecisionIndex,
  cursorHasMore,
  deriveCognitionBoundaryKind,
  deriveDecisionDeliveryView,
  deriveDecisionSummaryBoundaryState,
  deriveGenerationAuditView,
  deriveRepetitionAudit,
  deriveInspectorSectionState,
  deriveVoiceDeliveryView,
  flattenCursorPages,
  isTrustedCognitionBoundary,
  isTrustedDecisionBoundary,
  reconcileDecisionSelection,
  selectWouldExpressionPreview,
} from '@/lib/cognition-inspector/view-model';
import { maskedObservationRequestReference } from '@/lib/personality-lab/observation-intent';
import { useTranslation } from '@/lib/session/use-translation';
import { router, type Href } from 'expo-router';
import {
  ArrowRight,
  Brain,
  CircleAlert,
  Clock3,
  Database,
  History,
  Lightbulb,
  MessageCircle,
  RefreshCcw,
  Scale,
  ShieldCheck,
} from 'lucide-react-native';
import * as React from 'react';
import { View } from 'react-native';

type InspectorTab = 'events' | 'thoughts' | 'decisions';
type Translation = (key: string) => string;

export default function CognitionInspectorScreen() {
  const tr = useTranslation();
  const state = useCognitionState();
  const events = useCognitionEvents();
  const thoughts = useCognitionThoughts();
  const decisions = useInitiativeDecisions();
  const eventItems = React.useMemo(() => flattenCursorPages(events.data), [events.data]);
  const thoughtItems = React.useMemo(() => flattenCursorPages(thoughts.data), [thoughts.data]);
  const decisionItems = React.useMemo(() => flattenCursorPages(decisions.data), [decisions.data]);
  const decisionsByEvent = React.useMemo(
    () => buildEventDecisionIndex(decisionItems),
    [decisionItems]
  );
  const [activeTab, setActiveTab] = React.useState<InspectorTab>('events');
  const [selectedDecisionId, setSelectedDecisionId] = React.useState<string | null>(null);
  const decisionDetail = useInitiativeDecision(selectedDecisionId);
  const refreshing =
    state.isValidating || events.isValidating || thoughts.isValidating || decisions.isValidating;

  React.useEffect(() => {
    setSelectedDecisionId((current) => reconcileDecisionSelection(current, decisionItems));
  }, [decisionItems]);

  async function refreshAll() {
    await Promise.allSettled([
      state.mutate(),
      events.setSize(1).then(() => events.mutate()),
      thoughts.setSize(1).then(() => thoughts.mutate()),
      decisions.setSize(1).then(() => decisions.mutate()),
      selectedDecisionId ? decisionDetail.mutate() : Promise.resolve(),
    ]);
  }

  return (
    <Page
      title={tr('cognitionInspector.title')}
      description={tr('cognitionInspector.description')}
      actions={
        <Button variant="outline" size="sm" onPress={refreshAll} disabled={refreshing}>
          <Icon as={RefreshCcw} className="size-4" />
          <Text>
            {refreshing ? tr('cognitionInspector.action.refreshing') : tr('common.refresh')}
          </Text>
        </Button>
      }>
      <BoundaryCard response={state.data} checking={state.isLoading && !state.data} tr={tr} />

      <StateSection
        response={state.data}
        loading={state.isLoading}
        error={state.error}
        onRetry={() => state.mutate()}
        tr={tr}
      />

      <View className="flex-row flex-wrap gap-2">
        {(['events', 'thoughts', 'decisions'] as const).map((tab) => (
          <Button
            key={tab}
            size="sm"
            variant={activeTab === tab ? 'secondary' : 'outline'}
            onPress={() => setActiveTab(tab)}>
            <Icon
              as={tab === 'events' ? History : tab === 'thoughts' ? Lightbulb : Scale}
              className="size-4"
            />
            <Text>{tr(`cognitionInspector.tab.${tab}`)}</Text>
          </Button>
        ))}
      </View>

      {activeTab === 'events' ? (
        <EventsSection
          decisionsByEvent={decisionsByEvent}
          items={eventItems}
          loading={events.isLoading}
          validating={events.isValidating}
          error={events.error}
          hasMore={cursorHasMore(events.data)}
          onLoadMore={() => events.setSize(events.size + 1)}
          onRetry={() => events.mutate()}
          onOpenDecision={(id) => {
            setSelectedDecisionId(id);
            setActiveTab('decisions');
          }}
          tr={tr}
        />
      ) : null}

      {activeTab === 'thoughts' ? (
        <ThoughtsSection
          items={thoughtItems}
          loading={thoughts.isLoading}
          validating={thoughts.isValidating}
          error={thoughts.error}
          hasMore={cursorHasMore(thoughts.data)}
          onLoadMore={() => thoughts.setSize(thoughts.size + 1)}
          onRetry={() => thoughts.mutate()}
          tr={tr}
        />
      ) : null}

      {activeTab === 'decisions' ? (
        <DecisionsSection
          items={decisionItems}
          loading={decisions.isLoading}
          validating={decisions.isValidating}
          error={decisions.error}
          hasMore={cursorHasMore(decisions.data)}
          selectedId={selectedDecisionId}
          detail={decisionDetail.data}
          detailLoading={decisionDetail.isLoading}
          detailError={decisionDetail.error}
          onSelect={setSelectedDecisionId}
          onLoadMore={() => decisions.setSize(decisions.size + 1)}
          onRetry={() => decisions.mutate()}
          onRetryDetail={() => decisionDetail.mutate()}
          tr={tr}
        />
      ) : null}
    </Page>
  );
}

function BoundaryCard({
  checking,
  response,
  tr,
}: {
  checking: boolean;
  response?: CognitionStateResponse;
  tr: Translation;
}) {
  const boundaryKind = deriveCognitionBoundaryKind(response);
  const trusted = isTrustedCognitionBoundary(response);
  const description = checking
    ? tr('cognitionInspector.boundary.checkingDescription')
    : boundaryKind === 'shadow'
      ? tr('cognitionInspector.boundary.shadowDescription')
      : boundaryKind === 'active_observation_driven'
        ? tr('cognitionInspector.boundary.activeDescription')
        : tr('cognitionInspector.boundary.untrustedDescription');

  return (
    <Card
      className={
        checking
          ? 'border-border'
          : trusted
            ? 'border-primary/20 bg-primary/5'
            : 'border-destructive/40'
      }>
      <CardContent className="gap-4 p-5 md:flex-row md:items-start md:justify-between">
        <View className="min-w-0 flex-1 gap-2">
          <View className="flex-row flex-wrap gap-2">
            <Badge variant={checking ? 'outline' : trusted ? 'default' : 'destructive'}>
              <Text>
                {checking
                  ? tr('common.loading')
                  : trusted
                    ? tr('cognitionInspector.boundary.trustedLabel')
                    : tr('cognitionInspector.boundary.untrustedLabel')}
              </Text>
            </Badge>
            {trusted ? (
              <>
                <Badge variant="outline">
                  <Text>
                    {tr(
                      boundaryKind === 'shadow'
                        ? 'cognitionInspector.status.shadow'
                        : 'cognitionInspector.status.active'
                    )}
                  </Text>
                </Badge>
                {response?.state ? (
                  <Badge variant="outline">
                    <Text>{tr('cognitionInspector.status.persisted')}</Text>
                  </Badge>
                ) : null}
                {boundaryKind === 'shadow' ? (
                  <Badge variant="outline">
                    <Text>{tr('cognitionInspector.status.deliveryOff')}</Text>
                  </Badge>
                ) : (
                  <>
                    <Badge variant="outline">
                      <Text>{tr('cognitionInspector.status.observationDriven')}</Text>
                    </Badge>
                    <Badge variant="outline">
                      <Text>{tr('cognitionInspector.status.webInbox')}</Text>
                    </Badge>
                  </>
                )}
              </>
            ) : null}
          </View>
          <Text className="font-semibold">{tr('cognitionInspector.boundary.title')}</Text>
          <Text className="text-muted-foreground max-w-4xl text-sm leading-5">{description}</Text>
        </View>
        <View className="bg-background/70 size-11 items-center justify-center rounded-lg">
          <Icon
            as={checking ? Brain : trusted ? ShieldCheck : CircleAlert}
            className={
              checking
                ? 'text-muted-foreground size-5'
                : trusted
                  ? 'text-primary size-5'
                  : 'text-destructive size-5'
            }
          />
        </View>
      </CardContent>
    </Card>
  );
}

function StateSection({
  error,
  loading,
  onRetry,
  response,
  tr,
}: {
  error: unknown;
  loading: boolean;
  onRetry: () => unknown;
  response?: CognitionStateResponse;
  tr: Translation;
}) {
  const current = response?.state ?? null;
  const sectionState = deriveInspectorSectionState({
    error,
    hasData: Boolean(current),
    loading,
  });

  return (
    <Card>
      <CardHeader>
        <CardTitle>{tr('cognitionInspector.state.title')}</CardTitle>
        <CardDescription>{tr('cognitionInspector.state.description')}</CardDescription>
      </CardHeader>
      <CardContent className="gap-5">
        {sectionState === 'loading' ? <LoadingNotice tr={tr} /> : null}
        {sectionState === 'error' ? (
          <ErrorNotice
            message={errorMessage(error, tr('cognitionInspector.state.error'))}
            onRetry={onRetry}
            tr={tr}
          />
        ) : null}
        {sectionState === 'empty' ? (
          <EmptyState
            title={tr('cognitionInspector.state.empty.title')}
            description={tr('cognitionInspector.state.empty.description')}
            icon={Database}
          />
        ) : null}
        {current ? (
          <>
            {error ? (
              <InlineError message={errorMessage(error, tr('cognitionInspector.state.error'))} />
            ) : null}
            <InfoRows
              rows={[
                { label: tr('cognitionInspector.state.version'), value: current.version },
                {
                  label: tr('cognitionInspector.state.lastEventSeq'),
                  value: current.last_processed_event_seq,
                },
                {
                  label: tr('cognitionInspector.state.configVersion'),
                  value: current.config_version,
                },
                {
                  label: tr('cognitionInspector.state.updatedAt'),
                  value: formatDate(current.updated_at),
                },
              ]}
            />
            <View className="gap-4 lg:flex-row lg:items-start">
              <View className="min-w-0 flex-1 gap-3 rounded-lg border p-4">
                <Text className="font-medium">
                  {tr('cognitionInspector.state.currentHypothesis')}
                </Text>
                {current.latest_user_affect_estimate ? (
                  <HypothesisSummary estimate={current.latest_user_affect_estimate} tr={tr} />
                ) : (
                  <Text className="text-muted-foreground text-sm">
                    {tr('cognitionInspector.state.noHypothesis')}
                  </Text>
                )}
              </View>
              <View className="min-w-0 flex-1 gap-3 rounded-lg border p-4">
                <Text className="font-medium">{tr('cognitionInspector.state.affect')}</Text>
                <InfoRows
                  rows={[
                    {
                      label: tr('cognitionInspector.state.emotion'),
                      value: current.affect.emotion,
                    },
                    {
                      label: tr('cognitionInspector.state.intensity'),
                      value: formatDecimal(current.affect.emotion_intensity),
                    },
                    {
                      label: tr('cognitionInspector.state.fast'),
                      value: formatVector(current.affect.fast),
                    },
                    {
                      label: tr('cognitionInspector.state.mood'),
                      value: formatVector(current.affect.mood),
                    },
                  ]}
                />
                <Text className="text-muted-foreground text-xs font-medium uppercase">
                  {tr('cognitionInspector.state.drives')}
                </Text>
                {Object.entries(current.affect.drives).map(([name, value]) => (
                  <MeterRow key={name} label={name} value={value} />
                ))}
              </View>
            </View>
            <MeterRow
              label={tr('cognitionInspector.state.relationshipTrust')}
              value={current.relationship_trust}
            />
          </>
        ) : null}
      </CardContent>
    </Card>
  );
}

function HypothesisSummary({
  estimate,
  tr,
}: {
  estimate: NonNullable<CognitionStateResponse['state']>['latest_user_affect_estimate'];
  tr: Translation;
}) {
  if (!estimate) return null;
  return (
    <View className="gap-3">
      <View className="flex-row flex-wrap gap-2">
        <StatusBadge status={estimate.status} />
        <Badge variant="outline">
          <Text>
            {tr('cognitionInspector.state.selfReport')}:{' '}
            {estimate.self_report ? tr('common.yes') : tr('common.no')}
          </Text>
        </Badge>
      </View>
      <Text className="text-muted-foreground text-xs font-medium uppercase">
        {tr('cognitionInspector.state.candidates')}
      </Text>
      {estimate.candidates.map((candidate) => (
        <MeterRow key={candidate.label} label={candidate.label} value={candidate.probability} />
      ))}
      <InfoRows
        rows={[
          {
            label: tr('cognitionInspector.state.validUntil'),
            value: formatDate(estimate.valid_until),
          },
          { label: 'Estimate ID', value: estimate.id },
          { label: 'Episode ID', value: estimate.episode_id },
        ]}
      />
      <ReferenceBadges values={estimate.evidence_refs} />
    </View>
  );
}

function EventsSection({
  decisionsByEvent,
  error,
  hasMore,
  items,
  loading,
  onLoadMore,
  onRetry,
  onOpenDecision,
  tr,
  validating,
}: CursorSectionProps<CognitionEvent> & {
  decisionsByEvent: ReadonlyMap<number, InitiativeDecisionSummary>;
  onOpenDecision: (id: string) => void;
}) {
  const state = deriveInspectorSectionState({ error, hasData: items.length > 0, loading });
  return (
    <FeedCard
      title={tr('cognitionInspector.events.title')}
      description={tr('cognitionInspector.events.description')}>
      {state === 'loading' ? <LoadingNotice tr={tr} /> : null}
      {state === 'error' ? (
        <ErrorNotice
          message={errorMessage(error, tr('cognitionInspector.events.error'))}
          onRetry={onRetry}
          tr={tr}
        />
      ) : null}
      {state === 'empty' ? (
        <EmptyState
          title={tr('cognitionInspector.events.empty.title')}
          description={tr('cognitionInspector.events.empty.description')}
          icon={History}
        />
      ) : null}
      {items.map((event) => {
        const linkedDecision = decisionsByEvent.get(event.sequence);
        return (
          <View key={event.id} className="gap-3 rounded-lg border p-4">
            <View className="gap-2 sm:flex-row sm:items-start sm:justify-between">
              <View className="min-w-0 flex-1 gap-1">
                <Text className="font-medium">{event.kind}</Text>
                <Text className="text-muted-foreground text-xs" selectable>
                  {event.id}
                </Text>
              </View>
              <StatusBadge status={event.processing_status} />
            </View>
            <InfoRows
              rows={[
                { label: tr('cognitionInspector.events.sequence'), value: event.sequence },
                { label: tr('cognitionInspector.events.origin'), value: event.origin },
                { label: tr('cognitionInspector.events.actor'), value: event.actor },
                { label: tr('cognitionInspector.events.channel'), value: event.channel_id },
                {
                  label: tr('cognitionInspector.events.occurredAt'),
                  value: formatDate(event.occurred_at),
                },
                {
                  label: tr('cognitionInspector.events.receivedAt'),
                  value: formatDate(event.received_at),
                },
                {
                  label: tr('cognitionInspector.events.confidence'),
                  value: formatDecimal(event.confidence),
                },
                {
                  label: tr('cognitionInspector.events.idempotency'),
                  value: event.idempotency_key
                    ? maskedObservationRequestReference(event.idempotency_key)
                    : null,
                },
                {
                  label: tr('cognitionInspector.events.processing'),
                  value: event.processing_status,
                },
                {
                  label: tr('cognitionInspector.state.configVersion'),
                  value: event.config_version,
                },
                {
                  label: tr('cognitionInspector.events.reason'),
                  value: event.processing_reason,
                },
              ]}
            />
            <ReferenceGroup
              label={tr('cognitionInspector.events.evidence')}
              values={event.evidence_refs}
            />
            <SemanticInferenceAudit inference={event.semantic_inference} tr={tr} />
            {linkedDecision ? (
              <View className="bg-muted/30 gap-2 rounded-lg border p-3">
                <Text className="text-sm font-medium">
                  {tr('cognitionInspector.events.linkedDecision')}
                </Text>
                <InfoRows
                  rows={[
                    { label: 'Decision ID', value: linkedDecision.id },
                    {
                      label: tr('cognitionInspector.decisions.outcome'),
                      value: linkedDecision.outcome,
                    },
                    {
                      label: tr('cognitionInspector.decisions.reason'),
                      value: linkedDecision.reason_code,
                    },
                  ]}
                />
                <Button
                  variant="outline"
                  size="sm"
                  onPress={() => onOpenDecision(linkedDecision.id)}>
                  <Icon as={ArrowRight} className="size-4" />
                  <Text>{tr('cognitionInspector.events.openDecision')}</Text>
                </Button>
              </View>
            ) : null}
          </View>
        );
      })}
      <CursorFooter
        error={items.length ? error : null}
        hasMore={hasMore}
        loading={validating}
        onLoadMore={onLoadMore}
        onRetry={onRetry}
        tr={tr}
      />
    </FeedCard>
  );
}

function SemanticInferenceAudit({
  inference,
  tr,
}: {
  inference: CognitionSemanticInference | null;
  tr: Translation;
}) {
  const audit = buildSemanticInferenceAudit(inference);
  if (!audit) return null;

  return (
    <View className="bg-muted/30 gap-3 rounded-lg border p-3">
      <View className="gap-2 sm:flex-row sm:items-start sm:justify-between">
        <View className="min-w-0 flex-1 gap-1">
          <Text className="text-sm font-medium">
            {tr('cognitionInspector.events.semantic.title')}
          </Text>
          <Text className="text-muted-foreground text-xs">
            {tr('cognitionInspector.events.semantic.description')}
          </Text>
        </View>
        <View className="items-end gap-1">
          <Text className="text-muted-foreground text-xs">
            {tr('cognitionInspector.events.semantic.status')}
          </Text>
          <StatusBadge status={audit.status} />
        </View>
      </View>
      <InfoRows
        rows={[
          {
            label: tr('cognitionInspector.events.semantic.provider'),
            value: audit.providerId ?? '—',
          },
          {
            label: tr('cognitionInspector.events.semantic.model'),
            value: audit.modelVersion ?? '—',
          },
          {
            label: tr('cognitionInspector.events.semantic.profile'),
            value: audit.profileId,
          },
          {
            label: tr('cognitionInspector.events.semantic.schemaVersion'),
            value: audit.schemaVersion,
          },
          {
            label: tr('cognitionInspector.events.semantic.promptVersion'),
            value: audit.promptVersion,
          },
          {
            label: tr('cognitionInspector.events.semantic.evaluatorVersion'),
            value: audit.evaluatorVersion,
          },
          {
            label: tr('cognitionInspector.events.semantic.latency'),
            value: audit.latencyMs === null ? '—' : `${audit.latencyMs} ms`,
          },
          {
            label: tr('cognitionInspector.events.semantic.subject'),
            value: audit.subject ?? '—',
          },
          {
            label: tr('cognitionInspector.events.semantic.speechAct'),
            value: audit.speechAct ?? '—',
          },
          {
            label: tr('cognitionInspector.events.semantic.uncertainty'),
            value: audit.uncertainty === null ? '—' : formatDecimal(audit.uncertainty),
          },
        ]}
      />
      <View className="gap-2">
        <Text className="text-muted-foreground text-xs font-medium uppercase">
          {tr('cognitionInspector.events.semantic.claims')}
        </Text>
        {audit.claims.length ? (
          audit.claims.map((claim, index) => (
            <View
              key={`${String(claim.subject)}:${String(claim.label)}:${index}`}
              className="gap-2 rounded-md border p-3">
              <Text className="text-sm font-medium">
                #{index + 1} · {claim.label ?? '—'}
              </Text>
              <InfoRows
                rows={[
                  {
                    label: tr('cognitionInspector.events.semantic.claimSubject'),
                    value: claim.subject ?? '—',
                  },
                  {
                    label: tr('cognitionInspector.events.semantic.claimLabel'),
                    value: claim.label ?? '—',
                  },
                  {
                    label: tr('cognitionInspector.events.semantic.claimPolarity'),
                    value: claim.polarity ?? '—',
                  },
                  {
                    label: tr('cognitionInspector.events.semantic.claimAuthority'),
                    value: claim.authority ?? '—',
                  },
                  {
                    label: tr('cognitionInspector.events.semantic.rawProbability'),
                    value:
                      claim.rawProbability === null ? '—' : formatDecimal(claim.rawProbability),
                  },
                  {
                    label: tr('cognitionInspector.events.semantic.sourceCap'),
                    value: claim.sourceCap === null ? '—' : formatDecimal(claim.sourceCap),
                  },
                  {
                    label: tr('cognitionInspector.events.semantic.uncertaintyCap'),
                    value:
                      claim.uncertaintyCap === null ? '—' : formatDecimal(claim.uncertaintyCap),
                  },
                  {
                    label: tr('cognitionInspector.events.semantic.finalConfidence'),
                    value:
                      claim.finalConfidence === null ? '—' : formatDecimal(claim.finalConfidence),
                  },
                ]}
              />
            </View>
          ))
        ) : (
          <Text className="text-muted-foreground text-sm">—</Text>
        )}
      </View>
      <View className="gap-2">
        <Text className="text-muted-foreground text-xs font-medium uppercase">
          {tr('cognitionInspector.events.semantic.reasons')}
        </Text>
        {audit.reasonCodes.length ? (
          <ReferenceBadges values={audit.reasonCodes} />
        ) : (
          <Text className="text-muted-foreground text-sm">—</Text>
        )}
      </View>
    </View>
  );
}

function ThoughtsSection({
  error,
  hasMore,
  items,
  loading,
  onLoadMore,
  onRetry,
  tr,
  validating,
}: CursorSectionProps<CognitionThought>) {
  const state = deriveInspectorSectionState({ error, hasData: items.length > 0, loading });
  return (
    <FeedCard
      title={tr('cognitionInspector.thoughts.title')}
      description={tr('cognitionInspector.thoughts.description')}>
      {state === 'loading' ? <LoadingNotice tr={tr} /> : null}
      {state === 'error' ? (
        <ErrorNotice
          message={errorMessage(error, tr('cognitionInspector.thoughts.error'))}
          onRetry={onRetry}
          tr={tr}
        />
      ) : null}
      {state === 'empty' ? (
        <EmptyState
          title={tr('cognitionInspector.thoughts.empty.title')}
          description={tr('cognitionInspector.thoughts.empty.description')}
          icon={Lightbulb}
        />
      ) : null}
      {items.map((thought) => (
        <View key={thought.id} className="gap-3 rounded-lg border p-4">
          <View className="gap-2 sm:flex-row sm:items-start sm:justify-between">
            <Text className="min-w-0 flex-1 leading-6">{thought.content}</Text>
            <StatusBadge status={thought.status} />
          </View>
          <InfoRows
            rows={[
              { label: tr('cognitionInspector.thoughts.kind'), value: thought.kind },
              {
                label: tr('cognitionInspector.thoughts.factStatus'),
                value: thought.fact_status,
              },
              {
                label: tr('cognitionInspector.thoughts.confidence'),
                value: formatDecimal(thought.confidence),
              },
              {
                label: tr('cognitionInspector.thoughts.motivation'),
                value: formatDecimal(thought.expression_motivation),
              },
              {
                label: tr('cognitionInspector.thoughts.urgency'),
                value: formatDecimal(thought.urgency),
              },
              {
                label: tr('cognitionInspector.thoughts.expiresAt'),
                value: formatDate(thought.expires_at),
              },
              {
                label: tr('cognitionInspector.thoughts.expressedAt'),
                value: thought.expressed_at
                  ? formatDate(thought.expressed_at)
                  : tr('cognitionInspector.thoughts.notExpressed'),
              },
              {
                label: tr('cognitionInspector.thoughts.updatedAt'),
                value: formatDate(thought.updated_at),
              },
              {
                label: tr('cognitionInspector.thoughts.sourceEventSeq'),
                value: thought.source_event_seq,
              },
            ]}
          />
          <ReferenceGroup
            label={tr('cognitionInspector.thoughts.sources')}
            values={[
              ...thought.source_event_ids,
              ...thought.source_estimate_ids,
              ...thought.source_memory_ids,
            ]}
          />
        </View>
      ))}
      <CursorFooter
        error={items.length ? error : null}
        hasMore={hasMore}
        loading={validating}
        onLoadMore={onLoadMore}
        onRetry={onRetry}
        tr={tr}
      />
    </FeedCard>
  );
}

function DecisionsSection({
  detail,
  detailError,
  detailLoading,
  error,
  hasMore,
  items,
  loading,
  onLoadMore,
  onRetry,
  onRetryDetail,
  onSelect,
  selectedId,
  tr,
  validating,
}: CursorSectionProps<InitiativeDecisionSummary> & {
  selectedId: string | null;
  detail?: InitiativeDecisionDetail;
  detailLoading: boolean;
  detailError: unknown;
  onSelect: (id: string) => void;
  onRetryDetail: () => unknown;
}) {
  const state = deriveInspectorSectionState({ error, hasData: items.length > 0, loading });
  return (
    <FeedCard
      title={tr('cognitionInspector.decisions.title')}
      description={tr('cognitionInspector.decisions.description')}>
      {state === 'loading' ? <LoadingNotice tr={tr} /> : null}
      {state === 'error' ? (
        <ErrorNotice
          message={errorMessage(error, tr('cognitionInspector.decisions.error'))}
          onRetry={onRetry}
          tr={tr}
        />
      ) : null}
      {state === 'empty' ? (
        <EmptyState
          title={tr('cognitionInspector.decisions.empty.title')}
          description={tr('cognitionInspector.decisions.empty.description')}
          icon={Scale}
        />
      ) : null}
      {items.length ? (
        <View className="gap-4 lg:flex-row lg:items-start">
          <View className="gap-2 lg:w-[38%]">
            {items.map((decision) => {
              const boundary = deriveDecisionSummaryBoundaryState(decision, {
                detail,
                detailLoading,
                selectedId,
              });
              return (
                <Button
                  key={decision.id}
                  variant={selectedId === decision.id ? 'secondary' : 'outline'}
                  className="h-auto items-start justify-start p-3"
                  onPress={() => onSelect(decision.id)}>
                  <View className="min-w-0 flex-1 gap-1">
                    <View className="flex-row flex-wrap items-center gap-2">
                      <Text className="font-medium">{decision.action}</Text>
                      <StatusBadge status={decision.outcome} />
                    </View>
                    <Text className="text-muted-foreground text-xs" numberOfLines={2}>
                      {decision.reason_code}
                    </Text>
                    <Text className="text-muted-foreground text-xs">
                      U {formatDecimal(decision.utility)} · {formatDate(decision.evaluated_at)}
                    </Text>
                    {boundary === 'pending_detail' ? (
                      <Text className="text-muted-foreground text-xs">
                        {tr('cognitionInspector.decisions.repetition.verifyDetail')}
                      </Text>
                    ) : boundary === 'untrusted' ? (
                      <Text className="text-destructive text-xs">
                        {tr('cognitionInspector.decisions.boundaryUntrusted')}
                      </Text>
                    ) : null}
                  </View>
                </Button>
              );
            })}
            <CursorFooter
              error={error}
              hasMore={hasMore}
              loading={validating}
              onLoadMore={onLoadMore}
              onRetry={onRetry}
              tr={tr}
            />
          </View>
          <View className="min-w-0 flex-1 rounded-lg border p-4">
            <DecisionDetail
              detail={detail}
              error={detailError}
              loading={detailLoading}
              onRetry={onRetryDetail}
              selectedId={selectedId}
              tr={tr}
            />
          </View>
        </View>
      ) : null}
    </FeedCard>
  );
}

function DecisionDetail({
  detail,
  error,
  loading,
  onRetry,
  selectedId,
  tr,
}: {
  detail?: InitiativeDecisionDetail;
  error: unknown;
  loading: boolean;
  onRetry: () => unknown;
  selectedId: string | null;
  tr: Translation;
}) {
  if (!selectedId) {
    return (
      <Text className="text-muted-foreground text-sm">
        {tr('cognitionInspector.decisions.detail.empty')}
      </Text>
    );
  }
  if (loading && !detail) {
    return (
      <Text className="text-muted-foreground text-sm">
        {tr('cognitionInspector.decisions.detail.loading')}
      </Text>
    );
  }
  if (error && !detail) {
    return (
      <ErrorNotice
        message={errorMessage(error, tr('cognitionInspector.decisions.detail.error'))}
        onRetry={onRetry}
        tr={tr}
      />
    );
  }
  if (!detail) return null;

  const delivery = deriveDecisionDeliveryView(detail);
  const voiceDelivery = deriveVoiceDeliveryView(detail.voice_delivery, {
    sourceEventSequence: detail.source_event_sequence,
    generationId: detail.generation?.id,
    decisionId: detail.id,
    action: detail.action,
  });
  const trusted = isTrustedDecisionBoundary(detail);
  const expressionPreview = selectWouldExpressionPreview(detail.would_expression);
  const repetitionAudit = deriveRepetitionAudit(detail.context, detail.source_event_sequence);
  const concreteAffect = detail.decision.record?.user_affect_label ?? null;
  return (
    <View className="gap-5">
      {error ? (
        <InlineError
          message={errorMessage(error, tr('cognitionInspector.decisions.detail.error'))}
        />
      ) : null}
      <View className="gap-2">
        <Badge variant={trusted ? 'default' : 'destructive'} className="self-start">
          <Text>
            {tr(
              trusted
                ? 'cognitionInspector.decisions.boundaryTrusted'
                : 'cognitionInspector.decisions.boundaryUntrusted'
            )}
          </Text>
        </Badge>
        {trusted ? (
          <Badge variant="outline" className="self-start">
            <Text>{tr(`cognitionInspector.decisions.delivery.${delivery.kind}`)}</Text>
          </Badge>
        ) : null}
        <Text className="font-semibold">{detail.action}</Text>
        <Text className="text-muted-foreground text-xs" selectable>
          {detail.id}
        </Text>
      </View>
      <View className="bg-muted/30 gap-3 rounded-lg border border-dashed p-4">
        <View className="flex-row flex-wrap items-center justify-between gap-2">
          <Text className="font-semibold">
            {tr('cognitionInspector.decisions.expression.title')}
          </Text>
          <Badge variant="outline">
            <Text>{tr('cognitionInspector.decisions.expression.previewBoundary')}</Text>
          </Badge>
        </View>
        {expressionPreview.kind === 'utterance' ? (
          <Text className="text-sm leading-6" selectable>
            “{expressionPreview.value}”
          </Text>
        ) : expressionPreview.kind === 'nonverbal' ? (
          <View className="gap-1">
            <Text className="text-muted-foreground text-xs">
              {tr('cognitionInspector.decisions.expression.nonverbal')}
            </Text>
            <Text className="text-sm" selectable>
              {expressionPreview.value}
            </Text>
          </View>
        ) : (
          <Text className="text-muted-foreground text-sm">
            {tr('cognitionInspector.decisions.expression.none')}
          </Text>
        )}
      </View>
      <GenerationAudit detail={detail} tr={tr} />
      <DeliveryReceiptRows
        web={
          delivery.kind === 'web_chat_persisted'
            ? 'completed'
            : delivery.kind === 'untrusted'
              ? 'untrusted'
              : 'not_delivered'
        }
        voice={voiceDelivery}
      />
      <InfoRows
        rows={[
          {
            label: tr('cognitionInspector.events.sequence'),
            value: detail.source_event_sequence,
          },
          { label: 'Episode ID', value: detail.decision.record?.episode_id },
          { label: tr('cognitionInspector.decisions.outcome'), value: detail.outcome },
          { label: tr('cognitionInspector.decisions.reason'), value: detail.reason_code },
          {
            label: tr('cognitionInspector.decisions.utility'),
            value: formatDecimal(detail.utility),
          },
          {
            label: tr('cognitionInspector.decisions.evaluatedAt'),
            value: formatDate(detail.evaluated_at),
          },
          {
            label: tr('cognitionInspector.decisions.deliveryAttempted'),
            value:
              detail.delivery_attempted === true
                ? tr('common.yes')
                : detail.delivery_attempted === false
                  ? tr('common.no')
                  : '—',
          },
          {
            label: tr('cognitionInspector.decisions.deliveryStatus'),
            value: detail.delivery_status,
          },
          {
            label: tr('cognitionInspector.decisions.deliveryTrigger'),
            value: detail.delivery?.delivery_kind,
          },
        ]}
      />

      {repetitionAudit ? (
        <View
          className={
            repetitionAudit.trusted
              ? 'border-primary/30 bg-primary/5 gap-3 rounded-lg border p-4'
              : 'border-destructive/40 gap-3 rounded-lg border p-4'
          }>
          <View className="flex-row flex-wrap items-center gap-2">
            <Text className="font-semibold">
              {tr('cognitionInspector.decisions.repetition.title')}
            </Text>
            <Badge variant={repetitionAudit.trusted ? 'secondary' : 'destructive'}>
              <Text>
                {tr(
                  repetitionAudit.trusted
                    ? 'cognitionInspector.decisions.repetition.trusted'
                    : 'cognitionInspector.decisions.repetition.untrusted'
                )}
              </Text>
            </Badge>
          </View>
          {repetitionAudit.trusted ? (
            <>
              <Text className="text-muted-foreground text-sm leading-5">
                {tr('cognitionInspector.decisions.repetition.terminal')}
              </Text>
              <InfoRows
                rows={[
                  {
                    label: tr('cognitionInspector.decisions.repetition.currentAffect'),
                    value: concreteAffect ?? '—',
                  },
                  {
                    label: tr('cognitionInspector.decisions.repetition.careFamily'),
                    value: repetitionAudit.careFamily,
                  },
                  {
                    label: tr('cognitionInspector.decisions.repetition.policy'),
                    value: repetitionAudit.policyVersion,
                  },
                  {
                    label: tr('cognitionInspector.decisions.repetition.priorEvent'),
                    value: repetitionAudit.matchedSourceEventSequence,
                  },
                  {
                    label: tr('cognitionInspector.decisions.repetition.priorDelivery'),
                    value: repetitionAudit.matchedDeliveryId,
                  },
                  {
                    label: tr('cognitionInspector.decisions.repetition.priorDecision'),
                    value: repetitionAudit.matchedDecisionId,
                  },
                  {
                    label: tr('cognitionInspector.decisions.repetition.priorThought'),
                    value: repetitionAudit.matchedThoughtId,
                  },
                  {
                    label: tr('cognitionInspector.decisions.repetition.priorMessage'),
                    value: repetitionAudit.matchedMessageId,
                  },
                  {
                    label: tr('cognitionInspector.decisions.repetition.age'),
                    value: `${repetitionAudit.ageSeconds}s / ${repetitionAudit.windowSeconds}s`,
                  },
                  {
                    label: tr('cognitionInspector.decisions.repetition.deferred'),
                    value: tr('common.no'),
                  },
                ]}
              />
            </>
          ) : (
            <Text className="text-destructive text-sm leading-5">
              {tr('cognitionInspector.decisions.repetition.untrustedDescription')}
            </Text>
          )}
        </View>
      ) : null}

      {delivery.conversationId ? (
        <Button
          variant="outline"
          onPress={() => router.push(`/chat?conversation=${delivery.conversationId}` as Href)}>
          <Icon as={MessageCircle} className="size-4" />
          <Text>{tr('cognitionInspector.decisions.openConversation')}</Text>
          <Icon as={ArrowRight} className="size-4" />
        </Button>
      ) : null}

      <DetailBlock title={tr('cognitionInspector.decisions.candidates')}>
        {detail.candidates.length ? (
          detail.candidates.map((candidate) => (
            <View key={candidate.id} className="flex-row items-center justify-between gap-3">
              <Text className="text-sm">{candidate.action}</Text>
              <Text className="text-muted-foreground text-xs">
                {formatDecimal(candidate.motive_strength)}
              </Text>
            </View>
          ))
        ) : (
          <Text className="text-muted-foreground text-sm">—</Text>
        )}
      </DetailBlock>

      <DetailBlock title={tr('cognitionInspector.decisions.score')}>
        <FriendlyRecord value={detail.decision.score} maxItems={20} />
      </DetailBlock>

      <DetailBlock title={tr('cognitionInspector.decisions.context')}>
        <FriendlyRecord value={detail.context} maxItems={20} />
      </DetailBlock>

      <DetailBlock title={tr('cognitionInspector.decisions.estimate')}>
        {detail.estimate ? (
          <View className="gap-2">
            <StatusBadge status={detail.estimate.status} />
            {detail.estimate.candidates.map((candidate) => (
              <MeterRow
                key={candidate.label}
                label={candidate.label}
                value={candidate.probability}
              />
            ))}
          </View>
        ) : (
          <Text className="text-muted-foreground text-sm">—</Text>
        )}
      </DetailBlock>

      <DetailBlock title={tr('cognitionInspector.decisions.thought')}>
        <Text className={detail.thought ? 'text-sm leading-5' : 'text-muted-foreground text-sm'}>
          {detail.thought?.content ?? '—'}
        </Text>
      </DetailBlock>

      <DetailBlock title={tr('cognitionInspector.decisions.versions')}>
        <InfoRows
          rows={[
            { label: tr('cognitionInspector.state.configVersion'), value: detail.config_version },
            { label: 'Evaluator', value: detail.evaluator_version },
            { label: 'Model', value: detail.model_version },
            { label: 'Prompt', value: detail.prompt_version },
          ]}
        />
      </DetailBlock>
    </View>
  );
}

function GenerationAudit({ detail, tr }: { detail: InitiativeDecisionDetail; tr: Translation }) {
  if (!detail.generation) return null;
  const generation = deriveGenerationAuditView(
    detail.generation,
    detail.source_event_sequence,
    detail.id
  );
  return (
    <View
      className={
        generation
          ? 'border-primary/30 bg-primary/5 gap-3 rounded-lg border p-4'
          : 'border-destructive/40 gap-3 rounded-lg border p-4'
      }>
      <View className="flex-row flex-wrap items-center justify-between gap-2">
        <Text className="font-semibold">{tr('cognitionInspector.decisions.generation.title')}</Text>
        <Badge variant={generation ? 'secondary' : 'destructive'}>
          <Text>
            {tr(
              generation
                ? 'cognitionInspector.decisions.generation.verified'
                : 'cognitionInspector.decisions.generation.untrusted'
            )}
          </Text>
        </Badge>
      </View>
      {generation ? (
        <>
          <InfoRows
            rows={[
              {
                label: tr('cognitionInspector.decisions.generation.status'),
                value: generation.status,
              },
              ...(generation.failureCode
                ? [
                    {
                      label: tr('cognitionInspector.decisions.generation.failure'),
                      value: generation.failureCode,
                    },
                  ]
                : []),
              {
                label: tr('cognitionInspector.decisions.generation.provider'),
                value: generation.provider ?? '—',
              },
              {
                label: tr('cognitionInspector.decisions.generation.model'),
                value: generation.model ?? '—',
              },
              {
                label: tr('cognitionInspector.decisions.generation.utterance'),
                value: generation.utterance ?? '—',
              },
            ]}
          />
          <View className="gap-2">
            <Text className="text-muted-foreground text-sm">
              {tr('cognitionInspector.decisions.generation.groundingRefs')}
            </Text>
            {generation.groundingRefs.length ? (
              generation.groundingRefs.map((reference) => (
                <Text key={reference} className="text-sm" selectable>
                  {reference}
                </Text>
              ))
            ) : (
              <Text className="text-muted-foreground text-sm">
                {tr('cognitionInspector.decisions.generation.none')}
              </Text>
            )}
          </View>
        </>
      ) : (
        <Text className="text-destructive text-sm leading-5">
          {tr('cognitionInspector.decisions.generation.untrustedDescription')}
        </Text>
      )}
    </View>
  );
}

type CursorSectionProps<T> = {
  items: T[];
  loading: boolean;
  validating: boolean;
  error: unknown;
  hasMore: boolean;
  onLoadMore: () => unknown;
  onRetry: () => unknown;
  tr: Translation;
};

function FeedCard({
  children,
  description,
  title,
}: {
  children: React.ReactNode;
  description: string;
  title: string;
}) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>{title}</CardTitle>
        <CardDescription>{description}</CardDescription>
      </CardHeader>
      <CardContent className="gap-4">{children}</CardContent>
    </Card>
  );
}

function DetailBlock({ children, title }: { children: React.ReactNode; title: string }) {
  return (
    <View className="gap-3">
      <Text className="text-sm font-medium">{title}</Text>
      <View className="bg-muted/40 gap-2 rounded-lg p-3">{children}</View>
    </View>
  );
}

function CursorFooter({
  error,
  hasMore,
  loading,
  onLoadMore,
  onRetry,
  tr,
}: {
  error: unknown;
  hasMore: boolean;
  loading: boolean;
  onLoadMore: () => unknown;
  onRetry: () => unknown;
  tr: Translation;
}) {
  if (error) {
    return (
      <View className="gap-2">
        <InlineError message={errorMessage(error, String(error))} />
        <Button variant="outline" size="sm" onPress={onRetry}>
          <Text>{tr('cognitionInspector.action.retry')}</Text>
        </Button>
      </View>
    );
  }
  if (!hasMore) return null;
  return (
    <Button variant="outline" onPress={onLoadMore} disabled={loading}>
      <Icon as={Clock3} className="size-4" />
      <Text>
        {loading
          ? tr('cognitionInspector.action.loadingMore')
          : tr('cognitionInspector.action.loadMore')}
      </Text>
    </Button>
  );
}

function LoadingNotice({ tr }: { tr: Translation }) {
  return (
    <View className="items-center gap-2 py-8">
      <Icon as={Brain} className="text-muted-foreground size-5" />
      <Text className="text-muted-foreground text-sm">{tr('common.loading')}</Text>
    </View>
  );
}

function ErrorNotice({
  message,
  onRetry,
  tr,
}: {
  message: string;
  onRetry: () => unknown;
  tr: Translation;
}) {
  return (
    <View className="border-destructive/40 items-center gap-3 rounded-lg border p-6">
      <Icon as={CircleAlert} className="text-destructive size-5" />
      <Text className="text-destructive text-center text-sm">{message}</Text>
      <Button variant="outline" size="sm" onPress={onRetry}>
        <Text>{tr('cognitionInspector.action.retry')}</Text>
      </Button>
    </View>
  );
}

function InlineError({ message }: { message: string }) {
  return <Text className="text-destructive text-sm">{message}</Text>;
}

function ReferenceGroup({ label, values }: { label: string; values: string[] }) {
  if (!values.length) return null;
  return (
    <View className="gap-2">
      <Text className="text-muted-foreground text-xs font-medium uppercase">{label}</Text>
      <ReferenceBadges values={values} />
    </View>
  );
}

function ReferenceBadges({ values }: { values: string[] }) {
  if (!values.length) return null;
  return (
    <View className="flex-row flex-wrap gap-2">
      {[...new Set(values)].map((value) => (
        <Badge key={value} variant="outline">
          <Text selectable>{value}</Text>
        </Badge>
      ))}
    </View>
  );
}

function MeterRow({ label, value }: { label: string; value: number }) {
  const normalized = Number.isFinite(value) ? Math.min(1, Math.max(0, value)) : 0;
  return (
    <View className="gap-1.5">
      <View className="flex-row items-center justify-between gap-3">
        <Text className="text-sm">{label}</Text>
        <Text className="text-muted-foreground text-xs">{formatPercent(normalized)}</Text>
      </View>
      <Progress value={normalized * 100} />
    </View>
  );
}

function formatPercent(value: number) {
  return `${Math.round(value * 100)}%`;
}

function formatDecimal(value: number) {
  return Number.isFinite(value) ? value.toFixed(3) : '—';
}

function formatVector(vector: { valence: number; arousal: number; calmness: number }) {
  return `V ${formatDecimal(vector.valence)} · A ${formatDecimal(vector.arousal)} · C ${formatDecimal(vector.calmness)}`;
}

function formatDate(value: string) {
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? value : date.toLocaleString();
}

function errorMessage(error: unknown, fallback: string) {
  return error instanceof Error && error.message ? error.message : fallback;
}
