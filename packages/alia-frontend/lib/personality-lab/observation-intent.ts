import type {
  CognitionGenerationFailureCode,
  CognitionObservationResponse,
} from '@/lib/api/types';

export type ObservationIntentStatus =
  | 'submitting'
  | 'processing'
  | 'resolved'
  | 'retryable_error'
  | 'conflict'
  | 'recovered';

export type ObservationIntentRecoverableStatus = Exclude<ObservationIntentStatus, 'recovered'>;

export type ObservationSubmissionIntent = {
  version: 1;
  scope: string;
  normalizedText: string;
  idempotencyKey: string;
  status: ObservationIntentStatus;
  recoveredFrom?: ObservationIntentRecoverableStatus;
  response?: unknown;
  error?: string;
  createdAt: string;
  updatedAt: string;
};

export type ObservationIntentStore = {
  version: 1;
  current: ObservationSubmissionIntent | null;
  previousTerminal: ObservationSubmissionIntent | null;
};

export type ObservationIntentViewState =
  | 'idle'
  | 'submitting'
  | 'processing'
  | 'resolved'
  | 'retryable_error'
  | 'conflict'
  | 'draft_changed'
  | 'recovered';

export type ObservationIntentActionView = {
  canContinue: boolean;
  canCreateNew: boolean;
  newAction: 'new' | 'same_text_new' | 'abandon_conflict';
};

export type ObservationIntentStorage = {
  getItem: (key: string) => string | null;
  setItem: (key: string, value: string) => void;
};

export type ObservationIntentFailure = {
  status?: number;
  message?: string;
  payload?: unknown;
};

const STORAGE_PREFIX = 'alia.personality-lab.observation-intent.v1';
const MAX_STORED_INTENT_CHARS = 262_144;
const TERMINAL_STATUSES = new Set<ObservationIntentStatus>(['resolved', 'conflict']);
const TERMINAL_GENERATION_STATUS_BY_DELIVERY = {
  generation_abstained: 'abstained',
  generation_timed_out: 'timed_out',
  generation_unavailable: 'unavailable',
  generation_invalid_output: 'invalid_output',
  generation_interrupted: 'interrupted',
  generation_integrity_failed: 'generated',
} as const;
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
const memoryStorage = new Map<string, string>();

export const EMPTY_OBSERVATION_INTENT_STORE: ObservationIntentStore = {
  version: 1,
  current: null,
  previousTerminal: null,
};

export function normalizeObservationIntentText(text: string) {
  return text.replace(/\r\n?/g, '\n').trim();
}

export function createObservationIntentScope(userId: string, effectiveBaseUrl: string | null) {
  const normalizedUserId = userId.trim();
  if (!normalizedUserId) return null;
  const normalizedBaseUrl = effectiveBaseUrl?.trim().replace(/\/+$/, '') || 'same-origin';
  return `${normalizedBaseUrl}\u001f${normalizedUserId}`;
}

export function shouldApplyObservationIntentSettlement(
  activeScope: string | null,
  submissionScope: string
) {
  return activeScope === submissionScope;
}

export function observationIntentStorageKey(scope: string) {
  return `${STORAGE_PREFIX}:${encodeURIComponent(scope)}`;
}

export function maskedObservationRequestReference(idempotencyKey: string) {
  const normalized = idempotencyKey.trim();
  if (!normalized) return '—';
  const tail = normalized.slice(-8);
  return `obs-…${tail}`;
}

export function deriveObservationIntentViewState(
  intent: ObservationSubmissionIntent | null,
  draftText: string,
  inFlight = false
): ObservationIntentViewState {
  if (inFlight || intent?.status === 'submitting') return 'submitting';
  if (!intent) return 'idle';
  if (intent.normalizedText !== normalizeObservationIntentText(draftText)) return 'draft_changed';
  return intent.status;
}

export function deriveObservationIntentActions(
  intent: ObservationSubmissionIntent | null,
  state: ObservationIntentViewState
): ObservationIntentActionView {
  const effectiveState = state === 'recovered' ? intent?.recoveredFrom : state;
  const resolved = effectiveState === 'resolved';
  const conflict = effectiveState === 'conflict';
  return {
    canContinue: Boolean(
      intent &&
        !conflict &&
        (effectiveState === 'submitting' ||
          effectiveState === 'processing' ||
          effectiveState === 'retryable_error' ||
          resolved)
    ),
    canCreateNew:
      effectiveState !== 'submitting' &&
      effectiveState !== 'processing' &&
      effectiveState !== 'retryable_error',
    newAction: conflict ? 'abandon_conflict' : resolved ? 'same_text_new' : 'new',
  };
}

export function beginObservationIntent({
  idempotencyKey,
  now,
  scope,
  store,
  text,
}: {
  idempotencyKey: string;
  now: string;
  scope: string;
  store: ObservationIntentStore;
  text: string;
}): ObservationIntentStore {
  const normalizedText = normalizeObservationIntentText(text);
  if (!normalizedText) return store;
  const previousTerminal = isTerminalIntent(store.current)
    ? store.current
    : store.previousTerminal;
  return {
    version: 1,
    current: {
      version: 1,
      scope,
      normalizedText,
      idempotencyKey,
      status: 'submitting',
      createdAt: now,
      updatedAt: now,
    },
    previousTerminal,
  };
}

export function updateObservationIntent(
  store: ObservationIntentStore,
  status: ObservationIntentRecoverableStatus,
  now: string,
  values: { response?: unknown; error?: string } = {}
): ObservationIntentStore {
  if (!store.current) return store;
  const current: ObservationSubmissionIntent = {
    ...store.current,
    status,
    recoveredFrom: undefined,
    response: values.response === undefined ? store.current.response : values.response,
    error: values.error,
    updatedAt: now,
  };
  return {
    ...store,
    current,
    previousTerminal: store.previousTerminal,
  };
}

export function recoverObservationIntentStore(store: ObservationIntentStore) {
  if (!store.current) return store;
  const recoveredFrom =
    store.current.status === 'recovered'
      ? store.current.recoveredFrom ?? 'retryable_error'
      : store.current.status;
  return {
    ...store,
    current: {
      ...store.current,
      status: 'recovered' as const,
      recoveredFrom,
    },
  };
}

export function loadObservationIntentStore(
  scope: string,
  storage: ObservationIntentStorage
): ObservationIntentStore {
  try {
    const raw = storage.getItem(observationIntentStorageKey(scope));
    if (!raw) return EMPTY_OBSERVATION_INTENT_STORE;
    if (raw.length > MAX_STORED_INTENT_CHARS) return EMPTY_OBSERVATION_INTENT_STORE;
    const parsed: unknown = JSON.parse(raw);
    const store = parseObservationIntentStore(parsed, scope);
    return recoverObservationIntentStore(store);
  } catch {
    return EMPTY_OBSERVATION_INTENT_STORE;
  }
}

export function saveObservationIntentStore(
  scope: string,
  store: ObservationIntentStore,
  storage: ObservationIntentStorage
) {
  try {
    const serialized = JSON.stringify(store);
    if (serialized.length > MAX_STORED_INTENT_CHARS) return false;
    storage.setItem(observationIntentStorageKey(scope), serialized);
    return true;
  } catch {
    return false;
  }
}

export function classifyObservationIntentFailure(
  failure: ObservationIntentFailure
): ObservationIntentRecoverableStatus {
  const details = `${failure.message ?? ''} ${safeJsonText(failure.payload)}`.toLowerCase();
  const idempotencyConflict =
    details.includes('idempotency') &&
    (details.includes('different observation text') ||
      details.includes('different text') ||
      details.includes('reused with different'));
  if ((failure.status === 400 || failure.status === 409) && idempotencyConflict) {
    return 'conflict';
  }
  if (failure.status === 409) return 'processing';
  return 'retryable_error';
}

export function memoryObservationIntentStorage(): ObservationIntentStorage {
  return {
    getItem: (key) => memoryStorage.get(key) ?? null,
    setItem: (key, value) => memoryStorage.set(key, value),
  };
}

function parseObservationIntentStore(value: unknown, scope: string): ObservationIntentStore {
  if (!isRecord(value) || value.version !== 1) return EMPTY_OBSERVATION_INTENT_STORE;
  return {
    version: 1,
    current: parseObservationIntent(value.current, scope),
    previousTerminal: parseObservationIntent(value.previousTerminal, scope, true),
  };
}

function parseObservationIntent(
  value: unknown,
  scope: string,
  terminalOnly = false
): ObservationSubmissionIntent | null {
  if (
    !isRecord(value) ||
    value.version !== 1 ||
    value.scope !== scope ||
    !nonEmptyString(value.normalizedText) ||
    value.normalizedText.length > 4_000 ||
    !nonEmptyString(value.idempotencyKey) ||
    value.idempotencyKey.length > 200 ||
    !isObservationIntentStatus(value.status) ||
    !isoInstant(value.createdAt) ||
    !isoInstant(value.updatedAt)
  ) {
    return null;
  }
  const status = value.status;
  const recoveredFrom = isObservationIntentRecoverableStatus(value.recoveredFrom)
    ? value.recoveredFrom
    : undefined;
  const parsed: ObservationSubmissionIntent = {
    version: 1,
    scope,
    normalizedText: value.normalizedText,
    idempotencyKey: value.idempotencyKey,
    status,
    recoveredFrom,
    response: observationIntentResponse(value.response),
    error:
      typeof value.error === 'string' && value.error.length <= 1_000 ? value.error : undefined,
    createdAt: value.createdAt,
    updatedAt: value.updatedAt,
  };
  if (status === 'recovered' && !recoveredFrom) return null;
  if (terminalOnly && !isTerminalIntent(parsed)) return null;
  return parsed;
}

function isTerminalIntent(intent: ObservationSubmissionIntent | null) {
  if (!intent) return false;
  if (TERMINAL_STATUSES.has(intent.status)) return true;
  return (
    intent.status === 'recovered' &&
    (intent.recoveredFrom === 'resolved' || intent.recoveredFrom === 'conflict')
  );
}

function isObservationIntentStatus(value: unknown): value is ObservationIntentStatus {
  return (
    value === 'submitting' ||
    value === 'processing' ||
    value === 'resolved' ||
    value === 'retryable_error' ||
    value === 'conflict' ||
    value === 'recovered'
  );
}

function isObservationIntentRecoverableStatus(
  value: unknown
): value is ObservationIntentRecoverableStatus {
  return isObservationIntentStatus(value) && value !== 'recovered';
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === 'object' && !Array.isArray(value));
}

function nonEmptyString(value: unknown): value is string {
  return typeof value === 'string' && Boolean(value.trim());
}

function isoInstant(value: unknown): value is string {
  return typeof value === 'string' && Number.isFinite(Date.parse(value));
}

export function observationIntentResponse(value: unknown): CognitionObservationResponse | null {
  if (!isRecord(value)) return null;
  const eventSequence = positiveInteger(value.event_sequence);
  const event = isRecord(value.event) ? value.event : null;
  const semanticInference = event && isRecord(event.semantic_inference) ? event.semantic_inference : null;
  const semanticClaims = semanticInference?.claims;
  const decision = isRecord(value.decision) ? value.decision : null;
  if (
    !eventSequence ||
    typeof value.reused !== 'boolean' ||
    value.observation_provenance !== 'operator_simulation' ||
    value.delivery_trigger !== 'affective_automatic' ||
    !isDeliveryStatus(value.delivery_status) ||
    !event ||
    event.sequence !== eventSequence ||
    typeof event.processing_status !== 'string' ||
    !(
      event.semantic_inference === null ||
      (semanticInference &&
        Array.isArray(semanticClaims) &&
        semanticClaims.every(isStoredSemanticClaim))
    ) ||
    !decision ||
    !isStoredObservationDecision(decision, value.delivery_status) ||
    !isStoredObservationBoundary(value, eventSequence, decision)
  ) {
    return null;
  }
  return value as CognitionObservationResponse;
}

function isStoredSemanticClaim(value: unknown) {
  return (
    isRecord(value) &&
    typeof value.subject === 'string' &&
    typeof value.label === 'string' &&
    typeof value.polarity === 'string' &&
    typeof value.authority === 'string' &&
    typeof value.final_confidence === 'number' &&
    Number.isFinite(value.final_confidence)
  );
}

function isStoredObservationDecision(value: unknown, deliveryStatus: unknown) {
  return (
    isRecord(value) &&
    nonEmptyString(value.id) &&
    typeof value.action === 'string' &&
    (value.outcome === 'selected' || value.outcome === 'silent' || value.outcome === 'blocked') &&
    typeof value.reason_code === 'string' &&
    value.runtime_mode === 'active_observation_driven' &&
    typeof value.delivery_attempted === 'boolean' &&
    value.delivery_status === deliveryStatus
  );
}

function isStoredObservationBoundary(
  value: Record<string, unknown>,
  eventSequence: number,
  decision: Record<string, unknown>
) {
  if (value.delivery_status === 'not_attempted') {
    return (
      value.delivery === null &&
      hasNoGeneration(value) &&
      decision.delivery_attempted === false &&
      decision.action === 'remain_silent' &&
      (decision.outcome === 'silent' || decision.outcome === 'blocked')
    );
  }

  const expectedGenerationStatus = terminalGenerationStatus(value.delivery_status);
  if (expectedGenerationStatus) {
    const generation = storedGeneration(
      value.generation,
      eventSequence,
      decision.id,
      expectedGenerationStatus
    );
    return Boolean(
      value.delivery === null &&
        decision.delivery_attempted === false &&
        decision.outcome === 'selected' &&
        isSpokenAction(decision.action) &&
        hasCleanNonRecentDecisionMetadata(decision) &&
        generation
    );
  }

  if (value.delivery_status === 'web_chat_persisted') {
    const generation = storedGeneration(
      value.generation,
      eventSequence,
      decision.id,
      'generated'
    );
    return Boolean(
      decision.delivery_attempted === true &&
        decision.outcome === 'selected' &&
        isSpokenAction(decision.action) &&
        hasCleanNonRecentDecisionMetadata(decision) &&
        generation?.utterance &&
        generation.groundingRefs.length > 0 &&
        isStoredAutomaticDelivery(
          value.delivery,
          eventSequence,
          decision.id,
          decision.action,
          generation.id
        )
    );
  }

  return false;
}

function storedGeneration(
  value: unknown,
  eventSequence: number,
  expectedDecisionId: unknown,
  expectedStatus: string
) {
  if (!isRecord(value)) return null;
  const id = uuidString(value.id);
  const decisionId = boundedString(value.decision_id);
  const expectedId = boundedString(expectedDecisionId);
  const utterance = nullableBoundedString(value.utterance);
  const groundingRefs = boundedStringArray(value.grounding_refs);
  const failureCode = validatedGenerationFailureCode(value.status, value.failure_code);
  if (
    !id ||
    value.source_event_sequence !== eventSequence ||
    !expectedId ||
    decisionId !== expectedId ||
    value.status !== expectedStatus ||
    failureCode === undefined ||
    utterance === undefined ||
    !groundingRefs
  ) {
    return null;
  }
  return { id, utterance, groundingRefs };
}

export function validatedGenerationFailureCode(
  status: unknown,
  value: unknown
): CognitionGenerationFailureCode | null | undefined {
  if (status !== 'invalid_output') return value === null ? null : undefined;
  return typeof value === 'string' &&
    COGNITION_GENERATION_FAILURE_CODES.includes(value as CognitionGenerationFailureCode)
    ? (value as CognitionGenerationFailureCode)
    : undefined;
}

function isStoredAutomaticDelivery(
  value: unknown,
  eventSequence: number,
  expectedDecisionId: unknown,
  expectedAction: unknown,
  expectedGenerationId: string
) {
  if (!isRecord(value)) return false;
  const acceptedAt = isoInstantMs(value.accepted_at);
  const completedAt = isoInstantMs(value.completed_at);
  return Boolean(
    uuidString(value.id) &&
      value.source_event_sequence === eventSequence &&
      uuidString(value.generation_id) === expectedGenerationId &&
      boundedString(value.decision_id) === boundedString(expectedDecisionId) &&
      boundedString(value.episode_id) &&
      value.action === expectedAction &&
      value.delivery_kind === 'affective_automatic' &&
      value.observation_provenance === 'operator_simulation' &&
      value.channel === 'web' &&
      value.status === 'completed' &&
      uuidString(value.conversation_id) &&
      uuidString(value.message_id) &&
      uuidString(value.conversation_event_id) &&
      uuidString(value.turn_id) &&
      acceptedAt !== null &&
      completedAt !== null &&
      completedAt >= acceptedAt
  );
}

function terminalGenerationStatus(value: unknown) {
  return typeof value === 'string' && value in TERMINAL_GENERATION_STATUS_BY_DELIVERY
    ? TERMINAL_GENERATION_STATUS_BY_DELIVERY[
        value as keyof typeof TERMINAL_GENERATION_STATUS_BY_DELIVERY
      ]
    : null;
}

function hasNoGeneration(value: Record<string, unknown>) {
  return value.generation === undefined || value.generation === null;
}

function hasCleanNonRecentDecisionMetadata(value: Record<string, unknown>) {
  return (
    (value.recent_affective_care === undefined || value.recent_affective_care === false) &&
    (value.repetition === undefined || value.repetition === 0) &&
    (value.repetition_basis === undefined || value.repetition_basis === null)
  );
}

function isSpokenAction(value: unknown) {
  return value === 'comfort_statement' || value === 'gentle_question';
}

function safeJsonText(value: unknown) {
  try {
    return JSON.stringify(value).slice(0, 2_000);
  } catch {
    return '';
  }
}

function isDeliveryStatus(value: unknown) {
  return (
    value === 'shadow_not_delivered' ||
    value === 'not_attempted' ||
    value === 'web_chat_persisted' ||
    value === 'generation_abstained' ||
    value === 'generation_timed_out' ||
    value === 'generation_unavailable' ||
    value === 'generation_invalid_output' ||
    value === 'generation_interrupted' ||
    value === 'generation_integrity_failed' ||
    value === 'failed' ||
    value === 'web_inbox_enabled'
  );
}

function positiveInteger(value: unknown) {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0 ? value : null;
}

function boundedString(value: unknown) {
  return nonEmptyString(value) && value.length <= 4_096 ? value : null;
}

function uuidString(value: unknown) {
  const normalized = boundedString(value);
  return normalized &&
    /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(normalized)
    ? normalized
    : null;
}

function nullableBoundedString(value: unknown): string | null | undefined {
  if (value === null) return null;
  if (typeof value !== 'string' || value.length > 4_096) return undefined;
  return value.trim() || null;
}

function boundedStringArray(value: unknown): string[] | null {
  if (!Array.isArray(value)) return null;
  const normalized = value.map(boundedString);
  return normalized.every((item): item is string => item !== null) ? normalized : null;
}

function isoInstantMs(value: unknown) {
  if (!isoInstant(value)) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}
