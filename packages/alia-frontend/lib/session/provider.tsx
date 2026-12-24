import { isLocale, type Locale } from '@/lib/i18n';
import { apiRequest } from '@/lib/api/client';
import { ApiError, type AuthResponse } from '@/lib/api/types';
import { deleteStoredValue, getStoredValue, setStoredValue } from '@/lib/session/storage';
import { router, type Href } from 'expo-router';
import * as React from 'react';
import { Platform } from 'react-native';
import { mutate } from 'swr';

const SESSION_KEY = 'alia.session.v1';

export type SessionUser = {
  id: string;
  email: string;
  name: string;
  role: string;
  status: string;
};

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
  setServerBaseUrl: (baseUrl: string | null) => Promise<void>;
  setAuth: (auth: {
    accessToken: string;
    refreshToken: string;
    user: SessionUser;
  }) => Promise<void>;
  setLocale: (locale: Locale) => Promise<void>;
  clearAuth: () => Promise<void>;
  authGeneration: number;
  refreshAccessToken: (
    failedAccessToken: string,
    requestBaseUrl: string | null,
    requestAuthGeneration: number
  ) => Promise<string>;
  expireAuth: (expected: AuthExpirationGuard) => Promise<void>;
  resetConnection: () => Promise<void>;
};

type RefreshResponse = Pick<AuthResponse, 'access_token' | 'refresh_token'>;

type AuthExpirationGuard = {
  baseUrl: string | null;
  authGeneration: number;
  accessToken?: string | null;
  refreshToken?: string | null;
};

type RefreshFlight = {
  baseUrl: string | null;
  refreshToken: string;
  authGeneration: number;
  promise: Promise<string>;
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

export function SessionProvider({ children }: { children: React.ReactNode }) {
  const [session, setSession] = React.useState<PersistedSession>(defaultSession);
  const [hydrated, setHydrated] = React.useState(false);
  const sessionRef = React.useRef<PersistedSession>(defaultSession);
  const authGenerationRef = React.useRef(0);
  const refreshFlightRef = React.useRef<RefreshFlight | null>(null);

  React.useEffect(() => {
    let cancelled = false;
    getStoredValue(SESSION_KEY)
      .then((raw) => {
        if (cancelled) return;
        if (!raw) {
          setSession(defaultSession);
          return;
        }
        const parsed = JSON.parse(raw) as Partial<PersistedSession>;
        const restored = {
          baseUrl: normalizeBaseUrl(parsed.baseUrl ?? defaultSession.baseUrl),
          accessToken: parsed.accessToken ?? null,
          refreshToken: parsed.refreshToken ?? null,
          user: parsed.user ?? null,
          locale: isLocale(parsed.locale) ? parsed.locale : 'en',
        };
        sessionRef.current = restored;
        setSession(restored);
      })
      .catch(() => {
        sessionRef.current = defaultSession;
        setSession(defaultSession);
      })
      .finally(() => {
        if (!cancelled) setHydrated(true);
      });

    return () => {
      cancelled = true;
    };
  }, []);

  const persist = React.useCallback(async (next: PersistedSession) => {
    sessionRef.current = next;
    setSession(next);
    await setStoredValue(SESSION_KEY, JSON.stringify(next));
    await mutate(() => true, undefined, { revalidate: false });
  }, []);

  const expireAuth = React.useCallback(
    async (expected: AuthExpirationGuard) => {
      const current = sessionRef.current;
      const currentBaseUrl = current.baseUrl ?? (Platform.OS === 'web' ? '' : null);
      if (
        currentBaseUrl !== expected.baseUrl ||
        authGenerationRef.current !== expected.authGeneration ||
        ('accessToken' in expected && current.accessToken !== expected.accessToken) ||
        ('refreshToken' in expected && current.refreshToken !== expected.refreshToken)
      ) {
        return;
      }
      const expiredSession: PersistedSession = {
        ...current,
        accessToken: null,
        refreshToken: null,
        user: null,
      };
      authGenerationRef.current += 1;
      try {
        await persist(expiredSession);
      } finally {
        if (sessionRef.current === expiredSession) {
          router.replace('/login' as Href);
        }
      }
    },
    [persist]
  );

  const refreshAccessToken = React.useCallback(
    async (
      failedAccessToken: string,
      requestBaseUrl: string | null,
      requestAuthGeneration: number
    ) => {
      const current = sessionRef.current;
      const currentBaseUrl = current.baseUrl ?? (Platform.OS === 'web' ? '' : null);
      if (
        currentBaseUrl !== requestBaseUrl ||
        authGenerationRef.current !== requestAuthGeneration
      ) {
        throw new ApiError(401, 'The server changed while the session was being refreshed.', null);
      }
      if (current.accessToken && current.accessToken !== failedAccessToken) {
        return current.accessToken;
      }

      const refreshToken = current.refreshToken;
      if (!refreshToken) {
        await expireAuth({
          baseUrl: requestBaseUrl,
          authGeneration: requestAuthGeneration,
          accessToken: failedAccessToken,
          refreshToken,
        });
        throw new ApiError(401, 'The session has expired. Please sign in again.', null);
      }
      const currentFlight = refreshFlightRef.current;
      if (
        currentFlight?.baseUrl === requestBaseUrl &&
        currentFlight.refreshToken === refreshToken &&
        currentFlight.authGeneration === requestAuthGeneration
      ) {
        return currentFlight.promise;
      }

      const promise = (async () => {
        let refreshAccepted = false;
        let expirationGuard: AuthExpirationGuard = {
          baseUrl: requestBaseUrl,
          authGeneration: requestAuthGeneration,
          accessToken: failedAccessToken,
          refreshToken,
        };
        try {
          const response = await apiRequest<RefreshResponse>(
            requestBaseUrl,
            '/api/v1/auth/refresh',
            {
              method: 'POST',
              body: { refresh_token: refreshToken },
            }
          );
          if (!response.access_token || !response.refresh_token) {
            throw new ApiError(500, 'The refresh response did not include both tokens.', null);
          }
          const latest = sessionRef.current;
          const latestBaseUrl = latest.baseUrl ?? (Platform.OS === 'web' ? '' : null);
          if (
            latestBaseUrl !== requestBaseUrl ||
            authGenerationRef.current !== requestAuthGeneration
          ) {
            throw new ApiError(
              401,
              'The server changed while the session was being refreshed.',
              null
            );
          }
          if (latest.refreshToken !== refreshToken) {
            throw new ApiError(401, 'The session changed while it was being refreshed.', null);
          }
          const refreshedSession: PersistedSession = {
            ...latest,
            accessToken: response.access_token,
            refreshToken: response.refresh_token,
          };
          expirationGuard = {
            baseUrl: requestBaseUrl,
            authGeneration: requestAuthGeneration,
            accessToken: response.access_token,
            refreshToken: response.refresh_token,
          };
          refreshAccepted = true;
          await persist(refreshedSession);
          if (sessionRef.current !== refreshedSession) {
            throw new ApiError(401, 'The session changed while it was being refreshed.', null);
          }
          return response.access_token;
        } catch (error) {
          if (refreshAccepted || (error instanceof ApiError && error.status === 401)) {
            await expireAuth(expirationGuard);
          }
          throw error;
        }
      })();
      const flight: RefreshFlight = {
        baseUrl: requestBaseUrl,
        refreshToken,
        authGeneration: requestAuthGeneration,
        promise,
      };
      refreshFlightRef.current = flight;

      try {
        return await promise;
      } finally {
        if (refreshFlightRef.current === flight) {
          refreshFlightRef.current = null;
        }
      }
    },
    [expireAuth, persist]
  );

  const value = React.useMemo<SessionContextValue>(
    () => ({
      ...session,
      hydrated,
      effectiveBaseUrl: session.baseUrl ?? (Platform.OS === 'web' ? '' : null),
      authGeneration: authGenerationRef.current,
      setServerBaseUrl: async (baseUrl) => {
        authGenerationRef.current += 1;
        await persist({
          ...sessionRef.current,
          baseUrl: normalizeBaseUrl(baseUrl),
          accessToken: null,
          refreshToken: null,
          user: null,
        });
      },
      setAuth: async (auth) => {
        authGenerationRef.current += 1;
        await persist({
          ...sessionRef.current,
          accessToken: auth.accessToken,
          refreshToken: auth.refreshToken,
          user: auth.user,
        });
      },
      setLocale: async (locale) => {
        await persist({ ...sessionRef.current, locale });
      },
      clearAuth: async () => {
        authGenerationRef.current += 1;
        await persist({
          ...sessionRef.current,
          accessToken: null,
          refreshToken: null,
          user: null,
        });
      },
      refreshAccessToken,
      expireAuth,
      resetConnection: async () => {
        authGenerationRef.current += 1;
        const next = { ...defaultSession, locale: sessionRef.current.locale };
        sessionRef.current = next;
        setSession(next);
        await deleteStoredValue(SESSION_KEY);
        await mutate(() => true, undefined, { revalidate: false });
      },
    }),
    [expireAuth, hydrated, persist, refreshAccessToken, session]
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
