// Run only against the disposable Rust fixture. The process reads its ephemeral
// session from stdin. Only counters and public test IDs may be returned.
import assert from 'node:assert/strict';
import { Buffer } from 'node:buffer';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import process from 'node:process';

let stage = 'start';
let status = 0;
let pageErrors = 0;
let actions = 0;
let posts = 0;
let uploads = 0;

const button = (page, name) => page.getByRole('button', { name, exact: true }).first();
const composer = page => page.getByRole('form', { name: '撰写消息' });

async function post(page, path, click, code = 200) {
  const observed = page.waitForResponse(r => r.request().method() === 'POST' && new URL(r.url()).pathname.endsWith(path));
  await click();
  const response = await observed;
  status = response.status();
  assert.equal(status, code);
  return response.json();
}

async function begin(page, provider, model) {
  await page.goto('/settings/deployment');
  const service = page.getByLabel('服务', { exact: true });
  await service.waitFor();
  if (await service.inputValue() !== 'reuse:' + provider) {
    await service.selectOption('reuse:' + provider);
    actions++;
  }
  const only = page.getByRole('checkbox', { name: model, exact: true });
  await only.waitFor();
  assert.ok(await only.isChecked());
  assert.equal(await page.getByRole('checkbox').count(), 1);
  const preview = await post(page, '/deployment/preview', () => page.getByTestId('autoflow-add').click());
  actions++;
  await page.getByTestId('autoflow-preview').waitFor();
  assert.equal(preview.can_apply, true);
  assert.deepEqual(preview.offers, {});
  return preview;
}

async function confirm(page) {
  const result = await post(page, '/deployment/apply', () => page.getByTestId('autoflow-apply').click());
  actions++;
  await page.getByTestId('autoflow-preview').waitFor({ state: 'detached' });
  return result;
}

export async function activate(page, provider, model) {
  const preview = await begin(page, provider, model);
  const saved = await confirm(page);
  const [id] = Object.entries(saved.deployment.profiles).find(([, p]) => p.provider === provider && p.model === model);
  return { id, preview, status: saved };
}

async function create(page) {
  await page.goto('/conversations?new=1');
  await button(page, '创建').click();
  await page.waitForURL('**/conversations/*');
  await composer(page).waitFor();
  return composer(page);
}

export async function chat(page, prompt, file) {
  const form = await create(page);
  await form.getByRole('textbox', { name: '消息' }).fill(prompt);
  if (file) await form.locator('input[type=file]').setInputFiles(file);
  const msg = await post(page, '/messages', () => button(page, '发送').click());
  await page.locator('[data-role="assistant"]').filter({ hasText: 'ack' }).first().waitFor();
  return msg;
}

async function onboarding(page, { tts, files }) {
  stage = 'add-first';
  const first = await activate(page, 'first', 'A');
  const firstActions = actions;
  assert.equal(first.status.committed_version, 2);
  assert.equal(first.preview.before, '');
  assert.equal(first.preview.after, first.id);
  assert.ok(first.preview.added.includes('text'));
  stage = 'first-turn';
  await chat(page, 'first synthetic turn');
  stage = 'cancel-third';
  const draft = await begin(page, 'third', 'C');
  assert.equal(draft.destinations.length, 1);
  await button(page, '取消').click();
  actions++;
  stage = 'add-second';
  const second = await activate(page, 'second', 'B');
  assert.equal(second.status.committed_version, 3);
  assert.equal(second.preview.before, first.id);
  assert.equal(second.preview.after, first.id);
  assert.deepEqual(second.preview.added, ['audio']);
  stage = 'save-tts';
  await page.getByLabel('服务', { exact: true }).selectOption('tts');
  await page.getByLabel('服务地址').fill(tts);
  const auxiliary = await post(page, '/deployment/preview', () => page.getByTestId('autoflow-save').click());
  actions += 3;
  assert.equal(auxiliary.after, first.id);
  assert.equal(auxiliary.destinations.length, 0);
  const passive = await confirm(page);
  assert.equal(passive.committed_version, 4);
  assert.ok(!passive.deployment.tts);
  stage = 'second-turn';
  await chat(page, 'daily synthetic turn');
  stage = 'audio-turn';
  await chat(page, 'only audio', files[2]);
  stage = 'mixed-input';
  const form = await create(page);
  const pick = form.locator('input[type=file]');
  await form.getByRole('textbox', { name: '消息' }).fill('begin');
  await pick.setInputFiles(files[0]);
  await button(page, '添加文字段').click();
  await form.getByRole('textbox', { name: '第 3 段文字' }).fill('between');
  await pick.setInputFiles(files[2]);
  const error = await post(page, '/messages', () => button(page, '发送').click(), 400);
  assert.ok(error.error.message.includes('No eligible model for this input'));
  await form.getByRole('alert').filter({ hasText: '草稿已保留' }).waitFor();
  const preserved = async () => {
    assert.equal(await form.getByRole('textbox', { name: '第 1 段文字' }).inputValue(), 'begin');
    assert.equal(await form.getByRole('textbox', { name: '第 3 段文字' }).inputValue(), 'between');
    await form.getByText('sample.png', { exact: true }).waitFor();
    await form.getByText('sample.wav', { exact: true }).waitFor();
  };
  await preserved();
  assert.equal(posts, 4);
  assert.equal(uploads, 3);
  stage = 'add-third-in-new-tab';
  const other = await page.context().newPage();
  const third = await activate(other, 'third', 'C');
  assert.equal(third.status.committed_version, 5);
  assert.deepEqual(third.preview.added, ['mixed']);
  await other.close();
  await preserved();
  assert.equal(posts, 4);
  assert.equal(uploads, 3);
  stage = 'submit-manually';
  await post(page, '/messages', () => button(page, '重试发送').click());
  await page.locator('[data-role="assistant"]').filter({ hasText: 'ack' }).waitFor();
  assert.equal(posts, 5);
  assert.equal(uploads, 5);
  return { actions, firstActions, rejected: 1, manualRetries: 1 };
}

async function preferences(page, { endpoint }) {
  stage = 'save-self-hosted';
  await page.goto('/settings/deployment');
  await page.getByLabel('服务', { exact: true }).selectOption('custom');
  await page.getByLabel('服务地址').fill(endpoint);
  await page.getByRole('combobox', { name: '协议' }).selectOption('gemini');
  await page.getByRole('textbox', { name: '模型 ID', exact: true }).fill('B');
  const saved = await post(page, '/deployment/preview', () => page.getByTestId('autoflow-save').click());
  assert.deepEqual(saved.offers, {});
  assert.deepEqual(saved.destinations, []);
  assert.equal(saved.before, saved.after);
  const idle = await confirm(page);
  assert.deepEqual(idle.deployment.autoflow.disabled, ['custom-B']);
  await chat(page, 'saved only');

  stage = 'verify-self-hosted';
  await page.goto('/settings/deployment');
  const pending = await post(page, '/deployment/preview', () => page.getByTestId('enable-custom-B').click());
  assert.ok(!pending.can_apply);
  assert.equal(pending.offers['custom-B'].max_calls, 1);
  assert.equal(pending.offers['custom-B'].destination, endpoint);
  const checked = await post(page, '/deployment/verify', () => button(page, '验证并启用').click());
  assert.ok(checked.can_apply);
  assert.deepEqual(checked.destinations, [endpoint]);
  assert.notEqual(checked.digest, pending.digest);
  const enabled = await confirm(page);
  assert.deepEqual(enabled.deployment.autoflow.enabled, ['chat', 'custom-B']);
  stage = 'prefer-second';
  const row = page.getByTestId('disable-custom-B').locator('..');
  const preferred = await post(page, '/deployment/preview', () => row.getByRole('button', { name: '设为首选' }).click());
  assert.equal(preferred.before, 'chat');
  assert.equal(preferred.after, 'custom-B');
  await confirm(page);
  await chat(page, 'preferred');
  stage = 'disable-second';
  await page.goto('/settings/deployment');
  const disabled = await post(page, '/deployment/preview', () => page.getByTestId('disable-custom-B').click());
  assert.equal(disabled.after, 'chat');
  await confirm(page);
  await chat(page, 'disabled again');
  return { messages: posts };
}

async function main() {
  const { api, token, scenario, options } = JSON.parse(readFileSync(0, 'utf8'));
  const web = new URL('http://127.0.0.1:' + process.env.ALIA_P2_WEB);
  const server = new URL(api);
  assert.equal(server.pathname, '/api/v1');
  for (const url of [web, server]) {
    assert.ok(url.hostname === '127.0.0.1' && url.protocol === 'http:' && !url.username && !url.password && !url.search && !url.hash);
  }
  options.files = options.files.map(file => ({ ...file, buffer: Buffer.from(file.buffer, 'base64') }));
  stage = 'launch';
  const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_PACKAGE || 'playwright');
  const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server', '--disable-background-networking'] });
  try {
    const context = await browser.newContext({ baseURL: web.origin, locale: 'zh-CN', serviceWorkers: 'block', reducedMotion: 'reduce', viewport: { width: 1560, height: 1000 } });
    context.setDefaultTimeout(7000);
    context.on('page', page => page.on('pageerror', () => { pageErrors++; }));
    stage = 'session';
    const me = await context.request.get(api + '/users/me', { maxRedirects: 0, headers: { Authorization: 'Bearer ' + token } });
    assert.equal(me.status(), 200);
    await context.addInitScript(({ origin, session }) => {
      if (location.origin !== origin) return;
      const read = Storage.prototype.getItem;
      Object.defineProperty(Storage.prototype, 'getItem', { value(key) {
        if (key === 'alia.session' && this === localStorage) return JSON.stringify(session);
        return read.call(this, key);
      } });
    }, { origin: web.origin, session: { user: await me.json(), accessToken: token, refreshToken: 'unused' } });
    let blocked = 0;
    await context.route('**/*', async route => {
      const request = route.request();
      const url = new URL(request.url());
      if (url.origin === web.origin && request.method() === 'GET' && !url.pathname.startsWith('/api/')) return route.continue();
      if ((url.origin !== 'http://127.0.0.1:3000' && url.origin !== server.origin)
        || (!url.pathname.startsWith('/api/v1/') && url.pathname !== '/health')) {
        blocked++;
        return route.abort();
      }
      if (request.method() === 'POST') {
        if (url.pathname.endsWith('/messages')) posts++;
        if (url.pathname.endsWith('/media')) uploads++;
      }
      const response = await route.fetch({ url: server.origin + url.pathname + url.search, maxRedirects: 0 });
      return route.fulfill({ response, headers: { ...response.headers(), 'access-control-allow-origin': web.origin } });
    });
    const page = await context.newPage();
    stage = 'graphs';
    const run = scenario === 'preferences' ? preferences : onboarding;
    const result = scenario === 'graphs'
      ? await (await import('./graphs-autoflow.mjs')).run(page, options)
      : await run(page, options);
    assert.equal(blocked, 0);
    assert.equal(pageErrors, 0);
    process.stdout.write(JSON.stringify(result));
  } finally {
    await browser.close();
  }
}

if (import.meta.main) {
  main().catch(error => {
    const location = error.stack?.split('\n').find(line => line.includes('autoflow.mjs:'));
    const line = Number(location?.split(':').at(-2)) || 0;
    process.stderr.write(JSON.stringify({ stage, line, status, pageErrors }));
    process.exitCode = 1;
  });
}
