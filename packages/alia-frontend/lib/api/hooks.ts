import { useEffect } from 'react';

import {
  apiRequest,
  authedFetcher,
  authedRequest,
  connectConversationStream,
  healthRequest,
  normalizeApiPath,
} from '@/lib/api/client';
import type {
  AffectiveLabRequest,
  AffectiveLabResponse,
  AgentEvent,
  ApproveToolConfirmationResponse,
  AuthResponse,
  ChannelsResponse,
  Conversation,
  ConversationMessage,
  ConversationStreamEvent,
  CognitionCursorPage,
  CognitionContextObservationRequest,
  CognitionEvent,
  CognitionObservationRequest,
  CognitionObservationResponse,
  CognitionOpportunityRequest,
  CognitionStateResponse,
  CognitionTimelineResponse,
  CognitionThought,
  CreateConversationRequest,
  DeviceInfo,
  MatchSkillResponse,
  MemoryCapabilities,
  MemoryConsolidationResult,
  MemoryInfo,
  MemoryPrivacy,
  InitiativeDecisionDetail,
  InitiativeDecisionSummary,
  ProactiveCheckRequest,
  ProactiveCheckResponse,
  ProactiveFeedbackRequest,
  ProactiveFeedbackResponse,
  ProactiveStatusResponse,
  RelationshipProfile,
  SensorSummary,
  SendConversationMessageRequest,
  SendConversationMessageResponse,
  SettingsResponse,
  SettingsUpdateResponse,
  Skill,
  SkillMutationResponse,
  ToolConfirmation,
  ToolConfirmationStatus,
  ToolDefinition,
  ToolResult,
  RejectToolConfirmationResponse,
  UpdateConversationRequest,
  UpdateSkillRequest,
} from '@/lib/api/types';
import { useSession } from '@/lib/session/provider';
import useSWR from 'swr';
import useSWRInfinite from 'swr/infinite';
import useSWRMutation from 'swr/mutation';

type MutationArg<TBody> = {
  arg: TBody;
};

function keyFor(baseUrl: string | null, token: string | null, path: string, auth = true) {
  if (baseUrl === null) return null;
  if (auth && !token) return null;
  return [baseUrl, auth ? token : 'public', path] as const;
}

export function useHealth() {
  const session = useSession();
  return useSWR(
    session.hydrated && session.effectiveBaseUrl !== null
      ? [session.effectiveBaseUrl, 'public', '/health']
      : null,
    ([baseUrl]) => healthRequest(baseUrl),
    { refreshInterval: 15000 }
  );
}

export function useProbeServer() {
  return useSWRMutation('server-probe', (_key, { arg }: MutationArg<{ baseUrl: string | null }>) =>
    healthRequest(arg.baseUrl)
  );
}

export function usePublicMutation<TBody, TResponse>(path: string, method = 'POST') {
  const session = useSession();
  return useSWRMutation(
    session.effectiveBaseUrl !== null ? [session.effectiveBaseUrl, 'public', path] : null,
    ([baseUrl, , endpoint], { arg }: MutationArg<TBody>) =>
      apiRequest<TResponse>(baseUrl, endpoint, { method, body: arg })
  );
}

export function useApiMutation<TBody, TResponse>(path: string, method = 'POST') {
  const session = useSession();
  return useSWRMutation(
    keyFor(session.effectiveBaseUrl, session.accessToken, path),
    ([, , endpoint], { arg }: MutationArg<TBody>) =>
      authedRequest<TResponse>(session, endpoint, { method, body: arg })
  );
}

export function useApiAction<TResponse = unknown>() {
  const session = useSession();
  return useSWRMutation(
    keyFor(session.effectiveBaseUrl, session.accessToken, '__action__'),
    ([,], { arg }: MutationArg<{ path: string; method?: string; body?: unknown }>) =>
      authedRequest<TResponse>(session, arg.path, {
        method: arg.method ?? 'POST',
        body: arg.body,
      })
  );
}

export function useAuthLogin() {
  return usePublicMutation<{ email: string; password: string }, AuthResponse>('/api/v1/auth/login');
}

export function useAuthRegister() {
  return usePublicMutation<{ email: string; name: string; password: string }, AuthResponse>(
    '/api/v1/auth/register'
  );
}

export function useSetupTemplate() {
  return usePublicMutation<undefined, { template: string }>('/api/v1/setup/generate-config');
}

export function useSaveSetupConfig() {
  return usePublicMutation<
    { config: string; path?: string },
    { success: boolean; path: string; error?: string }
  >('/api/v1/setup/save-config');
}

export function useChannels() {
  const session = useSession();
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, '/api/v1/channels'),
    ([, , path]) => authedFetcher<ChannelsResponse>(session, path)
  );
}

export function useConversations(limit = 100, refreshInterval = 0) {
  const session = useSession();
  const path = normalizeApiPath('/api/v1/conversations', { limit });
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, path),
    ([, , endpoint]) => authedFetcher<Conversation[]>(session, endpoint),
    { refreshInterval }
  );
}

export function useConversation(id?: string | null) {
  const session = useSession();
  const path = id ? `/api/v1/conversations/${id}` : null;
  return useSWR(
    path ? keyFor(session.effectiveBaseUrl, session.accessToken, path) : null,
    ([, , endpoint]) => authedFetcher<Conversation>(session, endpoint)
  );
}

export function useCreateConversation() {
  return useApiMutation<CreateConversationRequest, Conversation>('/api/v1/conversations');
}

export function useUpdateConversation(id?: string | null) {
  const session = useSession();
  const path = id ? `/api/v1/conversations/${id}` : null;
  return useSWRMutation(
    path ? keyFor(session.effectiveBaseUrl, session.accessToken, path) : null,
    ([, , endpoint], { arg }: MutationArg<UpdateConversationRequest>) =>
      authedRequest<Conversation>(session, endpoint, { method: 'PATCH', body: arg })
  );
}

export function useConversationMessages(id?: string | null, limit = 1000, refreshInterval = 0) {
  const session = useSession();
  const path = id ? normalizeApiPath(`/api/v1/conversations/${id}/messages`, { limit }) : null;
  return useSWR(
    path ? keyFor(session.effectiveBaseUrl, session.accessToken, path) : null,
    ([, , endpoint]) => authedFetcher<ConversationMessage[]>(session, endpoint),
    { refreshInterval }
  );
}

export function useSendConversationMessage(id?: string | null) {
  const session = useSession();
  const path = id ? `/api/v1/conversations/${id}/messages` : null;
  return useSWRMutation(
    path ? keyFor(session.effectiveBaseUrl, session.accessToken, path) : null,
    ([, , endpoint], { arg }: MutationArg<SendConversationMessageRequest>) =>
      authedRequest<SendConversationMessageResponse>(session, endpoint, {
        method: 'POST',
        body: arg,
      })
  );
}

export function useConversationEvents(
  id?: string | null,
  limit = 1000,
  turnId?: string | null,
  refreshInterval = 0
) {
  const session = useSession();
  const path = id
    ? normalizeApiPath(`/api/v1/conversations/${id}/events`, { limit, turn_id: turnId })
    : null;
  return useSWR(
    path ? keyFor(session.effectiveBaseUrl, session.accessToken, path) : null,
    ([, , endpoint]) => authedFetcher<AgentEvent[]>(session, endpoint),
    { refreshInterval }
  );
}

export type ConversationStreamOptions = {
  conversationId?: string | null;
  turnId?: string | null;
  enabled?: boolean;
  onChunk: (chunk: string, event: ConversationStreamEvent) => void;
  onEnd: (event: ConversationStreamEvent) => void;
  onRecover?: () => void;
  onError?: (event: Event) => void;
};

export function useConversationStream({
  conversationId,
  turnId,
  enabled = true,
  onChunk,
  onEnd,
  onRecover,
  onError,
}: ConversationStreamOptions) {
  const session = useSession();

  useEffect(() => {
    if (!enabled || !conversationId || !turnId || !session.accessToken) return undefined;

    let ended = false;
    const socket = connectConversationStream({
      baseUrl: session.effectiveBaseUrl,
      token: session.accessToken,
      conversationId,
      turnId,
      onChunk,
      onEnd: (event) => {
        ended = true;
        onEnd(event);
      },
      onError,
      onClose: () => {
        if (!ended) {
          onRecover?.();
        }
      },
    });

    return () => {
      ended = true;
      socket.close();
    };
  }, [
    conversationId,
    enabled,
    onChunk,
    onEnd,
    onError,
    onRecover,
    session.accessToken,
    session.effectiveBaseUrl,
    turnId,
  ]);
}

export function useDeviceCandidate() {
  const session = useSession();
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, '/api/v1/device'),
    ([, , path]) => authedFetcher<DeviceInfo | null>(session, path)
  );
}

export function useBindDevice() {
  return useApiMutation<
    {
      channel_id?: string;
      server_id?: string;
      server_name?: string;
      server_endpoint?: string;
      require_confirmation?: boolean;
    },
    DeviceInfo
  >('/api/v1/device/bind');
}

export function useSettings(prefix?: string) {
  const session = useSession();
  const path = normalizeApiPath('/api/v1/settings', { prefix });
  return useSWR(keyFor(session.effectiveBaseUrl, session.accessToken, path), ([, , endpoint]) =>
    authedFetcher<SettingsResponse>(session, endpoint)
  );
}

export function usePatchSettings() {
  return useApiMutation<Record<string, unknown>, SettingsUpdateResponse>(
    '/api/v1/settings',
    'PATCH'
  );
}

export function useSkills() {
  const session = useSession();
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, '/api/v1/skills'),
    ([, , path]) => authedFetcher<Skill[]>(session, path)
  );
}

export function useMatchSkill() {
  return useApiMutation<{ intent: string }, MatchSkillResponse>('/api/v1/skills/match');
}

export function useUpdateSkill() {
  const session = useSession();
  return useSWRMutation(
    keyFor(session.effectiveBaseUrl, session.accessToken, '__skill_update__'),
    ([,], { arg }: MutationArg<{ name: string; updates: UpdateSkillRequest }>) =>
      authedRequest<SkillMutationResponse>(
        session,
        `/api/v1/skills/${encodeURIComponent(arg.name)}`,
        { method: 'PUT', body: arg.updates }
      )
  );
}

export function useTools() {
  const session = useSession();
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, '/api/v1/tools'),
    ([, , path]) => authedFetcher<ToolDefinition[]>(session, path)
  );
}

export function useExecuteTool() {
  return useApiMutation<
    { tool_name: string; arguments: unknown; call_id?: string; conversation_id?: string },
    ToolResult
  >('/api/v1/tools/execute');
}

export function useSandboxFiles(enabled = true, path = '') {
  const session = useSession();
  const key = enabled
    ? keyFor(
        session.effectiveBaseUrl,
        session.accessToken,
        normalizeApiPath('/api/v1/tools/execute', { tool: 'sandbox_list_files', path })
      )
    : null;
  return useSWR(key, () =>
    authedRequest<ToolResult>(session, '/api/v1/tools/execute', {
      method: 'POST',
      body: {
        tool_name: 'sandbox_list_files',
        arguments: { path, max_depth: 3 },
      },
    })
  );
}

export function useToolConfirmations(
  conversationId?: string | null,
  turnId?: string | null,
  status: ToolConfirmationStatus | 'all' = 'pending'
) {
  const session = useSession();
  const path = normalizeApiPath('/api/v1/tool-confirmations', {
    conversation_id: conversationId ?? undefined,
    turn_id: turnId ?? undefined,
    status,
  });
  return useSWR(keyFor(session.effectiveBaseUrl, session.accessToken, path), ([, , endpoint]) =>
    authedFetcher<ToolConfirmation[]>(session, endpoint)
  );
}

export function useApproveToolConfirmation() {
  const session = useSession();
  return useSWRMutation(
    keyFor(session.effectiveBaseUrl, session.accessToken, '__tool_confirmation_approve__'),
    ([,], { arg }: MutationArg<string>) =>
      authedRequest<ApproveToolConfirmationResponse>(
        session,
        `/api/v1/tool-confirmations/${arg}/approve`,
        { method: 'POST' }
      )
  );
}

export function useRejectToolConfirmation() {
  const session = useSession();
  return useSWRMutation(
    keyFor(session.effectiveBaseUrl, session.accessToken, '__tool_confirmation_reject__'),
    ([,], { arg }: MutationArg<string>) =>
      authedRequest<RejectToolConfirmationResponse>(
        session,
        `/api/v1/tool-confirmations/${arg}/reject`,
        { method: 'POST' }
      )
  );
}

export function useProactiveStatus() {
  const session = useSession();
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, '/api/v1/proactive/status'),
    ([, , path]) => authedFetcher<ProactiveStatusResponse>(session, path)
  );
}

export function useRunProactiveCheck() {
  return useApiMutation<ProactiveCheckRequest, ProactiveCheckResponse>('/api/v1/proactive/check');
}

export function useSubmitProactiveFeedback(attemptId?: string | null) {
  const session = useSession();
  const path = attemptId ? `/api/v1/proactive/attempts/${attemptId}/feedback` : null;
  return useSWRMutation(
    path ? keyFor(session.effectiveBaseUrl, session.accessToken, path) : null,
    ([, , endpoint], { arg }: MutationArg<ProactiveFeedbackRequest>) =>
      authedRequest<ProactiveFeedbackResponse>(session, endpoint, {
        method: 'POST',
        body: arg,
      })
  );
}

export function useSimulateAffectiveLab() {
  return useApiMutation<AffectiveLabRequest, AffectiveLabResponse>(
    '/api/v1/affective-lab/simulate'
  );
}

export function useStartAffectiveLabChat() {
  return useApiMutation<AffectiveLabRequest, AffectiveLabResponse>(
    '/api/v1/affective-lab/start-chat'
  );
}

export function useSubmitCognitionObservation() {
  return useApiMutation<CognitionObservationRequest, CognitionObservationResponse>(
    '/api/v1/cognition/observations'
  );
}

export function useSubmitCognitionContextObservation() {
  return useApiMutation<CognitionContextObservationRequest, CognitionTimelineResponse>(
    '/api/v1/cognition/context-observations'
  );
}

export function useSubmitCognitionOpportunity() {
  return useApiMutation<CognitionOpportunityRequest, CognitionTimelineResponse>(
    '/api/v1/cognition/opportunities'
  );
}

const COGNITION_REFRESH_INTERVAL_MS = 5000;

export function useCognitionState(refreshInterval = COGNITION_REFRESH_INTERVAL_MS) {
  const session = useSession();
  const path = '/api/v1/cognition/state';
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, path),
    ([, , endpoint]) => authedFetcher<CognitionStateResponse>(session, endpoint),
    { refreshInterval }
  );
}

function useCognitionCursorPages<T>(
  path: string,
  limit = 25,
  refreshInterval = COGNITION_REFRESH_INTERVAL_MS
) {
  const session = useSession();
  return useSWRInfinite<CognitionCursorPage<T>>(
    (_pageIndex, previousPage) => {
      if (previousPage && (!previousPage.has_more || !previousPage.next_cursor)) return null;
      const endpoint = normalizeApiPath(path, {
        cursor: previousPage?.next_cursor,
        limit,
      });
      return keyFor(session.effectiveBaseUrl, session.accessToken, endpoint);
    },
    ([, , endpoint]: readonly [string, string, string]) =>
      authedFetcher<CognitionCursorPage<T>>(session, endpoint),
    { refreshInterval }
  );
}

export function useCognitionEvents(limit = 25) {
  return useCognitionCursorPages<CognitionEvent>('/api/v1/cognition/events', limit);
}

export function useCognitionThoughts(limit = 25) {
  return useCognitionCursorPages<CognitionThought>('/api/v1/cognition/thoughts', limit);
}

export function useInitiativeDecisions(limit = 25) {
  return useCognitionCursorPages<InitiativeDecisionSummary>('/api/v1/initiative/decisions', limit);
}

export function useInitiativeDecision(
  id?: string | null,
  refreshInterval = COGNITION_REFRESH_INTERVAL_MS
) {
  const session = useSession();
  const path = id ? `/api/v1/initiative/decisions/${encodeURIComponent(id)}` : null;
  return useSWR(
    path ? keyFor(session.effectiveBaseUrl, session.accessToken, path) : null,
    ([, , endpoint]) => authedFetcher<InitiativeDecisionDetail>(session, endpoint),
    { refreshInterval }
  );
}

export function useMemories(layer?: string) {
  const session = useSession();
  const path = normalizeApiPath('/api/v1/memories', { layer, limit: 500 });
  return useSWR(keyFor(session.effectiveBaseUrl, session.accessToken, path), ([, , endpoint]) =>
    authedFetcher<MemoryInfo[]>(session, endpoint)
  );
}

export function useMemoryPrivacy() {
  const session = useSession();
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, '/api/v1/memories/privacy'),
    ([, , path]) => authedFetcher<MemoryPrivacy>(session, path)
  );
}

export function useMemoryCapabilities() {
  const session = useSession();
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, '/api/v1/memories/capabilities'),
    ([, , path]) => authedFetcher<MemoryCapabilities>(session, path)
  );
}

export function useCreateMemory() {
  return useApiMutation<
    {
      content: string;
      memory_layer?: string;
      node_type?: string;
      kind?: string;
      importance?: number;
    },
    MemoryInfo
  >('/api/v1/memories');
}

export function useSearchMemories() {
  return useApiMutation<{ query: string; max_results?: number; layers?: string[] }, MemoryInfo[]>(
    '/api/v1/memories/search'
  );
}

export function useUpdateMemoryPrivacy() {
  return useApiMutation<
    {
      enabled?: boolean;
      automatic_capture_enabled?: boolean;
      capture_mode?: string;
      pause_days?: number;
      clear_pause?: boolean;
    },
    MemoryPrivacy
  >('/api/v1/memories/privacy', 'PATCH');
}

export function useConsolidateMemories() {
  return useApiMutation<undefined, MemoryConsolidationResult>('/api/v1/memories/consolidate');
}

export function useRelationshipProfile() {
  const session = useSession();
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, '/api/v1/expression/relationship'),
    ([, , path]) => authedFetcher<RelationshipProfile>(session, path)
  );
}

export function useSensors() {
  const session = useSession();
  return useSWR(
    keyFor(session.effectiveBaseUrl, session.accessToken, '/api/v1/sensors'),
    ([, , path]) => authedFetcher<SensorSummary[]>(session, path)
  );
}
