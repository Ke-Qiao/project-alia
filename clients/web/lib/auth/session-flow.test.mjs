// Run with Node 24 (type stripping): pnpm --dir clients/web test
// Exercises the real session store, token refresher and auth fetch against the mock host.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { ApiError, describeApiError, isRetryableError, toApiError } from '../api-error.ts';
import { mockDataset } from '../mock/dataset.ts';
import { createMockHost } from '../mock/host.ts';
import { createSessionStore, SESSION_STORAGE_KEY } from './session-store.ts';
import { createAuthFetch, createTokenRefresher } from './token-refresh.ts';
import { signOut } from './sign-out.ts';

const ORIGIN = 'http://alia.test';
const [admin] = mockDataset.accounts;
const rUnreachable = /无法连接/;
const rNotAlia = /无法识别的响应/;
const rForbidden = /没有权限/;

function memoryStorage() {
  const map = new Map();
  return {
    getItem: key => map.get(key) ?? null,
    setItem(key, value) {
      map.set(key, value);
    },
    removeItem(key) {
      map.delete(key);
    }
  };
}

async function api(fetchImpl, method, path, { body, token } = {}) {
  const headers = new Headers();
  if (body) headers.set('Content-Type', 'application/json');
  if (token) headers.set('Authorization', `Bearer ${token}`);
  let response;
  try {
    response = await fetchImpl(ORIGIN + path, { method, headers, body: body && JSON.stringify(body) });
  } catch (error) {
    throw toApiError(error, undefined);
  }
  const payload = await response.json();
  if (!response.ok) throw toApiError(payload, response);
  return payload;
}

/** One "browser tab": its own refresher, sharing `storage` and the server with other tabs. */
function createTab(host, storage, runExclusive) {
  const store = createSessionStore(() => storage);
  const calls = { refresh: 0 };

  const refreshAccessToken = createTokenRefresher(store, (refreshToken) => {
    calls.refresh += 1;
    return api(host.fetch, 'POST', '/api/v1/auth/refresh', { body: { refresh_token: refreshToken } });
  }, runExclusive);
  const authFetch = createAuthFetch(refreshAccessToken, store, host.fetch);

  return {
    store,
    calls,
    async signIn(email = admin.user.email, password = admin.password) {
      const data = await api(authFetch, 'POST', '/api/v1/auth/login', { body: { email, password } });
      store.set({ accessToken: data.access_token, refreshToken: data.refresh_token, user: data.user });
    },
    me: () => api(authFetch, 'GET', '/api/v1/users/me', { token: store.get()?.accessToken }),
    signOut: () => signOut(store, refreshToken => api(authFetch, 'POST', '/api/v1/auth/logout', { body: { refresh_token: refreshToken } }))
  };
}

function setup() {
  const host = createMockHost(mockDataset, { origin: ORIGIN });
  return { host, tab: createTab(host, memoryStorage()) };
}

test('wrong password is a 401 on sign-in and does not touch the session or try to refresh', async () => {
  const { tab } = setup();
  await assert.rejects(tab.signIn(admin.user.email, 'wrong-password'), error => error instanceof ApiError && error.status === 401 && error.reason === 'invalid_credentials');
  assert.equal(tab.store.get(), null);
  assert.equal(tab.calls.refresh, 0);
  assert.equal(tab.store.getSignOutReason(), null);
});

test('a disabled account cannot sign in', async () => {
  const { tab } = setup();
  const disabled = mockDataset.accounts.find(account => account.user.status === 'disabled');
  await assert.rejects(tab.signIn(disabled.user.email, disabled.password), error => error.status === 401 && error.reason === 'invalid_credentials');
});

test('expired access token: concurrent requests share one refresh and all succeed', async () => {
  const { host, tab } = setup();
  await tab.signIn();
  const before = tab.store.get();
  host.controls.expireAccessTokens();

  const results = await Promise.all([tab.me(), tab.me(), tab.me()]);

  assert.deepEqual(results.map(user => user.email), [admin.user.email, admin.user.email, admin.user.email]);
  assert.equal(tab.calls.refresh, 1);
  assert.notEqual(tab.store.get().refreshToken, before.refreshToken);
});

test('revoked session: the request fails with 401 and the session ends as expired', async () => {
  const { host, tab } = setup();
  await tab.signIn();
  host.controls.revokeSessions();

  await assert.rejects(tab.me(), error => error instanceof ApiError && error.status === 401);
  assert.equal(tab.store.get(), null);
  assert.equal(tab.store.getSignOutReason(), 'expired');
});

test('server unreachable during refresh: the session is kept and the error is a network error', async () => {
  const host = createMockHost(mockDataset, { origin: ORIGIN });
  const tab = createTab(host, memoryStorage());
  await tab.signIn();
  host.controls.expireAccessTokens();
  // The data request still gets its 401; the refresh that follows cannot reach the server.
  const realFetch = host.fetch;
  host.fetch = (input, init) => {
    const url = typeof input === 'string' ? input : input.url;
    if (url.endsWith('/auth/refresh')) return Promise.reject(new TypeError('Failed to fetch'));
    return realFetch(input, init);
  };
  const storage = memoryStorage();
  storage.setItem(SESSION_STORAGE_KEY, JSON.stringify(tab.store.get()));
  const offlineTab = createTab(host, storage);

  await assert.rejects(offlineTab.me(), error => error instanceof ApiError && error.status === 0 && isRetryableError(error));
  assert.notEqual(offlineTab.store.get(), null);
});

test('sign-out after the server rotates tokens but before its response arrives cannot restore the session', { timeout: 5000 }, async () => {
  const host = createMockHost(mockDataset, { origin: ORIGIN });
  const rotated = Promise.withResolvers();
  const release = Promise.withResolvers();
  const realFetch = host.fetch;
  host.fetch = async (input, init) => {
    const response = await realFetch(input, init);
    const url = typeof input === 'string' ? input : input.url;
    if (url.endsWith('/auth/refresh')) {
      rotated.resolve();
      await release.promise;
    }
    return response;
  };
  const tab = createTab(host, memoryStorage());
  await tab.signIn();
  host.controls.expireAccessTokens();

  const pending = tab.me();
  const rejected = assert.rejects(pending, error => error.status === 401);
  await rotated.promise;
  await tab.signOut();
  assert.equal(tab.store.get(), null);
  release.resolve();
  await rejected;
  assert.equal(tab.calls.refresh, 1);
  assert.equal(tab.store.get(), null);
  assert.equal(tab.store.getSignOutReason(), 'manual');
});

test('two tabs refreshing the same token: neither is signed out', async () => {
  const host = createMockHost(mockDataset, { origin: ORIGIN });
  const storage = memoryStorage();
  // Stand-in for the Web Locks API: one refresh at a time across tabs.
  let queue = Promise.resolve();
  const runExclusive = (task) => {
    const result = queue.then(task);
    queue = result.catch(Boolean);
    return result;
  };
  const first = createTab(host, storage, runExclusive);
  const second = createTab(host, storage, runExclusive);
  await first.signIn();
  host.controls.expireAccessTokens();

  const users = await Promise.all([first.me(), second.me()]);

  assert.equal(users.length, 2);
  assert.equal(first.calls.refresh + second.calls.refresh, 1);
  assert.notEqual(second.store.get(), null);
});

test('corrupt stored session reads as signed out', () => {
  const storage = memoryStorage();
  const store = createSessionStore(() => storage);
  storage.setItem(SESSION_STORAGE_KEY, '{"accessToken":1}');
  assert.equal(store.get(), null);
  storage.setItem(SESSION_STORAGE_KEY, 'not json');
  assert.equal(store.get(), null);
});

test('errors are classified so that failures are not shown as empty data', () => {
  const network = toApiError(new TypeError('Failed to fetch'), undefined);
  assert.equal(network.status, 0);
  assert.match(describeApiError(network, ORIGIN), rUnreachable);

  const notAlia = toApiError(new SyntaxError('Unexpected token <'), { ok: true, status: 200, statusText: 'OK' });
  assert.match(describeApiError(notAlia, ORIGIN), rNotAlia);

  const forbidden = toApiError({ error: { code: 'AUTH_FORBIDDEN', message: 'insufficient permissions' } }, { ok: false, status: 403, statusText: 'Forbidden' });
  assert.equal(forbidden.code, 'AUTH_FORBIDDEN');
  assert.match(describeApiError(forbidden, ORIGIN), rForbidden);
  assert.equal(isRetryableError(forbidden), false);

  const html = toApiError('<html>Bad Gateway</html>', { ok: false, status: 502, statusText: 'Bad Gateway' });
  assert.equal(isRetryableError(html), true);
});

test('duplicate email uses its declared status, code and reason', async () => {
  const { host } = setup();
  await assert.rejects(
    api(host.fetch, 'POST', '/api/v1/auth/register', {
      body: { email: admin.user.email, name: 'Another account', password: 'another-password' }
    }),
    error => error instanceof ApiError && error.status === 409 && error.code === 'ALREADY_EXISTS' && error.reason === 'email_already_registered'
  );
});

test('sign-out immediately clears local state and revokes the captured refresh token', async () => {
  const { host, tab } = setup();
  await tab.signIn();
  const oldToken = tab.store.get().refreshToken;
  const pending = tab.signOut();
  assert.equal(tab.store.get(), null);
  assert.equal(tab.store.getSignOutReason(), 'manual');
  await pending;
  await assert.rejects(
    api(host.fetch, 'POST', '/api/v1/auth/refresh', { body: { refresh_token: oldToken } }),
    error => error.status === 401 && error.reason === 'refresh_token_invalid'
  );
});

test('unreachable logout does not prevent local sign-out', async () => {
  const { host, tab } = setup();
  await tab.signIn();
  host.controls.setOffline(true);
  const pending = tab.signOut();
  assert.equal(tab.store.get(), null);
  await pending;
  assert.equal(tab.store.getSignOutReason(), 'manual');
});

test('a late logout failure leaves a newly signed-in account untouched', async () => {
  const { tab } = setup();
  await tab.signIn();
  const previous = tab.store.get();
  const release = Promise.withResolvers();
  let sentToken;
  const pending = signOut(tab.store, (token) => {
    sentToken = token;
    assert.equal(tab.store.get(), null);
    return release.promise;
  });
  assert.equal(tab.store.get(), null);
  assert.equal(sentToken, previous.refreshToken);
  const member = mockDataset.accounts.find(account => account.user.role === 'user' && account.user.status === 'active');
  await tab.signIn(member.user.email, member.password);
  const next = tab.store.get();
  release.reject(new TypeError('Failed to fetch'));
  await pending;
  assert.deepEqual(tab.store.get(), next);
  assert.equal(tab.store.getSignOutReason(), null);
});

test('sign-out without a session never sends an empty token', async () => {
  const { tab } = setup();
  let calls = 0;
  await signOut(tab.store, () => {
    calls += 1;
    return Promise.resolve();
  });
  assert.equal(calls, 0);
  assert.equal(tab.store.get(), null);
});

test('refresh 503 preserves the session regardless of the error reason', async () => {
  const host = createMockHost(mockDataset, { origin: ORIGIN });
  const realFetch = host.fetch;
  host.fetch = (input, init) => {
    const url = typeof input === 'string' ? input : input.url;
    if (url.endsWith('/auth/refresh')) {
      return Promise.resolve(Response.json({ error: {
        code: 'SERVICE_UNAVAILABLE', reason: 'account_verification_unavailable', message: 'Account verification unavailable'
      } }, { status: 503 }));
    }
    return realFetch(input, init);
  };
  const tab = createTab(host, memoryStorage());
  await tab.signIn();
  const before = tab.store.get();
  host.controls.expireAccessTokens();
  await assert.rejects(tab.me(), error => error.status === 503 && error.reason === 'account_verification_unavailable');
  assert.deepEqual(tab.store.get(), before);
  assert.equal(tab.store.getSignOutReason(), null);
});

test('non-Alia and malformed errors cannot invent a field-level reason', () => {
  const response = { ok: false, status: 409, statusText: 'Conflict' };
  for (const payload of [null, 'proxy failure', { error: null }, { error: { code: 1, reason: {}, message: false } }]) {
    const error = toApiError(payload, response);
    assert.equal(error.status, 409);
    assert.equal(error.code, undefined);
    assert.equal(error.reason, undefined);
    assert.equal(describeApiError(error, ORIGIN), typeof payload === 'string' ? payload : 'Conflict');
  }
  const structured = toApiError({ error: {
    code: 'ALREADY_EXISTS', reason: 'email_already_registered', message: 'A different display message'
  } }, response);
  assert.equal(structured.reason, 'email_already_registered');
  assert.equal(describeApiError(structured, ORIGIN), 'A different display message');
});

test('web chat saves owned history and replays the same send exactly once after reload', async () => {
  let saved = null;
  const open = () => createMockHost(mockDataset, { origin: ORIGIN, persistence: { load: () => structuredClone(saved), save(state) { saved = structuredClone(state); } } });
  const host = open();
  const member = mockDataset.accounts[1];
  const { access_token: token } = await api(host.fetch, 'POST', '/api/v1/auth/login', { body: { email: member.user.email, password: member.password } });
  const { access_token: adminToken } = await api(host.fetch, 'POST', '/api/v1/auth/login', { body: { email: admin.user.email, password: admin.password } });
  const base = '/api/v1/conversations';
  const created = await api(host.fetch, 'POST', base, { token, body: { title: '阅读计划' } });
  const path = `${base}/${created.id}/messages`;
  const body = { parts: [{ type: 'text', text: '下次继续' }], request_id: crypto.randomUUID() };
  await assert.rejects(api(host.fetch, 'POST', path, { token: adminToken, body }), error => error.status === 403);
  const reply = await api(host.fetch, 'POST', path, { token, body });
  const reopened = open();
  const replay = await api(reopened.fetch, 'POST', path, { token, body });
  assert.equal(replay.id, reply.id);
  const messages = await api(reopened.fetch, 'GET', path, { token });
  assert.deepEqual(messages.map(item => item.role), ['user', 'assistant']);
  assert.equal(messages[0].request_id, body.request_id);
  assert.equal(messages[0].id, reply.source_event_id);
  assert.notEqual(messages[0].id, body.request_id);
  assert.deepEqual(messages[0].parts, body.parts);
  assert.deepEqual((await api(reopened.fetch, 'GET', base, { token })).map(item => item.id), [created.id]);
  await assert.rejects(api(reopened.fetch, 'POST', path, { token, body: { ...body, parts: [{ type: 'text', text: '另一条' }] } }), error => error.status === 409);
  await assert.rejects(api(reopened.fetch, 'POST', path, { token, body: { ...body, content: 'old' } }), error => error.status === 422);
  const media = `${base}/${created.id}/media`;
  const headers = { Authorization: `Bearer ${token}` };
  const upload = async (type, bytes, query = '') => {
    const response = await reopened.fetch(ORIGIN + media + query, {
      method: 'POST', headers: { ...headers, 'Content-Type': type }, body: bytes
    });
    assert.equal(response.status, 201);
    const receipt = await response.json();
    assert.equal(receipt.size, bytes.length);
    assert.equal(receipt.mime_type, type);
    return { type: 'media', media_id: receipt.media_id };
  };
  const pdf = await upload('application/pdf', '%PDF-synthetic');
  const only = { request_id: crypto.randomUUID(), parts: [pdf] };
  await api(reopened.fetch, 'POST', path, { token, body: only });
  const document = { type: 'document', media_id: pdf.media_id, mime_type: 'application/pdf', available: true, derived: false, start_page: null, end_page: null };
  assert.deepEqual((await api(reopened.fetch, 'GET', path, { token }))[2].parts, [document]);
  assert.equal(JSON.stringify(saved).includes('%PDF-synthetic'), false);
  const changed = { ...only, parts: [await upload('application/pdf', '%PDF-modified')] };
  await assert.rejects(api(reopened.fetch, 'POST', path, { token, body: changed }), error => error.status === 409);
  const scoped = { ...only, parts: [{ ...pdf, start_page: 1 }] };
  await assert.rejects(api(reopened.fetch, 'POST', path, { token, body: scoped }), error => error.status === 409);
  const audio = { ...await upload('audio/wav', 'RIFF-synthetic'), start_ms: 10, end_ms: 20 };
  const space = { type: 'text', text: '   ' };
  const selection = { request_id: crypto.randomUUID(), parts: [audio, space, ...scoped.parts, audio] };
  const selected = await api(reopened.fetch, 'POST', path, { token, body: selection });
  assert.equal((await api(reopened.fetch, 'POST', path, { token, body: selection })).id, selected.id);
  const sound = { type: 'audio', media_id: audio.media_id, mime_type: 'audio/wav', available: true, derived: true, start_ms: 10, end_ms: 20 };
  assert.deepEqual((await api(reopened.fetch, 'GET', path, { token }))[4].parts, [
    sound, space, { ...document, derived: true, start_page: 1 }, sound
  ]);
  assert.equal(JSON.stringify(saved).includes('RIFF-synthetic'), false);
  const interval = { ...selection, parts: [{ ...audio, end_ms: 21 }, space, ...scoped.parts, audio] };
  await assert.rejects(api(reopened.fetch, 'POST', path, { token, body: interval }), error => error.status === 409);
  const reordered = { ...selection, parts: [audio, ...scoped.parts, space, audio] };
  await assert.rejects(api(reopened.fetch, 'POST', path, { token, body: reordered }), error => error.status === 409);
  const unsupported = [{ ...await upload('audio/mpeg', 'MP3-synthetic'), start_ms: 1 }, { ...audio, end_ms: 10 }, { ...pdf, start_page: 0 }, { ...pdf, sheet: 'test' }, space];
  await Promise.all(unsupported.map(part => assert.rejects(
    api(reopened.fetch, 'POST', path, { token, body: { parts: [part], request_id: crypto.randomUUID() } }), error => error.status === 400
  )));
  await Promise.all([{ data: 'inline' }, { url: 'https://invalid.test' }, { role: 'tool' }, { mime_type: 'image/png' }].map(async extra => {
    await assert.rejects(api(reopened.fetch, 'POST', path, { token, body: { ...only, parts: [{ ...pdf, ...extra }] } }), error => error.status === 422);
  }));
  const original = ORIGIN + media + '/' + pdf.media_id;
  assert.equal((await reopened.fetch(original, { headers: { Authorization: `Bearer ${adminToken}` } })).status, 403);
  assert.equal(await (await reopened.fetch(original, { headers })).text(), '%PDF-synthetic');
  const preview = await upload('image/png', 'synthetic', '?preview_only=true');
  const denied = { request_id: crypto.randomUUID(), parts: [preview] };
  await assert.rejects(api(reopened.fetch, 'POST', path, { token, body: denied }), error => error.status === 403);
  assert.equal((await reopened.fetch(original, { method: 'DELETE', headers })).status, 204);
  assert.equal((await reopened.fetch(original, { headers })).status, 403);
  await assert.rejects(api(reopened.fetch, 'POST', path, { token, body: only }), error => error.status === 403);
  assert.deepEqual((await api(reopened.fetch, 'GET', path, { token }))[2].parts, [{ ...document, available: false }]);
  const another = await api(reopened.fetch, 'POST', base, { token, body: {} });
  await assert.rejects(api(reopened.fetch, 'POST', `${base}/${another.id}/messages`, { token, body: changed }), error => error.status === 403);
  const fresh = await api(reopened.fetch, 'POST', `${base}/${another.id}/messages`, { token, body });
  assert.notEqual(fresh.id, reply.id);
  await assert.rejects(api(reopened.fetch, 'POST', `${base}/c-52b9e1/messages`, { token: adminToken, body }), error => error.status === 400);
});

test('a delayed 401 must not replay a request as the next account in another tab', async () => {
  const host = createMockHost(mockDataset, { origin: ORIGIN });
  const storage = memoryStorage();
  const started = Promise.withResolvers();
  const release = Promise.withResolvers();
  let reads = 0;
  const first = createTab({
    async fetch(request, init) {
      const url = typeof request === 'string' ? request : request.url;
      if (url.endsWith('/users/me')) {
        reads += 1;
        if (reads === 1) {
          started.resolve();
          await release.promise;
          return Response.json({ error: { code: 'AUTH_INVALID_CREDENTIALS' } }, { status: 401 });
        }
      }
      return host.fetch(request, init);
    }
  }, storage);
  const second = createTab(host, storage);
  await first.signIn();
  const pending = first.me();
  await started.promise;
  const member = mockDataset.accounts[1];
  await second.signIn(member.user.email, member.password);
  release.resolve();
  await assert.rejects(pending, error => error.status === 401);
  assert.equal(reads, 1);
  assert.equal(first.store.get().user.id, member.user.id);
  assert.equal((await second.me()).id, member.user.id);
});

test('a bearer refresh preserves the binary upload, and expiry prevents both preview and replay', async () => {
  let now = Date.now();
  const host = createMockHost(mockDataset, { origin: ORIGIN, now: () => now });
  const tab = createTab(host, memoryStorage());
  await tab.signIn();
  const token = tab.store.get().accessToken;
  const base = '/api/v1/conversations';
  const created = await api(host.fetch, 'POST', base, { token, body: {} });
  const media = `${ORIGIN}${base}/${created.id}/media`;
  const payload = new Uint8Array([0, 255, 127, 128, 5, 0]);
  const send = createAuthFetch(createTokenRefresher(tab.store, refreshToken => api(host.fetch, 'POST', '/api/v1/auth/refresh', {
    body: { refresh_token: refreshToken }
  })), tab.store, host.fetch);
  host.controls.expireAccessTokens();
  const response = await send(media, {
    method: 'POST',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'audio/wav' },
    body: new File([payload], 'sample.wav', { type: 'audio/wav' })
  });
  assert.equal(response.status, 201);
  const current = tab.store.get().accessToken;
  assert.ok(current !== token);
  const headers = { Authorization: `Bearer ${current}` };
  const { media_id: mediaId, size } = await response.json();
  assert.equal(size, payload.byteLength);
  const preview = () => send(`${media}/${mediaId}`, { headers });
  const read = await preview();
  assert.equal(read.headers.get('Cache-Control'), 'private, no-store');
  assert.deepEqual(new Uint8Array(await read.arrayBuffer()), payload);
  const path = `${base}/${created.id}/messages`;
  const body = { request_id: crypto.randomUUID(), parts: [{ type: 'media', media_id: mediaId }] };
  const post = () => api(send, 'POST', path, { token: current, body });
  const issued = await post();
  now += 899999;
  assert.equal((await post()).id, issued.id);
  assert.equal((await preview()).status, 200);
  now += 1;
  await assert.rejects(post(), error => error.status === 403);
  assert.equal((await preview()).status, 403);
  const history = await api(send, 'GET', path, { token: current });
  assert.equal(history.length, 2);
  assert.equal(history[0].parts[0].available, false);
});
