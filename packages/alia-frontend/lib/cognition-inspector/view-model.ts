import type { CognitionGenerationFailureCode } from '@/lib/api/types';

export type InspectorSectionState = 'loading' | 'error' | 'empty' | 'data';

const MAX_DOMAIN_ID_LENGTH = 4_096;

export type WouldExpressionPreview =
  | { kind: 'utterance'; value: string }
  | { kind: 'nonverbal'; value: string }
  | { kind: 'none' };

export type CognitionBoundaryKind = 'shadow' | 'active_observation_driven' | 'untrusted';

export type DecisionDeliveryKind =
  | 'shadow'
  | 'not_attempted'
  | 'generation_terminal_silent'
  | 'web_chat_persisted'
  | 'failed'
  | 'untrusted';

export type DecisionDeliveryView = {
  kind: DecisionDeliveryKind;
  trusted: boolean;
  conversationId: string | null;
};

export type VoiceDeliveryKind =
  | 'unavailable'
  | 'pending'
  | 'completed'
  | 'skipped'
  | 'failed'
  | 'untrusted';

export type VoiceDeliveryView = {
  kind: VoiceDeliveryKind;
  trusted: boolean;
  id: string | null;
  targetChannelId: string | null;
  reasonCode: string | null;
  acceptedAt: string | null;
  completedAt: string | null;
};

export type VoiceDeliveryIdentity = {
  sourceEventSequence: unknown;
  generationId: unknown;
  decisionId: unknown;
  action: unknown;
};

export type DecisionSummaryBoundaryState = 'trusted' | 'pending_detail' | 'untrusted';

export type ObservationReceiptKind = 'delivered' | 'suppressed' | 'silent' | 'untrusted';

export type ObservationReceiptView = {
  kind: ObservationReceiptKind;
  trusted: boolean;
  conversationId: string | null;
  decisionId: string | null;
  deliveryId: string | null;
  messageId: string | null;
  repetition: RepetitionAuditView | null;
};

export type RepetitionAuditView = {
  present: true;
  trusted: boolean;
  repetition: number | null;
  policyVersion: string | null;
  windowSeconds: number | null;
  careFamily: string | null;
  matchedDeliveryId: string | null;
  matchedSourceEventSequence: number | null;
  matchedDecisionId: string | null;
  matchedThoughtId: string | null;
  matchedMessageId: string | null;
  priorCompletedAt: string | null;
  priorSourceEventReceivedAt: string | null;
  currentEventReceivedAt: string | null;
  ageSeconds: number | null;
  sameCareFamily: boolean | null;
  sameContent: boolean | null;
  deferredDelivery: boolean | null;
};

export type CognitionGenerationStatus =
  | 'in_progress'
  | 'generated'
  | 'abstained'
  | 'timed_out'
  | 'unavailable'
  | 'invalid_output'
  | 'interrupted';

export type GenerationAuditView = {
  id: string;
  status: CognitionGenerationStatus;
  failureCode: CognitionGenerationFailureCode | null;
  provider: string | null;
  model: string | null;
  utterance: string | null;
  groundingRefs: string[];
};

const TERMINAL_GENERATION_STATUS_BY_DELIVERY = {
  generation_abstained: 'abstained',
  generation_timed_out: 'timed_out',
  generation_unavailable: 'unavailable',
  generation_invalid_output: 'invalid_output',
  generation_interrupted: 'interrupted',
  generation_integrity_failed: 'generated',
} as const satisfies Record<string, CognitionGenerationStatus>;

const COGNITION_GENERATION_FAILURE_CODES = [
  'invalid_request',
  'empty_content',
  'response_too_large',
  'output_truncated',
  'non_json',
  'non_object',
  'unexpected_fields',
  'invalid_field_shape',
  'schema_version_mismatch',
  'invalid_abstain_shape',
  'missing_utterance',
  'missing_dialogue_act',
  'invalid_utterance',
  'dialogue_act_mismatch',
  'question_limit_exceeded',
  'question_count_mismatch',
  'invalid_grounding_refs',
  'request_build_failed',
  'legacy_unclassified',
] as const satisfies readonly CognitionGenerationFailureCode[];

type SemanticInferenceInput = {
  status: string;
  schema_version: string;
  prompt_version: string;
  profile_id: string;
  provider_id: string | null;
  model_version: string | null;
  evaluator_version: string;
  latency_ms: number | null;
  subject: string | null;
  speech_act: string | null;
  uncertainty: number | null;
  claims: unknown;
  reason_codes: unknown;
};

type CursorPage<T> = {
  items: T[];
  next_cursor: string | null;
  has_more: boolean;
};

export function flattenCursorPages<T extends { id: string }>(pages?: CursorPage<T>[]): T[] {
  const seen = new Set<string>();
  const items: T[] = [];
  for (const page of pages ?? []) {
    for (const item of page.items) {
      if (seen.has(item.id)) continue;
      seen.add(item.id);
      items.push(item);
    }
  }
  return items;
}

export function cursorHasMore<T>(pages?: CursorPage<T>[]) {
  const lastPage = pages?.at(-1);
  return Boolean(lastPage?.has_more && lastPage.next_cursor);
}

export function deriveInspectorSectionState({
  error,
  hasData,
  loading,
}: {
  error: unknown;
  hasData: boolean;
  loading: boolean;
}): InspectorSectionState {
  if (hasData) return 'data';
  if (loading) return 'loading';
  if (error) return 'error';
  return 'empty';
}

export function reconcileDecisionSelection<T extends { id: string }>(
  selectedId: string | null,
  items: T[]
) {
  if (selectedId && items.some((item) => item.id === selectedId)) return selectedId;
  return items[0]?.id ?? null;
}

export function selectWouldExpressionPreview(
  expression?: {
    utterance?: string | null;
    nonverbal_cue?: string | null;
  } | null
): WouldExpressionPreview {
  const utterance = typeof expression?.utterance === 'string' ? expression.utterance.trim() : '';
  if (utterance) return { kind: 'utterance', value: utterance };

  const nonverbalCue =
    typeof expression?.nonverbal_cue === 'string' ? expression.nonverbal_cue.trim() : '';
  if (nonverbalCue) return { kind: 'nonverbal', value: nonverbalCue };

  return { kind: 'none' };
}

export function buildSemanticInferenceAudit(inference?: SemanticInferenceInput | null) {
  if (!inference) return null;

  return {
    status: inference.status,
    schemaVersion: inference.schema_version,
    promptVersion: inference.prompt_version,
    profileId: inference.profile_id,
    providerId: inference.provider_id,
    modelVersion: inference.model_version,
    evaluatorVersion: inference.evaluator_version,
    latencyMs: inference.latency_ms,
    subject: inference.subject,
    speechAct: inference.speech_act,
    uncertainty: inference.uncertainty,
    claims: Array.isArray(inference.claims)
      ? inference.claims.filter(isRecord).map((claim) => ({
          subject: stringValue(claim.subject),
          label: stringValue(claim.label),
          polarity: stringValue(claim.polarity),
          authority: stringValue(claim.authority),
          rawProbability: finiteNumber(claim.raw_probability),
          sourceCap: finiteNumber(claim.source_cap),
          uncertaintyCap: finiteNumber(claim.uncertainty_cap),
          finalConfidence: finiteNumber(claim.final_confidence),
        }))
      : [],
    reasonCodes: Array.isArray(inference.reason_codes)
      ? inference.reason_codes.filter((value): value is string => typeof value === 'string')
      : [],
  };
}

export function deriveGenerationAuditView(
  value: unknown,
  expectedEventSequence: unknown,
  expectedDecisionId: unknown
): GenerationAuditView | null {
  if (!isRecord(value)) return null;
  const id = uuidString(value.id);
  const sourceEventSequence = positiveInteger(value.source_event_sequence);
  const decisionId = boundedDomainId(value.decision_id);
  const eventSequence = positiveInteger(expectedEventSequence);
  const expectedId = boundedDomainId(expectedDecisionId);
  const status = generationStatus(value.status);
  const failureCode = validatedGenerationFailureCode(status, value.failure_code);
  const provider = nullableDisplayString(value.provider);
  const model = nullableDisplayString(value.model);
  const utterance = nullableDisplayString(value.utterance);
  const groundingRefs = boundedStringArray(value.grounding_refs);
  if (
    !id ||
    !eventSequence ||
    sourceEventSequence !== eventSequence ||
    !expectedId ||
    decisionId !== expectedId ||
    !status ||
    failureCode === undefined ||
    provider === undefined ||
    model === undefined ||
    utterance === undefined ||
    !groundingRefs
  ) {
    return null;
  }
  return { id, status, failureCode, provider, model, utterance, groundingRefs };
}

export function deriveCognitionBoundaryKind(value: unknown): CognitionBoundaryKind {
  if (!isRecord(value)) return 'untrusted';
  if (
    value.runtime_mode === 'shadow' &&
    value.automatic_delivery_enabled === false &&
    value.delivery_status === 'shadow_not_delivered'
  ) {
    return 'shadow';
  }
  if (
    value.runtime_mode === 'active_observation_driven' &&
    value.automatic_delivery_enabled === true &&
    value.delivery_status === 'web_inbox_enabled'
  ) {
    return 'active_observation_driven';
  }
  return 'untrusted';
}

export function isTrustedCognitionBoundary(value: unknown) {
  return deriveCognitionBoundaryKind(value) !== 'untrusted';
}

export function deriveDecisionDeliveryView(value: unknown): DecisionDeliveryView {
  if (!isRecord(value)) {
    return { kind: 'untrusted', trusted: false, conversationId: null };
  }
  if (
    value.runtime_mode === 'shadow' &&
    value.delivery_attempted === false &&
    value.delivery_status === 'shadow_not_delivered' &&
    value.delivery === null &&
    hasNoGeneration(value)
  ) {
    return { kind: 'shadow', trusted: true, conversationId: null };
  }
  if (value.runtime_mode !== 'active_observation_driven') {
    return { kind: 'untrusted', trusted: false, conversationId: null };
  }
  if (
    value.delivery_status === 'not_attempted' &&
    value.delivery_attempted === false &&
    value.delivery === null
  ) {
    if (!hasNoGeneration(value)) {
      const generation = deriveGenerationAuditView(
        value.generation,
        value.source_event_sequence,
        value.id
      );
      if (generation?.status !== 'in_progress') {
        return { kind: 'untrusted', trusted: false, conversationId: null };
      }
    }
    const recentCareReason = value.reason_code === 'hard_stop:recent_affective_care';
    if (recentCareReason && !('context' in value)) {
      return { kind: 'untrusted', trusted: false, conversationId: null };
    }
    if ('context' in value) {
      const repetition = deriveRepetitionAudit(value.context, value.source_event_sequence);
      if (
        (recentCareReason &&
          (value.outcome !== 'blocked' ||
            value.action !== 'remain_silent' ||
            !repetition?.trusted)) ||
        (!recentCareReason && (repetition !== null || hasRepetitionMetadata(value.context)))
      ) {
        return { kind: 'untrusted', trusted: false, conversationId: null };
      }
    }
    return { kind: 'not_attempted', trusted: true, conversationId: null };
  }
  const terminalGenerationStatus = terminalGenerationStatusForDelivery(value.delivery_status);
  if (terminalGenerationStatus) {
    const generation = deriveGenerationAuditView(
      value.generation,
      value.source_event_sequence,
      value.id
    );
    if (
      value.delivery_attempted === false &&
      value.delivery === null &&
      value.outcome === 'selected' &&
      isSpokenAction(value.action) &&
      generation?.status === terminalGenerationStatus &&
      hasCleanNonRecentDecisionMetadata(value) &&
      !('context' in value && hasRepetitionMetadata(value.context))
    ) {
      return { kind: 'generation_terminal_silent', trusted: true, conversationId: null };
    }
    return { kind: 'untrusted', trusted: false, conversationId: null };
  }
  if (value.delivery_status === 'web_chat_persisted' && value.delivery_attempted === true) {
    if ('context' in value && hasRepetitionMetadata(value.context)) {
      return { kind: 'untrusted', trusted: false, conversationId: null };
    }
    const generation = deriveGenerationAuditView(
      value.generation,
      value.source_event_sequence,
      value.id
    );
    if (
      generation?.status !== 'generated' ||
      !generation.utterance ||
      generation.groundingRefs.length === 0
    ) {
      return { kind: 'untrusted', trusted: false, conversationId: null };
    }
    const receipt = verifiedAutomaticDelivery(
      value.delivery,
      value.source_event_sequence,
      value,
      generation.id
    );
    if (!receipt) {
      return { kind: 'untrusted', trusted: false, conversationId: null };
    }
    return {
      kind: 'web_chat_persisted',
      trusted: true,
      conversationId: receipt.conversationId,
    };
  }
  return { kind: 'untrusted', trusted: false, conversationId: null };
}

export function isTrustedDecisionBoundary(value: unknown) {
  return deriveDecisionDeliveryView(value).trusted;
}

export function deriveVoiceDeliveryView(
  value: unknown,
  expected: VoiceDeliveryIdentity
): VoiceDeliveryView {
  const unavailable: VoiceDeliveryView = {
    kind: 'unavailable',
    trusted: true,
    id: null,
    targetChannelId: null,
    reasonCode: null,
    acceptedAt: null,
    completedAt: null,
  };
  const untrusted: VoiceDeliveryView = { ...unavailable, kind: 'untrusted', trusted: false };
  if (value === undefined || value === null) return unavailable;
  if (!isRecord(value)) return untrusted;

  const id = uuidString(value.id);
  const sourceEventSequence = positiveInteger(value.source_event_sequence);
  const expectedSourceEventSequence = positiveInteger(expected.sourceEventSequence);
  const generationId = uuidString(value.generation_id);
  const expectedGenerationId = uuidString(expected.generationId);
  const decisionId = boundedDomainId(value.decision_id);
  const expectedDecisionId = boundedDomainId(expected.decisionId);
  const episodeId = boundedDomainId(value.episode_id);
  const action = nonEmptyString(value.action);
  const expectedAction = nonEmptyString(expected.action);
  const targetChannelId =
    value.target_channel_id === null ? null : boundedDomainId(value.target_channel_id);
  const reasonCode = value.reason_code === null ? null : boundedDomainId(value.reason_code);
  const acceptedAt = voiceInstantString(value.accepted_at);
  const completedAt = value.completed_at === null ? null : voiceInstantString(value.completed_at);
  const status =
    value.status === 'pending' ||
    value.status === 'completed' ||
    value.status === 'skipped' ||
    value.status === 'failed'
      ? value.status
      : null;

  if (
    !id ||
    !sourceEventSequence ||
    sourceEventSequence !== expectedSourceEventSequence ||
    !generationId ||
    generationId !== expectedGenerationId ||
    !decisionId ||
    decisionId !== expectedDecisionId ||
    !episodeId ||
    !action ||
    action !== expectedAction ||
    !isSpokenAction(action) ||
    value.delivery_kind !== 'affective_automatic' ||
    value.observation_provenance !== 'operator_simulation' ||
    value.channel !== 'embedded' ||
    (targetChannelId === null && value.target_channel_id !== null) ||
    (reasonCode === null && value.reason_code !== null) ||
    (completedAt === null && value.completed_at !== null) ||
    !acceptedAt ||
    !status
  ) {
    return untrusted;
  }

  const terminal = status !== 'pending';
  const requiresTarget = status === 'completed';
  const requiresReason = status === 'skipped' || status === 'failed';
  if (
    (requiresTarget && !targetChannelId) ||
    requiresReason !== Boolean(reasonCode) ||
    terminal !== Boolean(completedAt) ||
    (completedAt !== null && Date.parse(completedAt) < Date.parse(acceptedAt))
  ) {
    return untrusted;
  }

  return {
    kind: status,
    trusted: true,
    id,
    targetChannelId,
    reasonCode,
    acceptedAt,
    completedAt,
  };
}

export function deriveDecisionSummaryBoundaryState(
  summary: unknown,
  {
    detail,
    detailLoading,
    selectedId,
  }: {
    detail: unknown;
    detailLoading: boolean;
    selectedId: unknown;
  }
): DecisionSummaryBoundaryState {
  if (!isRecord(summary)) return 'untrusted';
  if (summary.reason_code !== 'hard_stop:recent_affective_care') {
    return isTrustedDecisionBoundary(summary) ? 'trusted' : 'untrusted';
  }

  const summaryId = boundedDomainId(summary.id);
  const summarySequence = positiveInteger(summary.source_event_sequence);
  if (
    !summaryId ||
    !summarySequence ||
    summary.runtime_mode !== 'active_observation_driven' ||
    summary.delivery_attempted !== false ||
    summary.delivery_status !== 'not_attempted' ||
    summary.delivery !== null ||
    summary.action !== 'remain_silent' ||
    summary.outcome !== 'blocked'
  ) {
    return 'untrusted';
  }

  if (
    detailLoading ||
    selectedId !== summaryId ||
    !isRecord(detail) ||
    boundedDomainId(detail.id) !== summaryId
  ) {
    return 'pending_detail';
  }
  if (positiveInteger(detail.source_event_sequence) !== summarySequence) return 'untrusted';

  return isTrustedDecisionBoundary(detail) ? 'trusted' : 'untrusted';
}

export function deliveredObservationConversationId(value: unknown) {
  return deriveObservationReceiptView(value).conversationId;
}

export function deriveObservationReceiptView(value: unknown): ObservationReceiptView {
  const untrusted: ObservationReceiptView = {
    kind: 'untrusted',
    trusted: false,
    conversationId: null,
    decisionId: null,
    deliveryId: null,
    messageId: null,
    repetition: null,
  };
  if (!isRecord(value)) return untrusted;
  if (
    value.observation_provenance !== 'operator_simulation' ||
    value.delivery_trigger !== 'affective_automatic'
  ) {
    return untrusted;
  }
  const decision = isRecord(value.decision) ? value.decision : null;
  const event = isRecord(value.event) ? value.event : null;
  const eventSequence = positiveInteger(value.event_sequence);
  const eventId = event ? boundedDomainId(event.id) : null;
  if (
    !decision ||
    !event ||
    !eventSequence ||
    event.sequence !== eventSequence ||
    !eventId ||
    !eventId.startsWith('web-affective-observation:') ||
    event.kind !== 'dialogue.user_text' ||
    event.actor !== 'user' ||
    event.origin !== 'user_input' ||
    event.channel_id !== 'web' ||
    isoInstant(event.received_at) === null ||
    !Array.isArray(event.evidence_refs) ||
    !event.evidence_refs.includes('provenance:operator_simulation') ||
    !event.evidence_refs.includes('source:personality_lab_web') ||
    event.processing_status !== 'processed'
  ) {
    return untrusted;
  }
  const decisionId = boundedDomainId(decision.id);
  if (
    !decisionId ||
    decision.runtime_mode !== 'active_observation_driven' ||
    decision.delivery_status !== value.delivery_status
  ) {
    return untrusted;
  }
  if (value.delivery_status === 'web_chat_persisted') {
    if (!hasCleanNonRecentDecisionMetadata(decision)) return untrusted;
    const generation = deriveGenerationAuditView(value.generation, eventSequence, decisionId);
    if (
      generation?.status !== 'generated' ||
      !generation.utterance ||
      generation.groundingRefs.length === 0
    ) {
      return untrusted;
    }
    const receipt = verifiedAutomaticDelivery(value.delivery, eventSequence, decision, generation.id);
    if (!receipt) return untrusted;
    return {
      kind: 'delivered',
      trusted: true,
      conversationId: receipt.conversationId,
      decisionId,
      deliveryId: receipt.deliveryId,
      messageId: receipt.messageId,
      repetition: null,
    };
  }
  const terminalGenerationStatus = terminalGenerationStatusForDelivery(value.delivery_status);
  if (terminalGenerationStatus) {
    const generation = deriveGenerationAuditView(value.generation, eventSequence, decisionId);
    if (
      value.delivery !== null ||
      decision.delivery_attempted !== false ||
      decision.action === undefined ||
      !isSpokenAction(decision.action) ||
      decision.outcome !== 'selected' ||
      generation?.status !== terminalGenerationStatus ||
      !hasCleanNonRecentDecisionMetadata(decision)
    ) {
      return untrusted;
    }
    return {
      kind: 'silent',
      trusted: true,
      conversationId: null,
      decisionId,
      deliveryId: null,
      messageId: null,
      repetition: null,
    };
  }
  if (
    value.delivery_status === 'not_attempted' &&
    value.delivery === null &&
    hasNoGeneration(value) &&
    decision.delivery_attempted === false &&
    decision.action === 'remain_silent' &&
    (decision.outcome === 'silent' || decision.outcome === 'blocked')
  ) {
    const suppressed =
      decision.outcome === 'blocked' && decision.reason_code === 'hard_stop:recent_affective_care';
    const repetition = suppressed
      ? deriveRepetitionAudit(
          {
            recent_affective_care: decision.recent_affective_care,
            repetition: decision.repetition,
            repetition_basis: decision.repetition_basis,
          },
          eventSequence,
          event.received_at
        )
      : null;
    if (
      (suppressed && (!repetition?.trusted || decision.recent_affective_care !== true)) ||
      (!suppressed && !hasCleanNonRecentDecisionMetadata(decision))
    ) {
      return untrusted;
    }
    return {
      kind: suppressed ? 'suppressed' : 'silent',
      trusted: true,
      conversationId: null,
      decisionId,
      deliveryId: null,
      messageId: null,
      repetition,
    };
  }
  return untrusted;
}

export function buildEventDecisionIndex<T extends { id: string; source_event_sequence: number }>(
  decisions: readonly T[]
) {
  const index = new Map<number, T>();
  const ambiguous = new Set<number>();
  for (const decision of decisions) {
    const sequence = positiveInteger(decision.source_event_sequence);
    if (!sequence || ambiguous.has(sequence)) continue;
    if (index.has(sequence)) {
      index.delete(sequence);
      ambiguous.add(sequence);
      continue;
    }
    index.set(sequence, decision);
  }
  return index;
}

export function deriveRepetitionAudit(
  value: unknown,
  currentSourceEventSequence?: unknown,
  expectedCurrentEventReceivedAt?: unknown
): RepetitionAuditView | null {
  if (!isRecord(value)) return null;
  const recent = value.recent_affective_care;
  const basis = value.repetition_basis;
  if (recent !== true && basis == null) return null;
  const empty: RepetitionAuditView = {
    present: true,
    trusted: false,
    repetition: finiteNumber(value.repetition),
    policyVersion: null,
    windowSeconds: null,
    careFamily: null,
    matchedDeliveryId: null,
    matchedSourceEventSequence: null,
    matchedDecisionId: null,
    matchedThoughtId: null,
    matchedMessageId: null,
    priorCompletedAt: null,
    priorSourceEventReceivedAt: null,
    currentEventReceivedAt: null,
    ageSeconds: null,
    sameCareFamily: null,
    sameContent: null,
    deferredDelivery: null,
  };
  if (recent !== true || !isRecord(basis)) return empty;
  const policyVersion = nonEmptyString(basis.policy_version);
  const windowSeconds = positiveInteger(basis.window_seconds);
  const careFamily = nonEmptyString(basis.care_family);
  const matchedDeliveryId = uuidString(basis.matched_delivery_id);
  const matchedSourceEventSequence = positiveInteger(basis.matched_source_event_seq);
  const matchedDecisionId = boundedDomainId(basis.matched_decision_id);
  const matchedThoughtId = boundedDomainId(basis.matched_thought_id);
  const matchedMessageId = uuidString(basis.matched_message_id);
  const priorCompletedAt = isoInstantString(basis.prior_completed_at);
  const priorSourceEventReceivedAt = isoInstantString(basis.prior_source_event_received_at);
  const currentEventReceivedAt = isoInstantString(basis.current_event_received_at);
  const ageSeconds = nonNegativeNumber(basis.age_seconds);
  const sameCareFamily = booleanValue(basis.same_care_family);
  const sameContent = booleanValue(basis.same_content);
  const deferredDelivery = booleanValue(basis.deferred_delivery);
  const repetition = finiteNumber(value.repetition);
  const currentSequence = positiveInteger(currentSourceEventSequence);
  const expectedCurrentReceivedMs = isoInstant(expectedCurrentEventReceivedAt);
  const priorReceivedMs = isoInstant(priorSourceEventReceivedAt);
  const currentReceivedMs = isoInstant(currentEventReceivedAt);
  const expectedAgeSeconds =
    priorReceivedMs === null || currentReceivedMs === null
      ? null
      : Math.max(0, Math.floor((currentReceivedMs - priorReceivedMs) / 1_000));
  const trusted = Boolean(
    repetition === 1 &&
    policyVersion === 'recent-affective-care-v1' &&
    windowSeconds === 7_200 &&
    careFamily === 'inferred_negative_affective_support' &&
    matchedDeliveryId &&
    matchedSourceEventSequence &&
    (!currentSequence || matchedSourceEventSequence < currentSequence) &&
    matchedDecisionId &&
    matchedThoughtId &&
    matchedMessageId &&
    priorCompletedAt &&
    priorSourceEventReceivedAt &&
    currentEventReceivedAt &&
    (expectedCurrentReceivedMs === null || currentReceivedMs === expectedCurrentReceivedMs) &&
    ageSeconds !== null &&
    ageSeconds < 7_200 &&
    expectedAgeSeconds !== null &&
    ageSeconds === expectedAgeSeconds &&
    sameCareFamily !== null &&
    sameContent !== null &&
    (sameCareFamily || sameContent) &&
    deferredDelivery === false
  );
  return {
    present: true,
    trusted,
    repetition: trusted ? repetition : null,
    policyVersion: trusted ? policyVersion : null,
    windowSeconds: trusted ? windowSeconds : null,
    careFamily: trusted ? careFamily : null,
    matchedDeliveryId: trusted ? matchedDeliveryId : null,
    matchedSourceEventSequence: trusted ? matchedSourceEventSequence : null,
    matchedDecisionId: trusted ? matchedDecisionId : null,
    matchedThoughtId: trusted ? matchedThoughtId : null,
    matchedMessageId: trusted ? matchedMessageId : null,
    priorCompletedAt: trusted ? priorCompletedAt : null,
    priorSourceEventReceivedAt: trusted ? priorSourceEventReceivedAt : null,
    currentEventReceivedAt: trusted ? currentEventReceivedAt : null,
    ageSeconds: trusted ? ageSeconds : null,
    sameCareFamily: trusted ? sameCareFamily : null,
    sameContent: trusted ? sameContent : null,
    deferredDelivery: trusted ? deferredDelivery : null,
  };
}

function verifiedAutomaticDelivery(
  value: unknown,
  expectedEventSequence: unknown,
  decision: Record<string, unknown>,
  expectedGenerationId: unknown
) {
  if (!isRecord(value)) return null;
  const eventSequence = positiveInteger(expectedEventSequence);
  const sourceEventSequence = positiveInteger(value.source_event_sequence);
  const expectedDecisionId = boundedDomainId(decision.id);
  const expectedAction = nonEmptyString(decision.action);
  const receiptDecisionId = boundedDomainId(value.decision_id);
  const receiptGenerationId = uuidString(value.generation_id);
  const generationId = uuidString(expectedGenerationId);
  const receiptAction = nonEmptyString(value.action);
  const receiptId = uuidString(value.id);
  const episodeId = boundedDomainId(value.episode_id);
  const conversationId = uuidString(value.conversation_id);
  const messageId = uuidString(value.message_id);
  const conversationEventId = uuidString(value.conversation_event_id);
  const turnId = uuidString(value.turn_id);
  const acceptedAt = isoInstant(value.accepted_at);
  const completedAt = isoInstant(value.completed_at);
  if (
    !eventSequence ||
    !generationId ||
    sourceEventSequence !== eventSequence ||
    decision.runtime_mode !== 'active_observation_driven' ||
    decision.delivery_attempted !== true ||
    decision.delivery_status !== 'web_chat_persisted' ||
    decision.outcome !== 'selected' ||
    (expectedAction !== 'comfort_statement' && expectedAction !== 'gentle_question') ||
    value.status !== 'completed' ||
    value.delivery_kind !== 'affective_automatic' ||
    value.observation_provenance !== 'operator_simulation' ||
    value.channel !== 'web' ||
    !receiptId ||
    !episodeId ||
    !conversationId ||
    !messageId ||
    !conversationEventId ||
    !turnId ||
    acceptedAt === null ||
    completedAt === null ||
    (acceptedAt !== null && completedAt !== null && completedAt < acceptedAt) ||
    !expectedDecisionId ||
    receiptGenerationId !== generationId ||
    receiptDecisionId !== expectedDecisionId ||
    receiptAction !== expectedAction
  ) {
    return null;
  }
  return { conversationId, deliveryId: receiptId, messageId };
}

function terminalGenerationStatusForDelivery(value: unknown): CognitionGenerationStatus | null {
  return typeof value === 'string' && value in TERMINAL_GENERATION_STATUS_BY_DELIVERY
    ? TERMINAL_GENERATION_STATUS_BY_DELIVERY[
        value as keyof typeof TERMINAL_GENERATION_STATUS_BY_DELIVERY
      ]
    : null;
}

function generationStatus(value: unknown): CognitionGenerationStatus | null {
  return value === 'in_progress' ||
    value === 'generated' ||
    value === 'abstained' ||
    value === 'timed_out' ||
    value === 'unavailable' ||
    value === 'invalid_output' ||
    value === 'interrupted'
    ? value
    : null;
}

export function validatedGenerationFailureCode(
  status: CognitionGenerationStatus | null,
  value: unknown
): CognitionGenerationFailureCode | null | undefined {
  if (status !== 'invalid_output') return value === null ? null : undefined;
  return typeof value === 'string' &&
    COGNITION_GENERATION_FAILURE_CODES.includes(value as CognitionGenerationFailureCode)
    ? (value as CognitionGenerationFailureCode)
    : undefined;
}

function isSpokenAction(value: unknown) {
  return value === 'comfort_statement' || value === 'gentle_question';
}

function hasNoGeneration(value: Record<string, unknown>) {
  return value.generation === undefined || value.generation === null;
}

function nullableDisplayString(value: unknown): string | null | undefined {
  if (value === null) return null;
  if (typeof value !== 'string' || value.length > MAX_DOMAIN_ID_LENGTH) return undefined;
  return value.trim() || null;
}

function boundedStringArray(value: unknown): string[] | null {
  if (!Array.isArray(value)) return null;
  const normalized = value.map(boundedDomainId);
  return normalized.every((item): item is string => item !== null) ? normalized : null;
}

function hasCleanNonRecentDecisionMetadata(value: Record<string, unknown>) {
  const recent = value.recent_affective_care;
  const repetition = value.repetition;
  const basis = value.repetition_basis;
  return (
    (recent === undefined || recent === false) &&
    (repetition === undefined || repetition === 0) &&
    (basis === undefined || basis === null)
  );
}

function hasRepetitionMetadata(value: unknown) {
  if (!isRecord(value)) return false;
  return (
    value.recent_affective_care === true ||
    (value.repetition !== undefined && value.repetition !== 0) ||
    (value.repetition_basis !== undefined && value.repetition_basis !== null)
  );
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === 'object' && !Array.isArray(value));
}

function stringValue(value: unknown) {
  return typeof value === 'string' ? value : null;
}

function nonEmptyString(value: unknown) {
  return typeof value === 'string' && value.trim() ? value : null;
}

function boundedDomainId(value: unknown) {
  const normalized = nonEmptyString(value);
  return normalized && normalized.length <= MAX_DOMAIN_ID_LENGTH ? normalized : null;
}

function positiveInteger(value: unknown) {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0 ? value : null;
}

function uuidString(value: unknown) {
  const normalized = nonEmptyString(value);
  return normalized &&
    /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(normalized)
    ? normalized
    : null;
}

function isoInstant(value: unknown) {
  const normalized = nonEmptyString(value);
  if (!normalized) return null;
  const timestamp = Date.parse(normalized);
  return Number.isFinite(timestamp) ? timestamp : null;
}

function isoInstantString(value: unknown) {
  return isoInstant(value) === null ? null : (value as string);
}

function voiceInstantString(value: unknown) {
  if (typeof value !== 'string') return null;
  const parts =
    /^(\d{4})-(\d{2})-(\d{2})[Tt](\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(?:[Zz]|[+-](\d{2}):(\d{2}))$/.exec(value);
  if (!parts) return null;
  const [year, month, day, hour, minute, second, offsetHour, offsetMinute] = parts
    .slice(1)
    .map((part) => Number(part ?? 0));
  const leapYear = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  const daysInMonth = [31, leapYear ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1];
  // Date.parse accepts local dates and rolls impossible dates into the next month.
  if (
    !daysInMonth ||
    day < 1 ||
    day > daysInMonth ||
    hour > 23 ||
    minute > 59 ||
    second > 59 ||
    offsetHour > 23 ||
    offsetMinute > 59
  ) {
    return null;
  }
  return isoInstantString(value);
}

function nonNegativeNumber(value: unknown) {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null;
}

function booleanValue(value: unknown) {
  return typeof value === 'boolean' ? value : null;
}

function finiteNumber(value: unknown) {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}
