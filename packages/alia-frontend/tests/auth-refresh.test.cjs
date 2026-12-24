const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const ts = require('typescript');

function loadTypeScriptModule(filename, resolveModule = () => undefined) {
  const source = fs.readFileSync(filename, 'utf8');
  const output = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      esModuleInterop: true,
    },
    fileName: filename,
    reportDiagnostics: true,
  });
  const errors = (output.diagnostics ?? []).filter(
    (diagnostic) => diagnostic.category === ts.DiagnosticCategory.Error
  );
  assert.deepEqual(errors, [], `${path.basename(filename)} should transpile without diagnostics`);

  const loaded = { exports: {} };
  const evaluate = new Function(
    'require',
    'module',
    'exports',
    '__filename',
    '__dirname',
    output.outputText
  );
  evaluate(
    (specifier) => {
      const resolved = resolveModule(specifier);
      if (resolved !== undefined) return resolved;
      throw new Error(`Unexpected runtime import: ${specifier}`);
    },
    loaded,
    loaded.exports,
    filename,
    path.dirname(filename)
  );
  return loaded.exports;
}

const apiTypes = loadTypeScriptModule(path.resolve(__dirname, '../lib/api/types.ts'));
const client = loadTypeScriptModule(path.resolve(__dirname, '../lib/api/client.ts'), (specifier) =>
  specifier === '@/lib/api/types' ? apiTypes : undefined
);

function jsonResponse(status, payload) {
  return new Response(JSON.stringify(payload), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

function createSession(overrides = {}) {
  const refreshCalls = [];
  const expireCalls = [];
  return {
    session: {
      effectiveBaseUrl: 'http://alia.test',
      accessToken: 'access-old',
      refreshToken: 'refresh-old',
      user: {
        id: 'admin',
        email: 'admin@example.test',
        name: 'Admin',
        role: 'admin',
        status: 'active',
      },
      authGeneration: 7,
      refreshAccessToken: async (...args) => {
        refreshCalls.push(args);
        return 'access-new';
      },
      expireAuth: async (guard) => {
        expireCalls.push(guard);
      },
      ...overrides,
    },
    refreshCalls,
    expireCalls,
  };
}

async function withMockFetch(handler, run) {
  const originalFetch = globalThis.fetch;
  const calls = [];
  globalThis.fetch = async (url, init) => {
    calls.push({ url: String(url), init });
    return handler(calls.length - 1, String(url), init);
  };
  try {
    return await run(calls);
  } finally {
    globalThis.fetch = originalFetch;
  }
}

test('a first 401 refreshes and retries once with the rotated access token', async () => {
  const { session, refreshCalls, expireCalls } = createSession();
  await withMockFetch(
    (index) =>
      index === 0 ? jsonResponse(401, { message: 'expired' }) : jsonResponse(200, { ok: true }),
    async (calls) => {
      assert.deepEqual(await client.authedRequest(session, '/api/v1/settings'), { ok: true });
      assert.equal(calls.length, 2);
      assert.equal(calls[0].init.headers.Authorization, 'Bearer access-old');
      assert.equal(calls[1].init.headers.Authorization, 'Bearer access-new');
    }
  );
  assert.deepEqual(refreshCalls, [['access-old', 'http://alia.test', 7]]);
  assert.deepEqual(expireCalls, []);
});

test('the one retry preserves the original POST body, method, and caller headers', async () => {
  const { session } = createSession();
  await withMockFetch(
    (index) =>
      index === 0 ? jsonResponse(401, { message: 'expired' }) : jsonResponse(200, { saved: true }),
    async (calls) => {
      const result = await client.authedRequest(session, '/api/v1/resource', {
        method: 'POST',
        headers: { 'X-Review': 'personality-lab' },
        body: { value: 42 },
      });
      assert.deepEqual(result, { saved: true });
      for (const call of calls) {
        assert.equal(call.init.method, 'POST');
        assert.equal(call.init.body, JSON.stringify({ value: 42 }));
        assert.equal(call.init.headers['X-Review'], 'personality-lab');
      }
    }
  );
});

test('a refresh failure is propagated without issuing the original request again', async () => {
  const refreshError = new apiTypes.ApiError(401, 'refresh rejected', null);
  const { session, expireCalls } = createSession({
    refreshAccessToken: async () => {
      throw refreshError;
    },
  });
  await withMockFetch(
    () => jsonResponse(401, { message: 'expired' }),
    async (calls) => {
      await assert.rejects(client.authedRequest(session, '/api/v1/settings'), (error) => {
        assert.equal(error, refreshError);
        return true;
      });
      assert.equal(calls.length, 1);
    }
  );
  assert.deepEqual(expireCalls, []);
});

test('a second 401 expires only the refreshed guarded session', async () => {
  const { session, expireCalls } = createSession();
  await withMockFetch(
    () => jsonResponse(401, { message: 'still rejected' }),
    async (calls) => {
      await assert.rejects(client.authedRequest(session, '/api/v1/settings'), (error) => {
        assert.equal(error.status, 401);
        return true;
      });
      assert.equal(calls.length, 2);
    }
  );
  assert.deepEqual(expireCalls, [
    {
      baseUrl: 'http://alia.test',
      authGeneration: 7,
      accessToken: 'access-new',
    },
  ]);
});

test('retry network and 5xx failures preserve the session', async (t) => {
  await t.test('5xx response', async () => {
    const { session, expireCalls } = createSession();
    await withMockFetch(
      (index) =>
        index === 0
          ? jsonResponse(401, { message: 'expired' })
          : jsonResponse(503, { message: 'temporary outage' }),
      async () => {
        await assert.rejects(client.authedRequest(session, '/api/v1/settings'), (error) => {
          assert.equal(error.status, 503);
          return true;
        });
      }
    );
    assert.deepEqual(expireCalls, []);
  });

  await t.test('network failure', async () => {
    const { session, expireCalls } = createSession();
    await withMockFetch(
      (index) => {
        if (index === 0) return jsonResponse(401, { message: 'expired' });
        throw new Error('socket closed');
      },
      async () => {
        await assert.rejects(client.authedRequest(session, '/api/v1/settings'), (error) => {
          assert.equal(error.status, 0);
          return true;
        });
      }
    );
    assert.deepEqual(expireCalls, []);
  });
});

test('non-401 failures and requests without an access token never refresh', async (t) => {
  await t.test('non-401', async () => {
    const { session, refreshCalls } = createSession();
    await withMockFetch(
      () => jsonResponse(403, { message: 'forbidden' }),
      async (calls) => {
        await assert.rejects(client.authedRequest(session, '/api/v1/settings'));
        assert.equal(calls.length, 1);
      }
    );
    assert.deepEqual(refreshCalls, []);
  });

  await t.test('missing access token', async () => {
    const { session, refreshCalls } = createSession({ accessToken: null });
    await withMockFetch(
      () => jsonResponse(401, { message: 'missing token' }),
      async (calls) => {
        await assert.rejects(client.authedRequest(session, '/api/v1/settings'));
        assert.equal(calls.length, 1);
      }
    );
    assert.deepEqual(refreshCalls, []);
  });
});
