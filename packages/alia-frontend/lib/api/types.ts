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

export type ProactiveAttemptStatus =
  | 'candidate'
  | 'suppressed'
  | 'spoken'
  | 'failed'
  | 'feedback';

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
