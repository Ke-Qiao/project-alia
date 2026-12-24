const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const ts = require('typescript');

const filename = path.resolve(__dirname, '../components/settings/ai-runtime-settings.tsx');
const source = fs.readFileSync(filename, 'utf8');
const settingsModelSource = fs.readFileSync(
  path.resolve(__dirname, '../components/settings/settings-model.tsx'),
  'utf8'
);
const settingsRouteSource = fs.readFileSync(
  path.resolve(__dirname, '../app/(app)/settings/[section].tsx'),
  'utf8'
);

function createSettingsHarness({ entries, trigger, refresh = async () => entries }) {
  const slots = [];
  let cursor = 0;
  let refreshCount = 0;
  const requests = [];
  const react = {
    useState(initial) {
      const index = cursor++;
      if (!(index in slots)) slots[index] = initial;
      return [slots[index], (next) => {
        slots[index] = typeof next === 'function' ? next(slots[index]) : next;
      }];
    },
    useRef(initial) {
      const index = cursor++;
      if (!(index in slots)) slots[index] = { current: initial };
      return slots[index];
    },
    useMemo: (compute) => compute(),
    useEffect() {},
  };
  const settings = {
    data: entries,
    async mutate() {
      refreshCount += 1;
      const next = await refresh();
      if (next) settings.data = next;
      return next;
    },
  };
  const patch = {
    async trigger(body) {
      requests.push(body);
      patch.data = await trigger(body);
      return patch.data;
    },
  };
  const jsx = (type, props) => ({ type, props });
  const ui = new Proxy({}, { get: (_, name) => name });
  const imports = {
    react,
    'react/jsx-runtime': { jsx, jsxs: jsx, Fragment: 'Fragment' },
    '@/lib/api/hooks': { useSettings: () => settings, usePatchSettings: () => patch },
    '@/lib/session/use-translation': { useTranslation: () => (key) => key },
    '@/components/settings/settings-model': {
      settingsSectionTitle: () => 'AI runtime',
      settingsSectionDescription: () => 'Runtime settings',
    },
  };
  const output = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      jsx: ts.JsxEmit.ReactJSX,
    },
    fileName: filename,
  });
  const loaded = { exports: {} };
  new Function('require', 'module', 'exports', output.outputText)(
    (name) => imports[name] ?? ui,
    loaded,
    loaded.exports
  );
  function render() {
    cursor = 0;
    return loaded.exports.AiRuntimeSettings({ section: {} });
  }
  function editor() {
    return findElement(render(), (element) => typeof element.props.onDraftChange === 'function');
  }
  return {
    requests,
    get refreshCount() { return refreshCount; },
    drafts: () => editor().props.drafts,
    edit: (key, value) => editor().props.onDraftChange(key, value),
    apply: () => render().props.actions.props.onPress(),
    error: () => findElement(render(), (element) =>
      element.props.className === 'text-destructive text-sm')?.props.children ?? null,
  };
}

function findElement(value, predicate) {
  if (Array.isArray(value)) {
    for (const child of value) {
      const found = findElement(child, predicate);
      if (found) return found;
    }
  } else if (value?.props) {
    return predicate(value) ? value : findElement(value.props.children, predicate);
  }
  return undefined;
}

function applyResult(overrides = {}) {
  return {
    success: true,
    changed: [],
    applied: [],
    requires_restart: [],
    ignored_secret_values: [],
    ignored_runtime: [],
    module_reports: [],
    errors: [],
    ...overrides,
  };
}

function deferred() {
  let resolve;
  const promise = new Promise((settle) => { resolve = settle; });
  return { promise, resolve };
}

test('AI runtime settings transpile and render server-provided choices as options', () => {
  const output = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      jsx: ts.JsxEmit.ReactJSX,
    },
    fileName: filename,
    reportDiagnostics: true,
  });
  assert.deepEqual(
    (output.diagnostics ?? []).filter(
      (diagnostic) => diagnostic.category === ts.DiagnosticCategory.Error
    ),
    []
  );

  assert.match(source, /const options = schema\?\.options \?\? \[\]/);
  assert.match(source, /if \(options\.length\)/);
  assert.match(source, /variant=\{current === option \? 'default' : 'outline'\}/);
  assert.match(source, /option \|\| 'Use fallback'/);
});

test('provider credentials and role routing use compact selectors', () => {
  assert.match(source, /selectedProviderId === providerId \? 'default' : 'outline'/);
  assert.match(source, /providerId=\{selectedProviderId\}/);
  assert.match(source, /selectedRoleId === role\.role \? 'default' : 'outline'/);
  assert.match(source, /\.filter\(\(role\) => role\.role === selectedRoleId\)/);
  assert.match(source, /role: 'initiative_opening'/);
  assert.match(source, /provider routing applies live/);
  assert.match(source, /the next request uses the newly selected provider/);
});

test('Models and providers routes to the option-based runtime settings screen', () => {
  const modelsSection = settingsModelSource.match(/\{\s*id: 'models-providers',[\s\S]*?\n  \},/);
  assert.ok(modelsSection, 'models-providers section should remain registered');
  assert.match(modelsSection[0], /kind: 'models-providers'/);
  assert.match(
    settingsRouteSource,
    /section\.kind === 'ai-runtime' \|\| section\.kind === 'models-providers'/
  );
  assert.match(settingsRouteSource, /return <AiRuntimeSettings section=\{section\} \/>/);
  assert.match(settingsModelSource, /section\.kind === 'models-providers'/);
});

test('failed settings requests retain their exact drafts and show the network error', async () => {
  const harness = createSettingsHarness({
    entries: { model: { value: 'old-model' }, key: { value: '********', schema: { secret: true } } },
    trigger: async () => { throw new Error('Network unavailable'); },
  });
  harness.edit('model', 'new-model');
  harness.edit('key', 'test-new-key');
  await harness.apply();
  assert.deepEqual(harness.drafts(), { model: 'new-model', key: 'test-new-key' });
  assert.equal(harness.error(), 'Network unavailable');
  assert.equal(harness.refreshCount, 0);
});

test('HTTP 200 settings rejection retains drafts and surfaces the server errors', async () => {
  const harness = createSettingsHarness({
    entries: { model: { value: 'old-model' } },
    trigger: async () => applyResult({
      success: false,
      errors: ['Unknown provider', 'Runtime configuration rolled back'],
    }),
  });
  harness.edit('model', 'new-model');
  await harness.apply();
  assert.deepEqual(harness.drafts(), { model: 'new-model' });
  assert.match(harness.error(), /Unknown provider/);
  assert.match(harness.error(), /Runtime configuration rolled back/);
  assert.equal(harness.refreshCount, 1);
});

test('a rejected settings response without detailed errors still explains the failure', async () => {
  const harness = createSettingsHarness({
    entries: { model: { value: 'old-model' } },
    trigger: async () => applyResult({ success: false }),
  });
  harness.edit('model', 'new-model');
  await harness.apply();
  assert.deepEqual(harness.drafts(), { model: 'new-model' });
  assert.match(harness.error(), /server.*not.*apply/i);
});

test('successful settings settlement clears applied and saved restart keys while retaining ignored drafts', async () => {
  const entries = Object.fromEntries(
    ['live', 'restart', 'ignored', 'secret', 'unconfirmed'].map((key) => [key, { value: 'old' }])
  );
  const harness = createSettingsHarness({
    entries,
    trigger: async () => applyResult({
      changed: ['live', 'restart', 'ignored'],
      applied: ['live'],
      requires_restart: ['restart', 'unconfirmed'],
      ignored_runtime: ['ignored'],
      ignored_secret_values: ['secret'],
    }),
  });
  for (const key of Object.keys(entries)) harness.edit(key, 'next');
  await harness.apply();
  assert.deepEqual(harness.drafts(), { ignored: 'next', secret: 'next', unconfirmed: 'next' });
  assert.equal(harness.error(), null);
});

test('settings settlement preserves edits made during submission, including edits changed back', async () => {
  const request = deferred();
  const harness = createSettingsHarness({
    entries: Object.fromEntries(['same', 'newer', 'reverted', 'later'].map((key) => [key, { value: 'old' }])),
    trigger: () => request.promise,
  });
  for (const key of ['same', 'newer', 'reverted']) harness.edit(key, 'submitted');
  const applying = harness.apply();
  harness.edit('newer', 'newer draft');
  harness.edit('reverted', 'temporary edit');
  harness.edit('reverted', 'submitted');
  harness.edit('later', 'new draft');
  request.resolve(applyResult({
    changed: ['same', 'newer', 'reverted'],
    applied: ['same', 'newer', 'reverted', 'later'],
  }));
  await applying;
  assert.deepEqual(harness.requests, [{ same: 'submitted', newer: 'submitted', reverted: 'submitted' }]);
  assert.deepEqual(harness.drafts(), {
    newer: 'newer draft',
    reverted: 'submitted',
    later: 'new draft',
  });
});

test('a failed settings draft can be retried and cleared after confirmed success', async () => {
  let attempt = 0;
  const harness = createSettingsHarness({
    entries: { model: { value: 'old-model' } },
    trigger: async () => {
      if (attempt++ === 0) throw new Error('Offline');
      return applyResult({ changed: ['model'], applied: ['model'] });
    },
  });
  harness.edit('model', 'new-model');
  await harness.apply();
  await harness.apply();
  assert.deepEqual(harness.requests, [{ model: 'new-model' }, { model: 'new-model' }]);
  assert.deepEqual(harness.drafts(), {});
  assert.equal(harness.error(), null);
});

test('settings refresh failure preserves the known successful apply outcome', async () => {
  const harness = createSettingsHarness({
    entries: { model: { value: 'old-model' } },
    trigger: async () => applyResult({ changed: ['model'], applied: ['model'] }),
    refresh: async () => { throw new Error('Refresh unavailable'); },
  });
  harness.edit('model', 'new-model');
  await harness.apply();
  assert.deepEqual(harness.drafts(), {});
  assert.match(harness.error(), /settings.*saved/i);
  assert.match(harness.error(), /Refresh unavailable/);
  assert.equal(harness.requests.length, 1);
  assert.equal(harness.refreshCount, 1);
});
