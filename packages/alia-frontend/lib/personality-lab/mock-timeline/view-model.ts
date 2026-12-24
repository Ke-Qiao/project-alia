import type {
  MockTimelineEvent,
  MockTimelineEvidenceEvent,
  MockTimelineOpportunityEvent,
  MockTimelineOpportunityReason,
} from './domain';

export type MockTimelineDisposition = 'proactive' | 'held' | 'silent' | 'reactive';
export type MockTimelineHeldReason = 'active_real_turn' | 'user_unreachable' | 'user_not_present';
export type MockTimelineSilentReason =
  | 'no_events'
  | 'no_actionable_evidence'
  | 'no_open_opportunity';
export type MockTimelineReactiveReason = 'direct_to_alia';

export type MockTimelineExplanation<Code extends string> = {
  code: Code;
  eventId: string | null;
  message: string;
};

export type MockTimelineEventView = {
  event: MockTimelineEvent;
  relativeTimeLabel: string;
};

export type MockTimelineViewModel = {
  disposition: MockTimelineDisposition;
  events: readonly MockTimelineEventView[];
  evidenceEventIds: readonly string[];
  actionableEvidenceEventIds: readonly string[];
  held: MockTimelineExplanation<MockTimelineHeldReason> | null;
  silent: MockTimelineExplanation<MockTimelineSilentReason> | null;
  whyNow: MockTimelineExplanation<MockTimelineOpportunityReason> | null;
  reactive: MockTimelineExplanation<MockTimelineReactiveReason> | null;
};

type IndexedEvent = {
  event: MockTimelineEvent;
  inputIndex: number;
};

export function formatMockTimelineRelativeTime(relativeTimeSeconds: number): string {
  if (!Number.isFinite(relativeTimeSeconds)) return '时间未知';
  if (relativeTimeSeconds === 0) return '现在';

  const absoluteSeconds = Math.abs(relativeTimeSeconds);
  let amount: number;
  let unit: string;
  if (absoluteSeconds < 60) {
    amount = Math.max(1, Math.round(absoluteSeconds));
    unit = '秒';
  } else if (absoluteSeconds < 3_600) {
    amount = Math.max(1, Math.round(absoluteSeconds / 60));
    unit = '分钟';
  } else if (absoluteSeconds < 86_400) {
    amount = Math.max(1, Math.round(absoluteSeconds / 3_600));
    unit = '小时';
  } else {
    amount = Math.max(1, Math.round(absoluteSeconds / 86_400));
    unit = '天';
  }

  return `${amount} ${unit}${relativeTimeSeconds < 0 ? '前' : '后'}`;
}

export function deriveMockTimelineViewModel(
  inputEvents: readonly MockTimelineEvent[]
): MockTimelineViewModel {
  const ordered = inputEvents
    .map((event, inputIndex): IndexedEvent => ({ event, inputIndex }))
    .sort(
      (left, right) =>
        left.event.relativeTimeSeconds - right.event.relativeTimeSeconds ||
        left.inputIndex - right.inputIndex
    );
  const events = ordered.map(({ event }) => ({
    event,
    relativeTimeLabel: formatMockTimelineRelativeTime(event.relativeTimeSeconds),
  }));
  const evidenceEvents = ordered
    .map(({ event }) => event)
    .filter((event): event is MockTimelineEvidenceEvent => event.kind === 'evidence');
  const actionableEvidence = evidenceEvents.filter(
    (event) => event.evidence.support === 'initiative'
  );
  const base = {
    events,
    evidenceEventIds: evidenceEvents.map((event) => event.id),
    actionableEvidenceEventIds: actionableEvidence.map((event) => event.id),
  };
  const latestEvent = ordered.at(-1)?.event;
  if (!latestEvent) {
    return silentView(base, {
      code: 'no_events',
      eventId: null,
      message: '时间线中没有可供判断的事件。',
    });
  }

  const latestEvidence = evidenceEvents.at(-1);
  if (latestEvidence?.source === 'direct_user_turn' && latestEvidence.addressee === 'alia') {
    return {
      ...base,
      disposition: 'reactive',
      held: null,
      silent: null,
      whyNow: null,
      reactive: {
        code: 'direct_to_alia',
        eventId: latestEvidence.id,
        message: '用户正在直接对 Alia 说话，应走普通响应路径，而不是主动触发。',
      },
    };
  }

  const latestActionableEvidence = actionableEvidence.at(-1);
  if (!latestActionableEvidence) {
    return silentView(base, {
      code: 'no_actionable_evidence',
      eventId: latestEvidence?.id ?? latestEvent.id,
      message: '当前只有上下文信息，没有足够证据支持主动表达。',
    });
  }

  if (latestEvent.activeRealTurn) {
    return heldView(base, {
      code: 'active_real_turn',
      eventId: latestEvent.id,
      message: '真人对话仍在进行；保留关切，但不抢占当前轮次。',
    });
  }
  if (latestEvent.reachability !== 'reachable') {
    return heldView(base, {
      code: 'user_unreachable',
      eventId: latestEvent.id,
      message: '用户当前不可达；保留关切，但不把未投递误写成已表达。',
    });
  }
  if (latestEvent.presence !== 'present') {
    return heldView(base, {
      code: 'user_not_present',
      eventId: latestEvent.id,
      message: '用户当前不在场；等待新的在场证据，而不是立即表达。',
    });
  }

  const opportunity = latestOpenOpportunityAfter(ordered, latestActionableEvidence);
  if (!opportunity) {
    return silentView(base, {
      code: 'no_open_opportunity',
      eventId: latestEvent.id,
      message: '证据可以支持关切，但时间线中还没有明确的表达机会。',
    });
  }

  return {
    ...base,
    disposition: 'proactive',
    held: null,
    silent: null,
    whyNow: {
      code: opportunity.opportunity.kind,
      eventId: opportunity.id,
      message: whyNowMessage(opportunity),
    },
    reactive: null,
  };
}

function latestOpenOpportunityAfter(
  ordered: readonly IndexedEvent[],
  evidence: MockTimelineEvidenceEvent
): MockTimelineOpportunityEvent | null {
  for (let index = ordered.length - 1; index >= 0; index -= 1) {
    const event = ordered[index]?.event;
    if (
      event?.kind === 'opportunity' &&
      event.opportunity.opensInitiative &&
      event.relativeTimeSeconds >= evidence.relativeTimeSeconds
    ) {
      return event;
    }
  }
  return null;
}

function heldView(
  base: Pick<MockTimelineViewModel, 'events' | 'evidenceEventIds' | 'actionableEvidenceEventIds'>,
  held: MockTimelineExplanation<MockTimelineHeldReason>
): MockTimelineViewModel {
  return {
    ...base,
    disposition: 'held',
    held,
    silent: null,
    whyNow: null,
    reactive: null,
  };
}

function silentView(
  base: Pick<MockTimelineViewModel, 'events' | 'evidenceEventIds' | 'actionableEvidenceEventIds'>,
  silent: MockTimelineExplanation<MockTimelineSilentReason>
): MockTimelineViewModel {
  return {
    ...base,
    disposition: 'silent',
    held: null,
    silent,
    whyNow: null,
    reactive: null,
  };
}

function whyNowMessage(opportunity: MockTimelineOpportunityEvent): string {
  switch (opportunity.opportunity.kind) {
    case 'conversation_ended':
      return '真人对话刚刚结束，现在表达不会打断用户。';
    case 'user_became_available':
      return '用户刚刚重新可用，当前首次出现可靠的表达机会。';
    case 'web_session_active':
      return 'Web 会话刚刚可用，当前出现了可靠的表达机会。';
    case 'activity_transition':
      return '用户刚刚结束原有活动，当前出现了低打扰的表达机会。';
  }
}
