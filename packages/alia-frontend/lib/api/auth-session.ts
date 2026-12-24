// Token lifecycle for authenticated requests (runtime-neutral, testable with node:test).
//
// The server rotates refresh tokens: a successful POST /api/v1/auth/refresh revokes
// the token it consumed. Every caller therefore shares one in-flight refresh per
// refresh token, and a rejected refresh first checks durable storage in case another
// tab already rotated the pair before the session is declared expired.
import { apiRequest, type RequestOptions, type Transport } from './client.ts';
import { ApiError, AuthExpiredError } from './errors.ts';
import { jwtExpiresAt } from './jwt.ts';

export type TokenPair = { accessToken: string; refreshToken: string };

export type Credentials = {
  baseUrl: string | null;
  accessToken: string | null;
  refreshToken: string | null;
};

export type AuthBridge = {
  /** The latest in-memory credentials. Must reflect applyTokens immediately. */
  getCredentials(): Credentials;
  /** Persist a rotated pair without discarding cached data. */
  applyTokens(tokens: TokenPair): Promise<void> | void;
  /** Pair currently held in durable storage for the same server, if any. */
  readStoredTokens?(): Promise<TokenPair | null>;
  /** Clear credentials after the server definitively rejected the session. */
  onSessionExpired(): Promise<void> | void;
};

type RefreshResponse = { access_token: string; refresh_token: string };

export type AuthCoordinatorOptions = {
  transport?: Transport;
  now?: () => number;
  /** Refresh before sending when the access token expires within this window. */
  refreshLeewayMs?: number;
};

// Statuses that mean "this refresh token will never work", as opposed to network or server faults.
const DEFINITIVE_REFRESH_REJECTIONS = new Set([400, 401, 403, 404, 422]);

export function createAuthCoordinator({
  transport = apiRequest,
  now = () => Date.now(),
  refreshLeewayMs = 30_000,
}: AuthCoordinatorOptions = {}) {
  let bridge: AuthBridge | null = null;
  let inflight: { refreshToken: string; promise: Promise<string> } | null = null;
  let expiring: Promise<void> | null = null;

  function requireBridge(): AuthBridge {
    if (!bridge) throw new AuthExpiredError('No active session.');
    return bridge;
  }

  async function expire(target: AuthBridge): Promise<never> {
    expiring ??= Promise.resolve(target.onSessionExpired()).finally(() => {
      expiring = null;
    });
    await expiring;
    throw new AuthExpiredError();
  }

  async function runRefresh(target: AuthBridge, credentials: Credentials): Promise<string> {
    const used = credentials.refreshToken!;
    try {
      const response = await transport<RefreshResponse>(credentials.baseUrl, '/api/v1/auth/refresh', {
        method: 'POST',
        body: { refresh_token: used },
      });
      const tokens = { accessToken: response.access_token, refreshToken: response.refresh_token };
      // A sign-out or server switch during the request makes this result irrelevant.
      if (bridge !== target) throw new AuthExpiredError('The session changed while refreshing.');
      const current = target.getCredentials();
      if (current.refreshToken !== used) {
        // Another tab or sign-in replaced the pair meanwhile; keep the newer one.
        if (current.accessToken) return current.accessToken;
        throw new AuthExpiredError('The session changed while refreshing.');
      }
      await target.applyTokens(tokens);
      return tokens.accessToken;
    } catch (error) {
      if (error instanceof AuthExpiredError) throw error;
      if (!(error instanceof ApiError) || !DEFINITIVE_REFRESH_REJECTIONS.has(error.status)) {
        // Network or server failure: keep credentials so a later attempt can succeed.
        throw error;
      }
      const stored = await target.readStoredTokens?.().catch(() => null);
      if (stored && stored.refreshToken !== used && bridge === target) {
        await target.applyTokens(stored);
        return stored.accessToken;
      }
      return expire(target);
    }
  }

  /**
   * Obtain a new access token. `rejectedAccessToken` is the token a request just
   * failed with; if another caller already replaced it, the replacement is reused.
   */
  async function refreshAccessToken(rejectedAccessToken?: string | null): Promise<string> {
    const target = requireBridge();
    const credentials = target.getCredentials();
    if (
      rejectedAccessToken &&
      credentials.accessToken &&
      credentials.accessToken !== rejectedAccessToken
    ) {
      return credentials.accessToken;
    }
    if (!credentials.refreshToken) return expire(target);
    if (inflight?.refreshToken !== credentials.refreshToken) {
      const refreshToken = credentials.refreshToken;
      const promise = runRefresh(target, credentials).finally(() => {
        if (inflight?.promise === promise) inflight = null;
      });
      inflight = { refreshToken, promise };
    }
    return inflight.promise;
  }

  /** Current access token, refreshed first when it is missing or about to expire. */
  async function ensureFreshAccessToken(): Promise<string> {
    const target = requireBridge();
    const { accessToken } = target.getCredentials();
    if (!accessToken) return refreshAccessToken();
    const expiresAt = jwtExpiresAt(accessToken);
    if (expiresAt !== null && expiresAt - now() <= refreshLeewayMs) {
      return refreshAccessToken(accessToken);
    }
    return accessToken;
  }

  /**
   * Send an authenticated request. A 401 triggers one shared refresh and a single
   * retry: the server rejects the bearer token before handling the request, so the
   * retry does not repeat an effect. A second 401 ends the session.
   */
  async function authorizedRequest<T>(
    path: string,
    options: Omit<RequestOptions, 'token'> = {}
  ): Promise<T> {
    const target = requireBridge();
    const token = await ensureFreshAccessToken();
    const { baseUrl } = target.getCredentials();
    try {
      return await transport<T>(baseUrl, path, { ...options, token });
    } catch (error) {
      if (!(error instanceof ApiError) || error.status !== 401) throw error;
    }
    const retryToken = await refreshAccessToken(token);
    try {
      return await transport<T>(target.getCredentials().baseUrl, path, {
        ...options,
        token: retryToken,
      });
    } catch (error) {
      if (error instanceof ApiError && error.status === 401 && bridge === target) {
        return expire(target);
      }
      throw error;
    }
  }

  return {
    /** Install the session owner; returns a disposer that only removes this bridge. */
    attach(next: AuthBridge) {
      bridge = next;
      inflight = null;
      return () => {
        if (bridge === next) {
          bridge = null;
          inflight = null;
        }
      };
    },
    authorizedRequest,
    refreshAccessToken,
    ensureFreshAccessToken,
  };
}

export type AuthCoordinator = ReturnType<typeof createAuthCoordinator>;

/** App-wide coordinator; SessionProvider attaches the bridge. */
export const authSession = createAuthCoordinator();
