// API types used by the app.
//
// 1. Types the server documents in OpenAPI are re-exported from ./generated/schema
//    (regenerate with `bash scripts/generate-frontend-api-types.sh`). Do not redefine them.
// 2. Endpoints that are not yet in the OpenAPI document keep a hand-written type in the
//    "Manual" section below. Each one is a candidate for a `#[utoipa::path]` annotation
//    on the server; once added, move the type to section 1.
import type { JsonValue } from './errors';
import type * as Api from './generated/schema';

export { ApiError, AuthExpiredError, type ApiErrorPayload, type JsonValue } from './errors';
export type { Api };
export type {
  ApiOperationKey,
  ApiOperations,
  ApiPathParams,
  ApiQuery,
  ApiRequestBody,
  ApiResponse,
} from './generated/schema';

// ---------------------------------------------------------------------------
// 1. Generated from OpenAPI
// ---------------------------------------------------------------------------

export type AuthResponse = Api.AuthResponse;
export type TokenResponse = Api.TokenResponse;
export type UserInfo = Api.UserInfo;
export type Skill = Api.SkillResponse;
export type SensorSummary = Api.SensorSummary;
export type EffectRecord = Api.EffectRecord;
export type EffectStatus = Api.EffectStatus;
export type ExecuteToolRequest = Api.ExecuteToolRequest;

/**
 * `/health` in normal mode is `Api.HealthResponse`. The OOBE router answers the same
 * path with `{ status: "setup", mode: "oobe" }`, which is not part of the document.
 */
export type HealthResponse =
  | (Api.HealthResponse & { mode?: undefined })
  | { status: string; mode: string; version?: undefined; modules?: undefined };

// ---------------------------------------------------------------------------
// 2. Manual: endpoints not yet documented in OpenAPI
//    (channels, devices, settings, skills/match, tools list, memories, expression)
// ---------------------------------------------------------------------------

/** Receipt carried by a succeeded effect (`Completion.receipt` is untyped JSON in OpenAPI). */
export type ToolResult = {
  call_id: string;
  success: boolean;
  output: JsonValue;
  // Opaque typed content is untrusted; clients must not dereference resource URIs.
  presentation?: JsonValue[] | null;
  display?: string | null;
};

export function asToolResult(value: unknown): ToolResult | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const record = value as Partial<ToolResult>;
  return typeof record.success === 'boolean' && 'output' in record ? (record as ToolResult) : null;
}

export type ChannelInfo = {
  id: string;
  owner_user_id?: string | null;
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
  applied: string[];
  requires_restart: string[];
  ignored_runtime: string[];
  module_reports: Array<{ module: string; applied: string[]; error?: string | null }>;
  errors: string[];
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
  relationship_epoch?: number;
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
