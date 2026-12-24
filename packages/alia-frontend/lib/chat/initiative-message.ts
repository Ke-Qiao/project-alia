import type { AgentEvent } from '@/lib/api/types';

const MAX_DOMAIN_ID_LENGTH = 4_096;

export type InitiativeMessageSource = {
  deliveryId: string;
  eventSequence: number;
  messageId: string;
};

export function indexTrustedInitiativeMessageSources(
  events: readonly AgentEvent[]
): ReadonlyMap<string, InitiativeMessageSource> {
  const sources = new Map<string, InitiativeMessageSource>();
  const ambiguous = new Set<string>();
  for (const event of events) {
    const source = trustedInitiativeMessageSource(event);
    if (!source || ambiguous.has(source.messageId)) continue;
    if (sources.has(source.messageId)) {
      sources.delete(source.messageId);
      ambiguous.add(source.messageId);
      continue;
    }
    sources.set(source.messageId, source);
  }
  return sources;
}

export function trustedInitiativeMessageSource(event: AgentEvent) {
  if (
    event.event_type !== 'affective_automatic_opening' ||
    event.actor !== 'initiative' ||
    !uuidString(event.id) ||
    !uuidString(event.turn_id) ||
    !Number.isSafeInteger(event.sequence) ||
    event.sequence < 0 ||
    !isRecord(event.payload)
  ) {
    return null;
  }
  const payload = event.payload;
  const source = isRecord(payload.source) ? payload.source : null;
  const messageId = uuidString(payload.message_id);
  const deliveryId = uuidString(payload.delivery_id);
  const eventSequence = source ? positiveInteger(source.cognitive_event_seq) : null;
  if (
    payload.turn_origin !== 'initiative' ||
    payload.cognitive_origin !== 'initiative_assistant' ||
    payload.delivery !== 'web_chat_persisted' ||
    payload.delivery_kind !== 'affective_automatic' ||
    payload.automatic_trigger !== true ||
    payload.observation_provenance !== 'operator_simulation' ||
    payload.tts !== false ||
    !messageId ||
    !deliveryId ||
    !eventSequence ||
    !source ||
    !boundedDomainId(source.cognitive_event_id) ||
    !boundedDomainId(source.decision_id) ||
    !boundedDomainId(source.episode_id) ||
    !boundedDomainId(source.thought_id)
  ) {
    return null;
  }
  return { messageId, deliveryId, eventSequence };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === 'object' && !Array.isArray(value));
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
