import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createAuthCoordinator } from './auth-session.ts';
import { ApiError, AuthExpiredError } from './errors.ts';

function jwt(expSeconds) {
  const encode = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');
  return `${encode({ alg: 'HS256' })}.${encode({ sub: 'u', exp: expSeconds })}.sig`;
}

const NOW = 1_800_000_000_000;
const FRESH = jwt(NOW / 1000 + 3600);
const STALE = jwt(NOW / 1000 + 5);

function setup({ access = FRESH, refresh = 'r1', stored = null, server } = {}) {
  const state = { baseUrl: 'http://alia.local', accessToken: access, refreshToken: refresh };
  const calls = [];
  const events = { applied: [], expired: 0 };
  const transport = async (baseUrl, path, options = {}) => {
    calls.push({ baseUrl, path, method: options.method ?? 'GET', token: options.token, body: options.body });
    return server(path, options, calls.length);
  };
  const auth = createAuthCoordinator({ transport, now: () => NOW });
  const detach = auth.attach({
    getCredentials: () => ({ ...state }),
    applyTokens: (tokens) => {
      events.applied.push(tokens);
      state.accessToken = tokens.accessToken;
      state.refreshToken = tokens.refreshToken;
    },
    readStoredTokens: async () => stored,
    onSessionExpired: () => {
      events.expired += 1;
      state.accessToken = null;
      state.refreshToken = null;
    },
  });
  return { auth, state, calls, events, detach };
}

const refreshed = { access_token: 'A2', refresh_token: 'r2' };

test('concurrent 401s share one refresh and retry with the rotated token', async () => {
  const { auth, calls, events, state } = setup({
    server: (path, options) => {
      if (path === '/api/v1/auth/refresh') {
        assert.deepEqual(options.body, { refresh_token: 'r1' });
        return refreshed;
      }
      if (options.token === FRESH) throw new ApiError(401, 'expired');
      return { path, token: options.token };
    },
  });
  const results = await Promise.all([
    auth.authorizedRequest('/api/v1/skills'),
    auth.authorizedRequest('/api/v1/tools'),
    auth.authorizedRequest('/api/v1/sensors'),
  ]);
  assert.deepEqual(
    results.map((result) => result.token),
    ['A2', 'A2', 'A2']
  );
  assert.equal(calls.filter((call) => call.path === '/api/v1/auth/refresh').length, 1);
  assert.deepEqual(events.applied, [{ accessToken: 'A2', refreshToken: 'r2' }]);
  assert.equal(events.expired, 0);
  assert.equal(state.refreshToken, 'r2');
});

test('rejected refresh clears the session exactly once and surfaces AuthExpiredError', async () => {
  const { auth, events, state } = setup({
    server: (path) => {
      if (path === '/api/v1/auth/refresh') throw new ApiError(401, 'invalid refresh token');
      throw new ApiError(401, 'expired');
    },
  });
  const outcomes = await Promise.allSettled([
    auth.authorizedRequest('/api/v1/a'),
    auth.authorizedRequest('/api/v1/b'),
  ]);
  for (const outcome of outcomes) {
    assert.equal(outcome.status, 'rejected');
    assert.ok(outcome.reason instanceof AuthExpiredError);
  }
  assert.equal(events.expired, 1);
  assert.equal(state.accessToken, null);
});

test('a pair rotated by another tab is adopted instead of signing out', async () => {
  const { auth, events } = setup({
    stored: { accessToken: 'A-other', refreshToken: 'r-other' },
    server: (path, options) => {
      if (path === '/api/v1/auth/refresh') throw new ApiError(401, 'already used');
      if (options.token === FRESH) throw new ApiError(401, 'expired');
      return { token: options.token };
    },
  });
  const result = await auth.authorizedRequest('/api/v1/me');
  assert.equal(result.token, 'A-other');
  assert.equal(events.expired, 0);
  assert.deepEqual(events.applied, [{ accessToken: 'A-other', refreshToken: 'r-other' }]);
});

test('network failure during refresh keeps credentials', async () => {
  const { auth, events, state } = setup({
    server: (path) => {
      if (path === '/api/v1/auth/refresh') throw new TypeError('Network request failed');
      throw new ApiError(401, 'expired');
    },
  });
  await assert.rejects(auth.authorizedRequest('/api/v1/x'), TypeError);
  assert.equal(events.expired, 0);
  assert.equal(state.refreshToken, 'r1');
});

test('a token close to expiry is refreshed before the request is sent', async () => {
  const { auth, calls } = setup({
    access: STALE,
    server: (path, options) => (path === '/api/v1/auth/refresh' ? refreshed : { token: options.token }),
  });
  const result = await auth.authorizedRequest('/api/v1/x');
  assert.equal(result.token, 'A2');
  assert.deepEqual(
    calls.map((call) => call.path),
    ['/api/v1/auth/refresh', '/api/v1/x']
  );
});

test('a second 401 after a successful refresh ends the session', async () => {
  const { auth, events } = setup({
    server: (path) => {
      if (path === '/api/v1/auth/refresh') return refreshed;
      throw new ApiError(401, 'still rejected');
    },
  });
  await assert.rejects(auth.authorizedRequest('/api/v1/x'), AuthExpiredError);
  assert.equal(events.expired, 1);
});

test('non-401 errors pass through without refreshing', async () => {
  const { auth, calls } = setup({
    server: () => {
      throw new ApiError(403, 'forbidden');
    },
  });
  await assert.rejects(auth.authorizedRequest('/api/v1/x'), (error) => error.status === 403);
  assert.equal(calls.length, 1);
});

test('a refresh that completes after sign-out does not resurrect the session', async () => {
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const { auth, detach, events } = setup({
    server: async (path) => {
      if (path === '/api/v1/auth/refresh') {
        await gate;
        return refreshed;
      }
      throw new ApiError(401, 'expired');
    },
  });
  const pending = auth.authorizedRequest('/api/v1/x');
  await new Promise((resolve) => setImmediate(resolve));
  detach();
  release();
  await assert.rejects(pending, AuthExpiredError);
  assert.deepEqual(events.applied, []);
});
