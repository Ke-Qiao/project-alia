import { authSession } from '@/lib/api/auth-session';
import { AuthExpiredError } from '@/lib/api/errors';
import {
  RealtimeClient,
  realtimeUrl,
  type EventTag,
  type RealtimeStatus,
  type ServerEventMessage,
} from '@/lib/realtime/client';
import { useSession } from '@/lib/session/provider';
import * as React from 'react';

export type { EventTag, RealtimeStatus, ServerEventMessage } from '@/lib/realtime/client';

type RealtimeContextValue = {
  client: RealtimeClient;
  /** False when the current account may not use the bus (see `unavailableReason`). */
  permitted: boolean;
  unavailableReason: 'no-session' | 'admin-only' | null;
};

const RealtimeContext = React.createContext<RealtimeContextValue | null>(null);

function browserLocation() {
  const location = (globalThis as { location?: { protocol?: string; host?: string } }).location;
  return location?.protocol && location.host
    ? { protocol: location.protocol, host: location.host }
    : null;
}

/**
 * One shared WebSocket for the signed-in session. It connects only while some
 * component subscribes, refreshes the access token before (re)connecting and
 * restarts when the server or account changes.
 *
 * The server currently exposes /api/v1/ws as an admin-only diagnostics bus, so
 * other accounts stay on polling until a user-scoped feed exists.
 */
export function RealtimeProvider({ children }: { children: React.ReactNode }) {
  const session = useSession();
  const sessionRef = React.useRef(session);
  sessionRef.current = session;

  const signedIn = session.hydrated && Boolean(session.accessToken && session.user);
  const isAdmin = session.user?.role === 'admin';
  const permitted = signedIn && isAdmin;

  const [client] = React.useState(
    () =>
      new RealtimeClient({
        resolveUrl: async () => {
          const current = sessionRef.current;
          if (!current.accessToken || current.user?.role !== 'admin') return null;
          let token: string;
          try {
            token = await authSession.ensureFreshAccessToken();
          } catch (error) {
            if (error instanceof AuthExpiredError) return null;
            throw error;
          }
          return realtimeUrl(sessionRef.current.effectiveBaseUrl, token, browserLocation());
        },
      })
  );

  // Restart on identity changes only; token rotation is picked up at the next reconnect.
  const identity = permitted ? `${session.effectiveBaseUrl}|${session.user?.id}` : null;
  React.useEffect(() => {
    if (identity) client.start();
    else client.stop();
  }, [client, identity]);

  React.useEffect(() => () => client.stop(), [client]);

  const value = React.useMemo<RealtimeContextValue>(
    () => ({
      client,
      permitted,
      unavailableReason: !signedIn ? 'no-session' : !isAdmin ? 'admin-only' : null,
    }),
    [client, isAdmin, permitted, signedIn]
  );

  return <RealtimeContext.Provider value={value}>{children}</RealtimeContext.Provider>;
}

function useRealtimeContext() {
  const ctx = React.useContext(RealtimeContext);
  if (!ctx) throw new Error('Realtime hooks must be used inside RealtimeProvider');
  return ctx;
}

export function useRealtimeStatus(): {
  status: RealtimeStatus;
  permitted: boolean;
  unavailableReason: RealtimeContextValue['unavailableReason'];
} {
  const { client, permitted, unavailableReason } = useRealtimeContext();
  const status = React.useSyncExternalStore(
    React.useCallback((notify) => client.onStatus(notify), [client]),
    () => client.status,
    () => client.status
  );
  return { status, permitted, unavailableReason };
}

/**
 * Subscribe to server events by tag, optionally narrowed to event types.
 * The handler may change between renders without resubscribing.
 */
export function useServerEvents(
  tags: readonly EventTag[],
  handler: (event: ServerEventMessage) => void,
  options: { types?: readonly string[]; enabled?: boolean } = {}
) {
  const { client, permitted } = useRealtimeContext();
  const handlerRef = React.useRef(handler);
  handlerRef.current = handler;
  const tagKey = [...new Set(tags)].sort().join(',');
  const typeKey = options.types ? [...options.types].sort().join(',') : '';
  const enabled = (options.enabled ?? true) && permitted;

  React.useEffect(() => {
    if (!enabled || !tagKey) return;
    const types = typeKey ? new Set(typeKey.split(',')) : null;
    return client.subscribe(tagKey.split(',') as EventTag[], (event) => {
      if (!types || types.has(event.type)) handlerRef.current(event);
    });
  }, [client, enabled, tagKey, typeKey]);
}

/**
 * Revalidate data when matching events arrive or after a reconnect (events may
 * have been missed). Calls are throttled so bursts cause at most one refetch per window.
 */
export function useRealtimeRevalidate(
  tags: readonly EventTag[],
  revalidate: () => unknown,
  options: { types?: readonly string[]; throttleMs?: number; enabled?: boolean } = {}
) {
  const { client, permitted } = useRealtimeContext();
  const revalidateRef = React.useRef(revalidate);
  revalidateRef.current = revalidate;
  const throttleMs = options.throttleMs ?? 1_000;
  const state = React.useRef<{ last: number; timer: ReturnType<typeof setTimeout> | null }>({
    last: 0,
    timer: null,
  });

  const trigger = React.useCallback(() => {
    const current = state.current;
    if (current.timer) return;
    const wait = Math.max(0, current.last + throttleMs - Date.now());
    current.timer = setTimeout(() => {
      current.timer = null;
      current.last = Date.now();
      void revalidateRef.current();
    }, wait);
  }, [throttleMs]);

  React.useEffect(
    () => () => {
      if (state.current.timer) clearTimeout(state.current.timer);
      state.current.timer = null;
    },
    []
  );

  const enabled = (options.enabled ?? true) && permitted;
  useServerEvents(tags, trigger, { types: options.types, enabled });
  React.useEffect(() => (enabled ? client.onResync(trigger) : undefined), [client, enabled, trigger]);
}
