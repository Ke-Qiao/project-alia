import type {
  AffectiveLabContext,
  CognitionContextObservationRequest,
  CognitionOpportunityRequest,
} from '@/lib/api/types';

import type { MockTimelineEvent } from './domain';

export type MockTimelineRuntimeRequest =
  | { kind: 'observation'; body: CognitionContextObservationRequest }
  | { kind: 'opportunity'; body: CognitionOpportunityRequest };

export function buildMockTimelineRuntimeRequest(
  event: MockTimelineEvent,
  idempotencyKey: string
): MockTimelineRuntimeRequest {
  const occurredSecondsAgo = Math.max(0, Math.round(-event.relativeTimeSeconds));
  const timing = occurredSecondsAgo > 0 ? { occurred_seconds_ago: occurredSecondsAgo } : {};
  const context = contextFromEvent(event);

  if (event.kind === 'evidence') {
    return {
      kind: 'observation',
      body: {
        idempotency_key: idempotencyKey,
        observation: { ...event.evidence.observation },
        ...timing,
        context,
      },
    };
  }

  return {
    kind: 'opportunity',
    body: {
      idempotency_key: idempotencyKey,
      opportunity: { kind: event.opportunity.kind },
      ...timing,
      context,
    },
  };
}

function contextFromEvent(event: MockTimelineEvent): AffectiveLabContext {
  return {
    active_real_turn: event.activeRealTurn,
    ...(event.presence === 'unknown' ? {} : { fresh_presence: event.presence === 'present' }),
    ...(event.reachability === 'unknown'
      ? {}
      : {
          active_web_session: event.reachability === 'reachable',
          channel_available: event.reachability === 'reachable',
        }),
  };
}
