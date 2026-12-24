import { authSession } from '@/lib/api/auth-session';
import { apiRequest, normalizeApiPath, type RequestOptions } from '@/lib/api/client';
import { executeToolRequest } from '@/lib/api/tool-recovery';
import type {
  AuthResponse,
  ChannelsResponse,
  DeviceInfo,
  EffectRecord,
  ExecuteToolRequest,
  HealthResponse,
  MatchSkillResponse,
  MemoryCapabilities,
  MemoryConsolidationResult,
  MemoryInfo,
  MemoryPrivacy,
  RelationshipProfile,
  SensorSummary,
  SettingsResponse,
  SettingsUpdateResponse,
  Skill,
  ToolDefinition,
} from '@/lib/api/types';
import { useSession } from '@/lib/session/provider';
import useSWR, { type SWRConfiguration } from 'swr';
import useSWRMutation from 'swr/mutation';

type MutationArg<TBody> = {
  arg: TBody;
};

/**
 * Authenticated cache keys are scoped by server and account, not by access token:
 * a refreshed token must not discard cached data or refetch every query.
 */
function authKey(session: ReturnType<typeof useSession>, path: string) {
  if (session.effectiveBaseUrl === null || !session.accessToken || !session.user) return null;
  return [session.effectiveBaseUrl, session.user.id, path] as const;
}

/** Authenticated request with shared token refresh, one retry on 401 and sign-out on rejection. */
export function authorizedRequest<T>(path: string, options?: Omit<RequestOptions, 'token'>) {
  return authSession.authorizedRequest<T>(path, options);
}

function useAuthedQuery<T>(path: string, config?: SWRConfiguration<T>) {
  const session = useSession();
  return useSWR<T>(
    authKey(session, path),
    ([, , endpoint]: readonly [string, string, string]) => authorizedRequest<T>(endpoint),
    config
  );
}

export function useHealth() {
  const session = useSession();
  return useSWR(
    session.hydrated && session.effectiveBaseUrl !== null
      ? [session.effectiveBaseUrl, 'public', '/health']
      : null,
    ([baseUrl, , path]) => apiRequest<HealthResponse>(baseUrl, path),
    { refreshInterval: 15000 }
  );
}

export function useProbeServer() {
  return useSWRMutation('server-probe', (_key, { arg }: MutationArg<{ baseUrl: string | null }>) =>
    apiRequest<HealthResponse>(arg.baseUrl, '/health')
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
    authKey(session, path),
    ([, , endpoint], { arg }: MutationArg<TBody>) =>
      authorizedRequest<TResponse>(endpoint, { method, body: arg })
  );
}

export function useApiAction<TResponse = unknown>() {
  const session = useSession();
  return useSWRMutation(
    authKey(session, '__action__'),
    (_key, { arg }: MutationArg<{ path: string; method?: string; body?: unknown }>) =>
      authorizedRequest<TResponse>(arg.path, { method: arg.method ?? 'POST', body: arg.body })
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
  return useAuthedQuery<ChannelsResponse>('/api/v1/channels');
}

export function useDeviceCandidate() {
  return useAuthedQuery<DeviceInfo | null>('/api/v1/device');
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
  return useAuthedQuery<SettingsResponse>(normalizeApiPath('/api/v1/settings', { prefix }));
}

export function usePatchSettings() {
  return useApiMutation<Record<string, unknown>, SettingsUpdateResponse>(
    '/api/v1/settings',
    'PATCH'
  );
}

export function useSkills() {
  return useAuthedQuery<Skill[]>('/api/v1/skills');
}

export function useMatchSkill() {
  return useApiMutation<{ intent: string }, MatchSkillResponse>('/api/v1/skills/match');
}

export function useTools() {
  return useAuthedQuery<ToolDefinition[]>('/api/v1/tools');
}

export function useExecuteTool() {
  const session = useSession();
  return useSWRMutation(
    authKey(session, '/api/v1/tools/execute'),
    (
      [, , endpoint],
      { arg }: MutationArg<{ request: ExecuteToolRequest; reconcile: boolean }>
    ) =>
      executeToolRequest(
        arg.request,
        arg.reconcile,
        (before) =>
          authorizedRequest<EffectRecord[]>(
            normalizeApiPath('/api/v1/effects', {
              request_id: arg.request.request_id,
              before,
              limit: 100,
            })
          ),
        () => authorizedRequest<EffectRecord>(endpoint, { method: 'POST', body: arg.request })
      )
  );
}

export function useMemories(layer?: string) {
  return useAuthedQuery<MemoryInfo[]>(normalizeApiPath('/api/v1/memories', { layer, limit: 100 }));
}

export function useMemoryPrivacy() {
  return useAuthedQuery<MemoryPrivacy>('/api/v1/memories/privacy');
}

export function useMemoryCapabilities() {
  return useAuthedQuery<MemoryCapabilities>('/api/v1/memories/capabilities');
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
  return useAuthedQuery<RelationshipProfile>('/api/v1/expression/relationship');
}

export function useSensors() {
  return useAuthedQuery<SensorSummary[]>('/api/v1/sensors');
}
