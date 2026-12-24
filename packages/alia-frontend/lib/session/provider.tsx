import { apiRequest } from '@/lib/api/client';
import { authSession, type TokenPair } from '@/lib/api/auth-session';
import type { UserInfo } from '@/lib/api/types';
import { isLocale, type Locale } from '@/lib/i18n';
import { deleteStoredValue, getStoredValue, setStoredValue } from '@/lib/session/storage';
import * as React from 'react';
import { Platform } from 'react-native';
import { mutate } from 'swr';

const SESSION_KEY = 'alia.session.v1';
const LOGOUT_TIMEOUT_MS = 3_000;

export type SessionUser = UserInfo;

/** Why the user is on the sign-in screen; in-memory only. */
export type SignOutReason = 'expired' | 'signed_out';

type PersistedSession = {
  baseUrl: string | null;
  accessToken: string | null;
  refreshToken: string | null;
  user: SessionUser | null;
  locale: Locale;
};

type SessionContextValue = PersistedSession & {
  hydrated: boolean;
  effectiveBaseUrl: string | null;
  signOutReason: SignOutReason | null;
  setServerBaseUrl: (baseUrl: string | null) => Promise<void>;
  setAuth: (auth: { accessToken: string; refreshToken: string; user: SessionUser }) => Promise<void>;
  setLocale: (locale: Locale) => Promise<void>;
  /** Revoke the refresh token on the server (best effort), then clear local credentials. */
  signOut: () => Promise<void>;
  clearAuth: (reason?: SignOutReason) => Promise<void>;
  resetConnection: () => Promise<void>;
};

const defaultSession: PersistedSession = {
  baseUrl: Platform.OS === 'web' ? '' : null,
  accessToken: null,
  refreshToken: null,
  user: null,
  locale: 'en',
};

const SessionContext = React.createContext<SessionContextValue | null>(null);

function normalizeBaseUrl(input: string | null) {
  const value = input?.trim();
  if (!value) {
    return Platform.OS === 'web' ? '' : null;
  }
  return value.replace(/\/+$/, '');
}

function parseStored(raw: string | null): PersistedSession {
  if (!raw) return defaultSession;
  const parsed = JSON.parse(raw) as Partial<PersistedSession>;
  return {
    baseUrl: normalizeBaseUrl(parsed.baseUrl ?? defaultSession.baseUrl),
    accessToken: parsed.accessToken ?? null,
    refreshToken: parsed.refreshToken ?? null,
    user: parsed.user ?? null,
    locale: isLocale(parsed.locale) ? parsed.locale : 'en',
  };
}

function effectiveBaseUrlOf(session: PersistedSession) {
  return session.baseUrl ?? (Platform.OS === 'web' ? '' : null);
}

/** Drop every cached response, e.g. when the account or server changes. */
function clearDataCache() {
  return mutate(() => true, undefined, { revalidate: false });
}

export function SessionProvider({ children }: { children: React.ReactNode }) {
  const [session, setSession] = React.useState<PersistedSession>(defaultSession);
  const [hydrated, setHydrated] = React.useState(false);
  const [signOutReason, setSignOutReason] = React.useState<SignOutReason | null>(null);
  // The auth coordinator reads credentials synchronously between renders.
  const sessionRef = React.useRef<PersistedSession>(defaultSession);

  const commit = React.useCallback((next: PersistedSession) => {
    sessionRef.current = next;
    setSession(next);
  }, []);

  React.useEffect(() => {
    let cancelled = false;
    getStoredValue(SESSION_KEY)
      .then((raw) => {
        if (!cancelled) commit(parseStored(raw));
      })
      .catch(() => {
        if (!cancelled) commit(defaultSession);
      })
      .finally(() => {
        if (!cancelled) setHydrated(true);
      });

    return () => {
      cancelled = true;
    };
  }, [commit]);

  const persist = React.useCallback(
    async (next: PersistedSession, { resetCache = true } = {}) => {
      commit(next);
      await setStoredValue(SESSION_KEY, JSON.stringify(next));
      if (resetCache) await clearDataCache();
    },
    [commit]
  );

  const clearAuth = React.useCallback(
    async (reason: SignOutReason = 'signed_out') => {
      setSignOutReason(reason);
      await persist({ ...sessionRef.current, accessToken: null, refreshToken: null, user: null });
    },
    [persist]
  );

  // Token refresh bridge: rotated tokens keep cached data; a rejected session clears it.
  React.useEffect(() => {
    return authSession.attach({
      getCredentials: () => ({
        baseUrl: effectiveBaseUrlOf(sessionRef.current),
        accessToken: sessionRef.current.accessToken,
        refreshToken: sessionRef.current.refreshToken,
      }),
      applyTokens: (tokens: TokenPair) =>
        persist(
          { ...sessionRef.current, accessToken: tokens.accessToken, refreshToken: tokens.refreshToken },
          { resetCache: false }
        ),
      readStoredTokens: async () => {
        const stored = parseStored(await getStoredValue(SESSION_KEY));
        if (
          !stored.accessToken ||
          !stored.refreshToken ||
          stored.baseUrl !== sessionRef.current.baseUrl
        ) {
          return null;
        }
        return { accessToken: stored.accessToken, refreshToken: stored.refreshToken };
      },
      onSessionExpired: () => clearAuth('expired'),
    });
  }, [clearAuth, persist]);

  // Web: follow sign-in, sign-out and token rotation performed in other tabs.
  React.useEffect(() => {
    if (Platform.OS !== 'web' || typeof globalThis.addEventListener !== 'function') return;
    const onStorage = (event: StorageEvent) => {
      if (event.key !== null && event.key !== SESSION_KEY) return;
      let next: PersistedSession;
      try {
        next = parseStored(event.newValue);
      } catch {
        return;
      }
      const previous = sessionRef.current;
      commit(next);
      if (previous.user?.id !== next.user?.id || previous.baseUrl !== next.baseUrl) {
        if (!next.accessToken) setSignOutReason('signed_out');
        void clearDataCache();
      }
    };
    globalThis.addEventListener('storage', onStorage as EventListener);
    return () => globalThis.removeEventListener('storage', onStorage as EventListener);
  }, [commit]);

  const value = React.useMemo<SessionContextValue>(
    () => ({
      ...session,
      hydrated,
      signOutReason,
      effectiveBaseUrl: effectiveBaseUrlOf(session),
      setServerBaseUrl: async (baseUrl) => {
        await persist({
          ...sessionRef.current,
          baseUrl: normalizeBaseUrl(baseUrl),
          accessToken: null,
          refreshToken: null,
          user: null,
        });
      },
      setAuth: async (auth) => {
        setSignOutReason(null);
        await persist({
          ...sessionRef.current,
          accessToken: auth.accessToken,
          refreshToken: auth.refreshToken,
          user: auth.user,
        });
      },
      setLocale: async (locale) => {
        await persist({ ...sessionRef.current, locale }, { resetCache: false });
      },
      signOut: async () => {
        const { refreshToken } = sessionRef.current;
        const baseUrl = effectiveBaseUrlOf(sessionRef.current);
        if (refreshToken && baseUrl !== null) {
          const controller = typeof AbortController === 'function' ? new AbortController() : null;
          const timer = setTimeout(() => controller?.abort(), LOGOUT_TIMEOUT_MS);
          try {
            await apiRequest(baseUrl, '/api/v1/auth/logout', {
              method: 'POST',
              body: { refresh_token: refreshToken },
              signal: controller?.signal,
            });
          } catch {
            // Local sign-out proceeds even when the server is unreachable.
          } finally {
            clearTimeout(timer);
          }
        }
        await clearAuth('signed_out');
      },
      clearAuth,
      resetConnection: async () => {
        const next = { ...defaultSession, locale: sessionRef.current.locale };
        commit(next);
        await deleteStoredValue(SESSION_KEY);
        await clearDataCache();
      },
    }),
    [clearAuth, commit, hydrated, persist, session, signOutReason]
  );

  return <SessionContext.Provider value={value}>{children}</SessionContext.Provider>;
}

export function useSession() {
  const ctx = React.useContext(SessionContext);
  if (!ctx) {
    throw new Error('useSession must be used inside SessionProvider');
  }
  return ctx;
}
