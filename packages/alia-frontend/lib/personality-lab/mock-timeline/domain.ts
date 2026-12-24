export type MockTimelinePresetId =
  | 'gaming_dark'
  | 'overheard_then_conversation_ended'
  | 'long_contact_gap_then_available'
  | 'active_conversation_blocked'
  | 'user_unreachable'
  | 'direct_to_alia_reactive';

export type MockTimelineEventSource =
  | 'direct_user_turn'
  | 'ambient_speech'
  | 'environment_observation'
  | 'conversation_state'
  | 'contact_history'
  | 'presence_state';

export type MockTimelineAddressee = 'alia' | 'other' | 'none' | 'unknown';
export type MockTimelinePresence = 'present' | 'absent' | 'unknown';
export type MockTimelineReachability = 'reachable' | 'unreachable' | 'unknown';

export type MockTimelineEvidenceSupport = 'context_only' | 'initiative';
export type MockTimelineEvidenceTheme =
  | 'affective_support'
  | 'social_connection'
  | 'environment_context';

export type MockTimelineObservationKind =
  | 'activity_environment'
  | 'overheard_conversation'
  | 'contact_gap';
export type MockTimelineActivity = 'gaming' | 'working' | 'resting' | 'unknown';
export type MockTimelineObservation = {
  kind: MockTimelineObservationKind;
  activity?: MockTimelineActivity;
  ambient_light_lux?: number;
  topic_summary?: string;
  addressee?: Exclude<MockTimelineAddressee, 'none'>;
  contact_gap_seconds?: number;
};

export type MockTimelineOpportunityKind =
  | 'conversation_ended'
  | 'user_became_available'
  | 'web_session_active'
  | 'activity_transition';
export type MockTimelineOpportunityReason = MockTimelineOpportunityKind;

export type MockTimelineEventBase = {
  id: string;
  /** Seconds relative to the evaluation point. Past events are negative; now is zero. */
  relativeTimeSeconds: number;
  label: string;
  source: MockTimelineEventSource;
  addressee: MockTimelineAddressee;
  activeRealTurn: boolean;
  presence: MockTimelinePresence;
  reachability: MockTimelineReachability;
};

export type MockTimelineEvidenceEvent = MockTimelineEventBase & {
  kind: 'evidence';
  evidence: {
    summary: string;
    support: MockTimelineEvidenceSupport;
    theme: MockTimelineEvidenceTheme;
    observation: MockTimelineObservation;
  };
};

export type MockTimelineOpportunityEvent = MockTimelineEventBase & {
  kind: 'opportunity';
  opportunity: {
    kind: MockTimelineOpportunityKind;
    summary: string;
    opensInitiative: boolean;
  };
};

export type MockTimelineEvent = MockTimelineEvidenceEvent | MockTimelineOpportunityEvent;

export type MockTimelinePreset = {
  id: MockTimelinePresetId;
  title: string;
  description: string;
  events: readonly MockTimelineEvent[];
};
