import type { SessionUser } from '@/lib/session/provider';

export type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

export type ApiErrorPayload = {
  error?: JsonValue;
  message?: JsonValue;
  code?: JsonValue;
};

export class ApiError extends Error {
  status: number;
  payload: ApiErrorPayload | JsonValue | null;

  constructor(status: number, message: string, payload: ApiErrorPayload | JsonValue | null = null) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.payload = payload;
  }
}

export type HealthResponse = {
  status: string;
  version?: string;
  mode?: string;
  modules?: Record<string, { status: string; message?: string }>;
};

export type AuthResponse = {
  access_token: string;
  refresh_token: string;
  user: SessionUser;
};

export type ChannelInfo = {
  id: string;
  channel_type: string;
  active: boolean;
  health: string;
};

export type DisabledChannelInfo = {
  id: string;
  channel_type: string;
  reason: string;
  disabled_at?: string;
};

export type ChannelsResponse = {
  active: ChannelInfo[];
  disabled: DisabledChannelInfo[];
};

export type Conversation = {
  id: string;
  channel_id: string;
  creator_id?: string | null;
  title: string;
  created_at: string;
  updated_at: string;
};

export type ConversationMessage = {
  id: string;
  role: string;
  content: string;
  user_id?: string | null;
  created_at: string;
};

export type AgentEvent = {
  id: string;
  turn_id: string;
  sequence: number;
  event_type: string;
  actor: string;
  summary?: string | null;
  payload: JsonValue;
  created_at: string;
};

export type CreateConversationRequest = {
  channel_id?: string;
  title?: string;
};

export type UpdateConversationRequest = {
  title?: string;
};

export type SendConversationMessageRequest = {
  content: string;
  stream?: boolean;
  turn_id?: string;
};

export type SendConversationMessageResponse = {
  conversation: Conversation;
  turn_id: string;
  assistant: {
    role: string;
    content: string;
  };
  interrupted: boolean;
  streamed: boolean;
  audio_streamed: boolean;
};

export type ConversationStreamPayload = {
  conversation_id: string;
  turn_id: string;
  channel_id: string;
  user_id: string;
};

export type ConversationStreamChunkEvent = {
  type: 'StreamChunk';
  payload: ConversationStreamPayload & {
    chunk: string;
  };
};

export type ConversationStreamEndEvent = {
  type: 'StreamEnd';
  payload: ConversationStreamPayload;
};

export type ConversationStreamEvent = ConversationStreamChunkEvent | ConversationStreamEndEvent;

export type DeviceInfo = {
  device_id?: string | null;
  device_name?: string | null;
  status: string;
  endpoint?: string | null;
  provisioning_mode?: boolean | null;
  bind_required?: boolean | null;
};

export type SettingSchema = {
  label?: string;
  description?: string;
  type?: string;
  default?: JsonValue;
  requires_restart?: boolean;
  secret?: boolean;
  options?: string[];
  min?: number;
  max?: number;
};

export type SettingEntry = {
  value: JsonValue;
  schema?: SettingSchema | null;
  source?: string;
  updated_at?: string;
};

export type SettingsResponse = Record<string, SettingEntry>;

export type SettingsUpdateResponse = {
  success: boolean;
  changed: string[];
  ignored_secret_values: string[];
  applied: string[];
  requires_restart: string[];
  ignored_runtime: string[];
  module_reports: Array<{ module: string; applied: string[]; error?: string | null }>;
  errors: string[];
};

export type CatalogStatus = 'active' | 'pending';

export type Skill = {
  id: string;
  name: string;
  display_name: string;
  description?: string | null;
  category: string;
  intent_patterns: JsonValue;
  preferred_tools: string[];
  prompt_template?: string | null;
  cacheable: boolean;
  enabled: boolean;
  priority: number;
  source: string;
  created_at: string;
  updated_at: string;
};

export type UpdateSkillRequest = {
  display_name?: string;
  description?: string;
  category?: string;
  intent_patterns?: string[];
  preferred_tools?: string[];
  prompt_template?: string | null;
  cacheable?: boolean;
  enabled?: boolean;
  priority?: number;
};

export type SkillMutationResponse = {
  persisted: boolean;
  catalog_status: CatalogStatus;
  skill: Skill;
};

export type SkillDeleteResponse = {
  persisted: boolean;
  catalog_status: CatalogStatus;
  success: boolean;
};

export type MatchSkillResponse = {
  matched: boolean;
  skill?: string;
  confidence?: number;
};

export type ToolDefinition = {
  name: string;
  description: string;
  parameters: JsonValue;
  routing_hints?: string[];
  source: string;
  require_confirmation: boolean;
  required_role?: string | null;
};

export type ToolResult = {
  call_id: string;
  success: boolean;
  output: JsonValue;
  display?: string | null;
};

export type ToolConfirmationStatus = 'pending' | 'rejected' | 'executed' | 'failed' | 'expired';

export type ToolConfirmationSource = 'chat' | 'manual';

export type ToolConfirmation = {
  id: string;
  user_id: string;
  conversation_id?: string | null;
  turn_id?: string | null;
  call_id: string;
  source: ToolConfirmationSource;
  tool_name: string;
  arguments: JsonValue;
  message: string;
  status: ToolConfirmationStatus;
  result?: JsonValue | null;
  error?: string | null;
  created_at: string;
  expires_at: string;
  resolved_at?: string | null;
};

export type ApproveToolConfirmationResponse = {
  confirmation: ToolConfirmation;
  result?: ToolResult | null;
  assistant?: {
    role: string;
    content: string;
  } | null;
  turn_id?: string | null;
};

export type RejectToolConfirmationResponse = {
  confirmation: ToolConfirmation;
};

export type ProactiveAttemptStatus = 'candidate' | 'suppressed' | 'spoken' | 'failed' | 'feedback';

export type ProactiveFeedbackKind = 'later' | 'less_often' | 'helpful';

export type ProactivePolicySummary = {
  enabled: boolean;
  quiet_hours: string[];
  daily_budget: number;
  min_gap_minutes: number;
  cooldown_after_reject_minutes: number;
  allowed_trigger_types: string[];
  sensitive_topics: string[];
};

export type ProactiveState = {
  user_id: string;
  conversation_id?: string | null;
  daily_budget_date?: string | null;
  attempts_today: number;
  unread_count: number;
  cooldown_until?: string | null;
  last_attempt_id?: string | null;
  last_attempt_at?: string | null;
  last_spoken_at?: string | null;
  less_often_level: number;
};

export type ProactiveAttempt = {
  id: string;
  user_id: string;
  conversation_id?: string | null;
  turn_id?: string | null;
  trigger_type: string;
  trigger_source: string;
  reason: string;
  status: ProactiveAttemptStatus;
  manual_override: boolean;
  policy_snapshot: JsonValue;
  suppression_reason?: string | null;
  message_preview?: string | null;
  feedback?: ProactiveFeedbackKind | null;
  error?: string | null;
  created_at: string;
  resolved_at?: string | null;
};

export type ProactiveStatusResponse = {
  policy: ProactivePolicySummary;
  state: ProactiveState;
  conversation_id?: string | null;
  unread_count: number;
  recent_attempts: ProactiveAttempt[];
};

export type ProactiveCheckRequest = {
  trigger_type?: string;
  reason?: string;
  manual_override?: boolean;
};

export type ProactiveCheckResponse = {
  policy: ProactivePolicySummary;
  state: ProactiveState;
  attempt: ProactiveAttempt;
  conversation_id: string;
  generated: boolean;
  suppressed: boolean;
  suppression_reason?: string | null;
  assistant?: {
    role: string;
    content: string;
    turn_id: string;
  } | null;
};

export type ProactiveFeedbackRequest = {
  feedback: ProactiveFeedbackKind;
};

export type ProactiveFeedbackResponse = {
  policy: ProactivePolicySummary;
  state: ProactiveState;
  attempt: ProactiveAttempt;
};

export type AffectiveLabSignalKind =
  | 'user_text'
  | 'observation'
  | 'user_utterance'
  | 'observation_bundle';

export type AffectiveLabUserAffectLabel =
  | 'sadness'
  | 'anxiety'
  | 'frustration'
  | 'fatigue'
  | 'positive'
  | 'neutral'
  | 'unknown';

export type AffectiveLabHypothesisLabel = AffectiveLabUserAffectLabel | 'thinking' | 'distraction';

export type AffectiveLabEvidenceModality =
  | 'text'
  | 'user_self_report'
  | 'voice_prosody'
  | 'face'
  | 'posture'
  | 'presence'
  | 'interaction_rhythm'
  | 'provider_assertion'
  | 'mock'
  | 'other';

export type AffectiveLabSimulationOrigin = 'operator_simulation';

export type AffectiveLabFeature = {
  name: string;
  value?: boolean | number | string;
  confidence?: number;
};

export type AffectiveLabEvidenceBase = {
  evidence_id: string;
  origin: AffectiveLabSimulationOrigin;
  provider: string;
  observed_at: string;
  received_at: string;
  valid_until: string;
  quality: number;
  correlation_group: string;
};

export type AffectiveLabRecentUserTurnEvidence = AffectiveLabEvidenceBase & {
  kind: 'recent_user_turn';
  message_id: string;
  turn_id: string;
  actor: 'user' | 'assistant' | 'initiative' | 'tool' | 'system';
  turn_origin: 'user_input' | 'assistant_response' | 'initiative' | 'tool' | 'operator_simulation';
  channel: 'web';
  text: string;
};

export type AffectiveLabBehavioralObservationEvidence = AffectiveLabEvidenceBase & {
  kind: 'behavioral_observation';
  summary: string;
  features: AffectiveLabFeature[];
};

export type AffectiveLabSensorObservationEvidence = AffectiveLabEvidenceBase & {
  kind: 'sensor_observation';
  features: AffectiveLabFeature[];
};

export type AffectiveLabAudioObservationEvidence = AffectiveLabEvidenceBase & {
  kind: 'audio_observation';
  clip_id: string;
  speaker_match_confidence: number;
  vad_segments: Array<{ start_ms: number; end_ms: number }>;
  acoustic_events: Array<{
    event: string;
    confidence: number;
    start_ms: number;
    end_ms: number;
  }>;
  prosody: Array<{
    name: string;
    value: number;
    confidence?: number;
    start_ms?: number;
    end_ms?: number;
  }>;
  transcript_evidence: Array<{
    text: string;
    semantic_label?: AffectiveLabUserAffectLabel;
    confidence?: number;
    target?: string;
    context?: string;
  }>;
};

export type AffectiveLabProviderAffectAssertionEvidence = AffectiveLabEvidenceBase & {
  kind: 'provider_affect_assertion';
  label: AffectiveLabUserAffectLabel;
  probability: number;
  derived_from: string[];
};

export type AffectiveLabEvidence =
  | AffectiveLabRecentUserTurnEvidence
  | AffectiveLabBehavioralObservationEvidence
  | AffectiveLabSensorObservationEvidence
  | AffectiveLabAudioObservationEvidence
  | AffectiveLabProviderAffectAssertionEvidence;

export type AffectiveLabUserUtterance = {
  utterance_id: string;
  text: string;
  origin: AffectiveLabSimulationOrigin;
  channel: 'web';
  occurred_at: string;
  received_at: string;
};

export type AffectiveLabObservationBundle = {
  bundle_id: string;
  subject_user_id: string;
  origin: AffectiveLabSimulationOrigin;
  evaluated_at: string;
  evidence: AffectiveLabEvidence[];
};

export type AffectiveLabSignal =
  | { kind: 'user_text'; text?: string }
  | {
      kind: 'observation';
      text?: string;
      label?: AffectiveLabUserAffectLabel;
      probability?: number;
      modalities?: AffectiveLabEvidenceModality[];
      self_report?: boolean;
    }
  | { kind: 'user_utterance'; user_utterance: AffectiveLabUserUtterance }
  | { kind: 'observation_bundle'; observation_bundle: AffectiveLabObservationBundle };

export type AffectiveLabContext = {
  explicit_boundary?: boolean;
  master_mute?: boolean;
  active_real_turn?: boolean;
  evidence_valid?: boolean;
  duplicate_episode?: boolean;
  episode_already_addressed?: boolean;
  channel_available?: boolean;
  hardware_safe?: boolean;
  quiet_hours?: boolean;
  user_awake?: boolean;
  awake_evidence_fresh?: boolean;
  fresh_presence?: boolean;
  active_web_session?: boolean;
  understanding_question_needed?: boolean;
  interruption_risk?: number;
  repetition?: number;
  recent_correction?: number;
  interaction_load?: number;
  evidence_conflict?: number;
  modality_cost?: number;
  novelty?: number;
  social_opening?: number;
  relationship_fit?: number;
};

export type AffectiveLabRecentTurn = {
  role: 'user' | 'assistant';
  text: string;
};

export type AffectiveLabFeedbackTarget = {
  estimate_id: string;
  episode_id: string;
  estimate_fingerprint: string;
};

export type AffectiveLabSupportingContribution = {
  evidence_id: string;
  observation_kind: string;
  provider: string;
  source_key: string;
  correlation_group: string;
  feature_keys: string[];
  modality: AffectiveLabEvidenceModality;
  effective_contribution: number;
  source_cap: number;
  derived_from: string[];
};

export type AffectiveLabRequest = {
  signal: AffectiveLabSignal;
  recent_turns?: AffectiveLabRecentTurn[];
  context?: AffectiveLabContext;
  feedback?: { kind: 'wrong_inference'; target?: AffectiveLabFeedbackTarget };
  idempotency_key?: string;
  simulation_id?: string;
};

export type CognitionObservationRequest = {
  text: string;
  idempotency_key: string;
};

export type CognitionContextObservation = {
  kind: 'activity_environment' | 'overheard_conversation' | 'contact_gap';
  activity?: 'gaming' | 'working' | 'resting' | 'unknown';
  ambient_light_lux?: number;
  topic_summary?: string;
  addressee?: 'alia' | 'other' | 'unknown';
  contact_gap_seconds?: number;
};

export type CognitionContextObservationRequest = {
  idempotency_key: string;
  observation: CognitionContextObservation;
  occurred_seconds_ago?: number;
  context?: AffectiveLabContext;
};

export type CognitionOpportunity = {
  kind:
    | 'conversation_ended'
    | 'user_became_available'
    | 'web_session_active'
    | 'activity_transition';
};

export type CognitionOpportunityRequest = {
  idempotency_key: string;
  opportunity: CognitionOpportunity;
  occurred_seconds_ago?: number;
  context?: AffectiveLabContext;
};

export type AffectiveLabSemanticInferenceStatus =
  | 'inferred'
  | 'no_evidence'
  | 'timed_out'
  | 'invalid_output'
  | 'unavailable'
  | 'not_applicable';

export type AffectiveLabSemanticInference = {
  status: AffectiveLabSemanticInferenceStatus;
  engine: string;
  profile: string;
  provider: string;
  model: string | null;
  prompt_version: string;
  schema_version: string;
  latency_ms: number;
  subject: 'current_user' | 'other' | 'mixed' | 'unclear';
  speech_act:
    | 'explicit_self_report'
    | 'implicit_signal'
    | 'denial'
    | 'quoted_or_hypothetical'
    | 'no_affect'
    | 'mixed'
    | 'uncertain';
  claims: Array<{
    subject: 'current_user' | 'other' | 'unclear';
    label: AffectiveLabUserAffectLabel;
    score: number;
    authority: string;
    polarity: string;
    raw_score: number;
    source_cap: number;
    uncertainty_cap: number;
    final_confidence: number;
  }>;
  mixed: boolean;
  uncertainty: number;
  reason_codes: string[];
  evidence_spans: string[];
};

export type AffectiveLabAffectEstimate = {
  id: string;
  user_id: string;
  episode_id: string;
  estimate_fingerprint: string;
  supporting_contributions: AffectiveLabSupportingContribution[];
  candidates: Array<{ label: AffectiveLabUserAffectLabel; probability: number }>;
  source_modalities: AffectiveLabEvidenceModality[];
  observed_at: string;
  valid_until: string;
  evidence_refs: string[];
  conflicting_evidence_refs: string[];
  status: 'active' | 'contradicted' | 'confirmed' | 'expired';
  status_updated_at: string;
  source_event_ids: string[];
  self_report: boolean;
};

export type AffectiveLabAffectState = {
  emotion:
    | 'neutral'
    | 'happy'
    | 'curious'
    | 'concerned'
    | 'surprised'
    | 'disappointed'
    | 'relieved'
    | 'sleepy';
  emotion_intensity: number;
  fast: { valence: number; arousal: number; calmness: number };
  mood: { valence: number; arousal: number; calmness: number };
  drives: {
    social_connection: number;
    curiosity: number;
    care: number;
    competence: number;
    stability: number;
    rest: number;
  };
  updated_at: string;
  cause_event_ids: string[];
  version: number;
};

export type AffectiveLabThought = {
  id: string;
  episode_id?: string | null;
  kind:
    | 'observation'
    | 'question'
    | 'concern'
    | 'association'
    | 'commitment'
    | 'self_check'
    | 'reflection';
  content: string;
  source_event_ids: string[];
  source_estimate_ids: string[];
  source_memory_ids: string[];
  related_goal_ids: string[];
  emotion: AffectiveLabAffectState['emotion'];
  confidence: number;
  expression_motivation: number;
  novelty: number;
  urgency: number;
  created_at: string;
  expires_at: string;
  status: 'active' | 'held' | 'expressed' | 'expired' | 'discarded';
  fact_status: 'observed' | 'inferred' | 'imagined';
};

export type AffectiveLabCognitiveStep = {
  event_id: string;
  user_affect_estimate: AffectiveLabAffectEstimate | null;
  appraisal: {
    event_id: string;
    appraised_at: string;
    goal_relevance: number;
    desirability: number;
    unexpectedness: number;
    certainty: number;
    controllability: number;
    norm_compatibility: number;
    agency: 'user' | 'alia' | 'other' | 'environment' | 'unknown';
    social_meaning:
      | 'connection'
      | 'distance'
      | 'care_needed'
      | 'conflict'
      | 'achievement'
      | 'neutral'
      | 'unknown';
    candidate_emotion: AffectiveLabAffectState['emotion'];
    intensity: number;
    evidence_refs: string[];
    interpretation: string;
    uncertainty_note?: string | null;
  } | null;
  affect_state: AffectiveLabAffectState;
  thought: AffectiveLabThought | null;
  duplicate: boolean;
  ignored_reason?: string | null;
};

export type AffectiveLabInitiativeAction =
  | 'observe'
  | 'look_at'
  | 'soften_expression'
  | 'comfort_statement'
  | 'gentle_question'
  | 'wait'
  | 'schedule_near_followup'
  | 'remain_silent';

export type AffectiveLabScoreWeights = {
  motive_strength: number;
  hypothesis_confidence: number;
  care_drive: number;
  urgency: number;
  novelty: number;
  social_opening: number;
  relationship_fit: number;
  interruption_risk: number;
  repetition: number;
  recent_correction: number;
  interaction_load: number;
  evidence_conflict: number;
  modality_cost: number;
};

export type AffectiveLabScore = AffectiveLabScoreWeights & {
  weights: AffectiveLabScoreWeights;
  positive: number;
  penalty: number;
  utility: number;
};

export type AffectiveLabExpression = {
  utterance?: string | null;
  dialogue_act: string;
  tone: string;
  directness: string;
  question_count: number;
  low_intensity: boolean;
  nonverbal_cue?: string | null;
};

export type AffectiveLabInitiativeDecision = {
  id: string;
  estimate_id: string;
  episode_id: string;
  thought_id: string;
  user_affect_label: AffectiveLabUserAffectLabel;
  chosen_action: AffectiveLabInitiativeAction;
  outcome: 'selected' | 'silent' | 'blocked';
  reason: string;
  reason_code: string;
  score: AffectiveLabScore;
  evaluated_at: string;
  low_intensity: boolean;
};

export type AffectiveLabInitiative = {
  candidates: Array<{
    id: string;
    episode_id: string;
    thought_id: string;
    action: AffectiveLabInitiativeAction;
    motive_strength: number;
    source_numeric_inputs_valid: boolean;
  }>;
  decision: AffectiveLabInitiativeDecision;
  receipt: {
    id: string;
    decision_id: string;
    episode_id: string;
    action: AffectiveLabInitiativeAction;
    expression: AffectiveLabExpression;
    accepted_at: string;
    completed_at: string;
    status: 'completed';
  } | null;
  receipt_semantics: 'mock_preview_only';
};

export type AffectiveLabCorrection = {
  target: AffectiveLabFeedbackTarget;
  affected_sources: AffectiveLabSupportingContribution[];
  reliability_scope: 'runtime_only';
  cognitive_step: AffectiveLabCognitiveStep;
  initiative_after_correction: AffectiveLabInitiative | null;
  outcome: {
    feedback: {
      id: string;
      idempotency_key: string;
      kind: 'wrong_inference';
      estimate_id: string;
      episode_id: string;
      decision_id?: string | null;
      delivery_id?: string | null;
      recorded_at: string;
      reliability_delta: number;
      reliability_expires_at: string;
      trust_delta: number;
    };
    feedback_recorded: boolean;
    future_actions_blocked: boolean;
    original_delivery_preserved: boolean;
  };
  relationship_trust: { before: number; after: number };
  modality_reliability: Array<{ modality: string; before: number; after: number }>;
  source_reliability?: Array<{
    source_key: string;
    observation_kind: string;
    provider: string;
    feature_keys: string[];
    before: number;
    after: number;
  }>;
};

export type AffectiveLabEvidenceTrace = {
  contract_version: string;
  source_status: Array<{
    kind: string;
    status: 'present' | 'missing' | 'expired' | 'excluded';
    evidence_ids: string[];
    reason_codes: string[];
  }>;
  observations: Array<{
    evidence_id: string;
    kind: string;
    status: 'present' | 'missing' | 'expired' | 'excluded';
    origin: string;
    provider: string;
    observed_at: string;
    received_at: string;
    valid_until: string;
    quality: number;
    correlation_group: string;
    modalities: string[];
    summary?: string | null;
    facts: JsonValue;
    reason_codes: string[];
  }>;
  hypotheses: Array<{
    label: AffectiveLabHypothesisLabel;
    probability: number;
    selected: boolean;
    source_evidence_ids: string[];
    reason_codes: string[];
  }>;
  fusion: {
    selected_label?: AffectiveLabUserAffectLabel | null;
    selected_probability?: number | null;
    source_cap: number;
    independent_sources: number;
    conflict: boolean;
    conflicting_evidence_ids: string[];
    correlation_groups: Array<{
      correlation_group: string;
      provider: string;
      evidence_ids: string[];
      counted_once: boolean;
    }>;
    contributions: Array<{
      evidence_id: string;
      provider: string;
      correlation_group: string;
      label: AffectiveLabHypothesisLabel;
      raw_probability: number;
      quality: number;
      recency_decay: number;
      effective_contribution: number;
      independent: boolean;
    }>;
    reason_codes: string[];
  };
};

export type AffectiveLabResponse = {
  mode: 'simulation' | 'formal_chat';
  simulation_only: boolean;
  formal_chat_started: boolean;
  delivery: 'none' | 'mock_preview' | 'web_chat_persisted';
  reason: string;
  clock: string;
  simulation_id: string | null;
  semantic_inference: AffectiveLabSemanticInference;
  cognition: AffectiveLabCognitiveStep;
  evidence_trace: AffectiveLabEvidenceTrace;
  initiative: AffectiveLabInitiative | null;
  correction: AffectiveLabCorrection | null;
  conversation_id: string | null;
  opening_message: { role: 'assistant'; content: string } | null;
};

export type CognitionRuntimeMode = 'shadow' | 'active_observation_driven';

export type CognitionDeliveryStatus =
  | 'shadow_not_delivered'
  | 'not_attempted'
  | 'web_chat_persisted'
  | 'generation_abstained'
  | 'generation_timed_out'
  | 'generation_unavailable'
  | 'generation_invalid_output'
  | 'generation_interrupted'
  | 'generation_integrity_failed'
  | 'failed'
  | 'web_inbox_enabled';

export type CognitionDeliveryTrigger = 'affective_automatic' | 'affective_lab_manual';

export type CognitionDeliveryReceipt = {
  id: string;
  source_event_sequence: number;
  generation_id: string | null;
  decision_id: string;
  episode_id: string;
  action: AffectiveLabInitiativeAction;
  delivery_kind: 'affective_automatic';
  observation_provenance: 'operator_simulation';
  channel: 'web';
  conversation_id: string;
  message_id: string;
  conversation_event_id: string;
  turn_id: string;
  status: 'completed';
  accepted_at: string;
  completed_at: string;
};

type CognitionVoiceDeliveryReceiptBase = {
  id: string;
  source_event_sequence: number;
  generation_id: string;
  decision_id: string;
  episode_id: string;
  action: AffectiveLabInitiativeAction;
  delivery_kind: 'affective_automatic';
  observation_provenance: 'operator_simulation';
  channel: 'embedded';
  target_channel_id: string | null;
  accepted_at: string;
};

export type CognitionVoiceDeliveryReceipt =
  | (CognitionVoiceDeliveryReceiptBase & {
      status: 'pending';
      reason_code: null;
      completed_at: null;
    })
  | (CognitionVoiceDeliveryReceiptBase & {
      status: 'completed';
      reason_code: null;
      completed_at: string;
    })
  | (CognitionVoiceDeliveryReceiptBase & {
      status: 'skipped' | 'failed';
      reason_code: string;
      completed_at: string;
    });

export type CognitionRepetitionBasis = {
  policy_version: 'recent-affective-care-v1';
  window_seconds: number;
  care_family: string;
  matched_delivery_id: string;
  matched_source_event_seq: number;
  matched_decision_id: string;
  matched_thought_id: string;
  matched_message_id: string;
  prior_source_event_received_at: string;
  prior_completed_at: string;
  current_event_received_at: string;
  age_seconds: number;
  same_care_family: boolean;
  same_content: boolean;
  deferred_delivery: boolean;
};

export type CognitionObservationDecision = {
  id: string;
  action: AffectiveLabInitiativeAction;
  outcome: 'selected' | 'silent' | 'blocked';
  reason_code: string;
  utility: number;
  runtime_mode: CognitionRuntimeMode;
  delivery_attempted: boolean;
  delivery_status: CognitionDeliveryStatus;
  recent_affective_care?: boolean;
  repetition?: number;
  repetition_basis?: CognitionRepetitionBasis | null;
};

export type CognitionObservationResponse = {
  event_sequence: number;
  reused: boolean;
  observation_provenance: 'operator_simulation';
  delivery_trigger: 'affective_automatic';
  event: CognitionEvent;
  decision: CognitionObservationDecision | null;
  generation?: CognitionGenerationMetadata | null;
  delivery: CognitionDeliveryReceipt | null;
  voice_delivery?: CognitionVoiceDeliveryReceipt | null;
  delivery_status: CognitionDeliveryStatus;
};

export type CognitionGenerationFailureCode =
  | 'invalid_request'
  | 'empty_content'
  | 'response_too_large'
  | 'output_truncated'
  | 'non_json'
  | 'non_object'
  | 'unexpected_fields'
  | 'invalid_field_shape'
  | 'schema_version_mismatch'
  | 'invalid_abstain_shape'
  | 'missing_utterance'
  | 'missing_dialogue_act'
  | 'invalid_utterance'
  | 'dialogue_act_mismatch'
  | 'question_limit_exceeded'
  | 'question_count_mismatch'
  | 'invalid_grounding_refs'
  | 'request_build_failed'
  | 'legacy_unclassified';

export type CognitionGenerationMetadata = {
  id: string;
  source_event_sequence: number;
  decision_id: string;
  status:
    | 'in_progress'
    | 'generated'
    | 'abstained'
    | 'timed_out'
    | 'unavailable'
    | 'invalid_output'
    | 'interrupted';
  failure_code: CognitionGenerationFailureCode | null;
  utterance: string | null;
  dialogue_act: 'comfort_statement' | 'gentle_question' | 'social_check_in' | null;
  question_count: number;
  grounding_refs: string[];
  request: JsonValue;
  allowed_grounding_refs: JsonValue;
  schema_version: string;
  prompt_version: string;
  profile: string;
  provider: string | null;
  model: string | null;
  generator: string;
  latency_ms: number | null;
  started_at: string;
  completed_at: string | null;
};

export type CognitionTimelineResponse = Omit<CognitionObservationResponse, 'delivery_trigger'> & {
  delivery_trigger: string;
};

export type CognitionState = {
  user_id: string;
  version: number;
  last_processed_event_seq: number;
  affect: AffectiveLabAffectState;
  latest_user_affect_estimate: AffectiveLabAffectEstimate | null;
  relationship_trust: number;
  config_version: string;
  updated_at: string;
};

export type CognitionStateResponse = {
  runtime_mode: CognitionRuntimeMode;
  automatic_delivery_enabled: boolean;
  delivery_status: CognitionDeliveryStatus;
  state: CognitionState | null;
};

export type CognitionCursorPage<T> = {
  items: T[];
  next_cursor: string | null;
  has_more: boolean;
};

export type CognitionSemanticInferenceClaim = {
  subject: string;
  label: string;
  polarity: string;
  authority: string;
  raw_probability: number;
  source_cap: number;
  uncertainty_cap: number;
  final_confidence: number;
};

export type CognitionSemanticInference = {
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
  claims: CognitionSemanticInferenceClaim[];
  reason_codes: string[];
};

export type CognitionEvent = {
  sequence: number;
  id: string;
  kind: string;
  actor: string;
  origin: string;
  channel_id: string | null;
  occurred_at: string;
  received_at: string;
  confidence: number;
  idempotency_key: string | null;
  config_version: string;
  evidence_refs: string[];
  processing_status: string;
  processing_reason: string | null;
  semantic_inference: CognitionSemanticInference | null;
};

export type CognitionThought = AffectiveLabThought & {
  user_id: string;
  source_event_seq: number;
  expressed_at?: string | null;
  updated_at: string;
};

export type InitiativeDecisionSummary = {
  source_event_sequence: number;
  id: string;
  action: AffectiveLabInitiativeAction;
  outcome: 'selected' | 'silent' | 'blocked';
  reason_code: string;
  utility: number;
  evaluated_at: string;
  runtime_mode: CognitionRuntimeMode;
  delivery_attempted: boolean;
  delivery_status: CognitionDeliveryStatus;
  generation?: CognitionGenerationMetadata | null;
  delivery: CognitionDeliveryReceipt | null;
  voice_delivery?: CognitionVoiceDeliveryReceipt | null;
};

export type AffectiveShadowDecision = {
  id: string;
  chosen_action: AffectiveLabInitiativeAction;
  outcome: 'selected' | 'silent' | 'blocked';
  reason: string;
  reason_code: string;
  confidence: number;
  utility: number;
  low_intensity: boolean;
  score: AffectiveLabScore;
  would_expression: AffectiveLabExpression | null;
  record: AffectiveLabInitiativeDecision | null;
};

export type InitiativeDecisionDetail = InitiativeDecisionSummary & {
  decision: AffectiveShadowDecision;
  would_expression: AffectiveLabExpression | null;
  candidates: AffectiveLabInitiative['candidates'];
  estimate: AffectiveLabAffectEstimate | null;
  thought: AffectiveLabThought | null;
  context: JsonValue;
  config_version: string;
  evaluator_version: string;
  model_version: string | null;
  prompt_version: string | null;
};

export type MemoryInfo = {
  id: string;
  memory_layer: string;
  node_type: string;
  kind: string;
  scope: string;
  content: string;
  importance: number;
  confidence: number;
  salience: number;
  visibility: string;
  sensitive: boolean;
  status: string;
  topic_tags: string[];
  affect_tags: string[];
  evidence_summary?: string | null;
  metadata: JsonValue;
};

export type MemoryPrivacy = {
  enabled: boolean;
  capture_mode: string;
  automatic_capture_enabled: boolean;
  paused_until?: string | null;
  explicit_memory_enabled: boolean;
  sensitive_auto_capture_allowed: boolean;
  sensitive_direct_entry_allowed: boolean;
  supported_capture_modes: string[];
};

export type MemoryCapabilities = {
  system: string;
  abi_version: number;
  supports_store: boolean;
  supports_list: boolean;
  supports_get: boolean;
  supports_retrieve: boolean;
  supports_update: boolean;
  supports_delete: boolean;
  supports_clear_user: boolean;
  supports_metadata: boolean;
  supports_search_filters: boolean;
  supports_layer_filters: boolean;
  supports_similarity_threshold: boolean;
  supports_graph: boolean;
  supports_relationship_edges: boolean;
  async_writes: boolean;
  max_content_chars?: number | null;
  diagnostics?: Record<string, JsonValue>;
};

export type MemoryConsolidationResult = {
  scanned: number;
  deduplicated: number;
  promoted: number;
  demoted: number;
  superseded: number;
  contradictions: number;
  transformed_affective_guidance: number;
};

export type RelationshipProfile = {
  user_id: string;
  trust: number;
  familiarity: number;
  summary: string;
  preference_summary: string;
  preferences: Record<string, string>;
  signal_counts: Record<string, number>;
  privacy: {
    user_visible: boolean;
    stores_preferences: boolean;
    stores_raw_evidence: boolean;
    clearable: boolean;
  };
  updated_at: string;
};

export type SensorSummary = {
  sensor_id: string;
  display_name: string;
  source: string;
  unit: string;
  value_type: string;
  last_seen_at?: string | null;
  latest?: {
    sensor_id: string;
    value: JsonValue;
    timestamp: string;
    quality: number;
  } | null;
  metadata?: JsonValue;
};
