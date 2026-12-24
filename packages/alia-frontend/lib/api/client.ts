import {
  ApiError,
  type ConversationStreamEvent,
  type HealthResponse,
  type JsonValue,
} from '@/lib/api/types';
import type { SessionContextShape } from '@/lib/api/session-shape';

type RequestOptions = Omit<RequestInit, 'body'> & {
  body?: unknown;
  token?: string | null;
};

type AuthedRequestOptions = Omit<RequestOptions, 'token'>;

export function normalizeApiPath(
  path: string,
  query?: Record<string, string | number | boolean | null | undefined>
) {
  const [pathname, existingQuery] = path.split('?');
  const params = new URLSearchParams(existingQuery ?? '');
  for (const [key, value] of Object.entries(query ?? {})) {
    if (value !== null && value !== undefined && value !== '') {
      params.set(key, String(value));
    }
  }
  const suffix = params.toString();
  return suffix ? `${pathname}?${suffix}` : pathname;
}

export function toApiUrl(baseUrl: string | null, path: string) {
  if (/^https?:\/\//i.test(path)) return path;
  const normalizedPath = path.startsWith('/') ? path : `/${path}`;
  if (!baseUrl) return normalizedPath;
  return `${baseUrl.replace(/\/+$/, '')}${normalizedPath}`;
}

export function toWebSocketUrl(baseUrl: string | null, path: string) {
  const apiUrl = toApiUrl(baseUrl, path);
  const fallbackOrigin =
    typeof window !== 'undefined' && window.location?.origin
      ? window.location.origin
      : 'http://127.0.0.1';
  const url = new URL(apiUrl, fallbackOrigin);
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  return url.toString();
}

function isJsonResponse(response: Response) {
  return response.headers.get('content-type')?.includes('application/json') ?? false;
}

function isJsonObject(value: unknown): value is Record<string, JsonValue> {
  return Boolean(value && typeof value === 'object' && !Array.isArray(value));
}

function readableErrorMessage(value: JsonValue | undefined, fallback: string): string {
  if (typeof value === 'string') return value;
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  if (Array.isArray(value)) {
    const message = value
      .map((item) => readableErrorMessage(item, ''))
      .find((item) => item.trim().length > 0);
    return message ?? fallback;
  }
  if (value && typeof value === 'object') {
    const record = value as Record<string, JsonValue>;
    for (const key of ['message', 'detail', 'error', 'reason', 'description']) {
      const message = readableErrorMessage(record[key], '');
      if (message.trim().length > 0) return message;
    }
    const code = readableErrorMessage(record.code, '');
    if (code.trim().length > 0) return code;
    try {
      return JSON.stringify(value);
    } catch {
      return fallback;
    }
  }
  return fallback;
}

export async function apiRequest<T>(
  baseUrl: string | null,
  path: string,
  { body, token, headers, ...init }: RequestOptions = {}
): Promise<T> {
  const url = toApiUrl(baseUrl, path);
  let response: Response;
  try {
    response = await fetch(url, {
      ...init,
      headers: {
        Accept: 'application/json',
        ...(body !== undefined ? { 'Content-Type': 'application/json' } : null),
        ...(token ? { Authorization: `Bearer ${token}` } : null),
        ...headers,
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch (error) {
    const reason = error instanceof Error && error.message ? ` ${error.message}.` : '';
    throw new ApiError(
      0,
      `Unable to reach Alia server at ${url}.${reason} Check the server URL and make sure the backend is running.`,
      null
    );
  }

  const jsonResponse = isJsonResponse(response);
  const payload = jsonResponse ? ((await response.json()) as JsonValue) : null;

  if (!response.ok) {
    const message = readableErrorMessage(
      payload ?? undefined,
      `Request failed with ${response.status}`
    );
    throw new ApiError(response.status, message, payload);
  }

  if (!jsonResponse) {
    const contentType = response.headers.get('content-type') ?? 'non-JSON response';
    throw new ApiError(
      response.status,
      `Expected Alia API JSON from ${url}, but received ${contentType}. Check the server URL.`,
      payload
    );
  }

  return payload as T;
}

export function assertAliaHealthResponse(
  health: HealthResponse,
  baseUrl: string | null
): asserts health is HealthResponse {
  const payload = health as unknown;
  if (!isJsonObject(payload)) {
    throw new ApiError(
      200,
      `Expected Alia API JSON from ${toApiUrl(baseUrl, '/health')}, but the health payload was not an object. Check the server URL.`,
      null
    );
  }

  const status = typeof payload.status === 'string' ? payload.status : '';
  const mode = typeof payload.mode === 'string' ? payload.mode : '';
  const version = typeof payload.version === 'string' ? payload.version : '';
  const modules = payload.modules;
  const runtimeStatus = ['ok', 'healthy', 'degraded', 'unhealthy'].includes(status);
  const setupStatus = status === 'setup' && mode === 'oobe';

  if (setupStatus || (runtimeStatus && version && isJsonObject(modules))) {
    return;
  }

  throw new ApiError(
    200,
    `Expected Alia API JSON from ${toApiUrl(baseUrl, '/health')}, but the health payload did not match Alia Server. Check the server URL.`,
    payload
  );
}

export async function healthRequest(baseUrl: string | null) {
  const health = await apiRequest<HealthResponse>(baseUrl, '/health');
  assertAliaHealthResponse(health, baseUrl);
  return health;
}

export function authedFetcher<T>(session: SessionContextShape, path: string) {
  return authedRequest<T>(session, path);
}

export async function authedRequest<T>(
  session: SessionContextShape,
  path: string,
  options: AuthedRequestOptions = {}
): Promise<T> {
  const failedAccessToken = session.accessToken;
  const requestBaseUrl = session.effectiveBaseUrl;
  const requestAuthGeneration = session.authGeneration;

  try {
    return await apiRequest<T>(requestBaseUrl, path, {
      ...options,
      token: failedAccessToken,
    });
  } catch (error) {
    if (!(error instanceof ApiError) || error.status !== 401 || !failedAccessToken) {
      throw error;
    }
  }

  const refreshedAccessToken = await session.refreshAccessToken(
    failedAccessToken,
    requestBaseUrl,
    requestAuthGeneration
  );

  try {
    return await apiRequest<T>(requestBaseUrl, path, {
      ...options,
      token: refreshedAccessToken,
    });
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) {
      await session.expireAuth({
        baseUrl: requestBaseUrl,
        authGeneration: requestAuthGeneration,
        accessToken: refreshedAccessToken,
      });
    }
    throw error;
  }
}

export type ConversationStreamHandlers = {
  baseUrl: string | null;
  token: string;
  conversationId: string;
  turnId: string;
  onChunk: (chunk: string, event: ConversationStreamEvent) => void;
  onEnd: (event: ConversationStreamEvent) => void;
  onOpen?: () => void;
  onError?: (event: Event) => void;
  onClose?: (event: CloseEvent) => void;
};

function isConversationStreamEvent(value: unknown): value is ConversationStreamEvent {
  if (!value || typeof value !== 'object') return false;
  const event = value as { type?: unknown; payload?: unknown };
  if (event.type !== 'StreamChunk' && event.type !== 'StreamEnd') return false;
  if (!event.payload || typeof event.payload !== 'object') return false;
  const payload = event.payload as Record<string, unknown>;
  return (
    typeof payload.conversation_id === 'string' &&
    typeof payload.turn_id === 'string' &&
    typeof payload.channel_id === 'string' &&
    typeof payload.user_id === 'string' &&
    (event.type === 'StreamEnd' || typeof payload.chunk === 'string')
  );
}

export function connectConversationStream({
  baseUrl,
  token,
  conversationId,
  turnId,
  onChunk,
  onEnd,
  onOpen,
  onError,
  onClose,
}: ConversationStreamHandlers) {
  const path = normalizeApiPath('/api/v1/ws', { token });
  const socket = new WebSocket(toWebSocketUrl(baseUrl, path));

  socket.onopen = () => {
    socket.send(JSON.stringify({ action: 'subscribe', events: ['stream'] }));
    onOpen?.();
  };
  socket.onmessage = (message) => {
    let parsed: unknown;
    try {
      parsed = JSON.parse(String(message.data));
    } catch {
      return;
    }
    if (!isConversationStreamEvent(parsed)) return;
    if (parsed.payload.conversation_id !== conversationId || parsed.payload.turn_id !== turnId) {
      return;
    }
    if (parsed.type === 'StreamChunk') {
      onChunk(parsed.payload.chunk, parsed);
    } else {
      onEnd(parsed);
    }
  };
  socket.onerror = (event) => {
    onError?.(event);
  };
  socket.onclose = (event) => {
    onClose?.(event);
  };

  return socket;
}
