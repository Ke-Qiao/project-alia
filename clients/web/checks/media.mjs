// Run in a fresh Chromium context against a local Web build. Only the loopback
// harness supplies a short-lived token, in memory. Never log request data.
import assert from 'node:assert/strict';
import { Buffer } from 'node:buffer';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmdirSync, unlinkSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

const rRequest = /申请/;
const rPending = /待上传/;
const rUnavailable = /已不可用/;
const token = process.env.ALIA_P2_TOKEN;
delete process.env.ALIA_P2_TOKEN;
const graphs = process.env.ALIA_P5_EVIDENCE;
const real = !!process.env.ALIA_P2_API;
const api = new URL(process.env.ALIA_P2_API || 'http://127.0.0.1:3000/api/v1');
const port = process.env.ALIA_P2_WEB || '3100';
const web = new URL(port.startsWith('http:') ? port : `http://127.0.0.1:${port}`);
const expectedOrder = ['text', 'image', 'text', 'video', 'audio', 'document', 'audio', 'image'];
const first = '  One\n';
const second = '\nTwo  ';
const cwd = fileURLToPath(new URL('../', import.meta.url));
const require = createRequire(import.meta.url);
let stage = 'setup';
const status = { failures: [], uploaded: 0, posts: 0, previews: 0, revoked: 0, blocked: 0, pageErrors: 0 };

function wave(pcm) {
  assert.ok(pcm.length >= 3200 && pcm.some(Boolean));
  const header = Buffer.alloc(44);
  header.write('RIFF');
  header.writeUInt32LE(pcm.length + 36, 4);
  header.write('WAVEfmt ', 8);
  header.writeUInt32LE(16, 16);
  header.writeUInt16LE(1, 20);
  header.writeUInt16LE(1, 22);
  header.writeUInt32LE(16000, 24);
  header.writeUInt32LE(32000, 28);
  header.writeUInt16LE(2, 32);
  header.writeUInt16LE(16, 34);
  header.write('data', 36);
  header.writeUInt32LE(pcm.length, 40);
  return Buffer.concat([header, pcm]);
}

const ffmpeg = (...args) => execFileSync('ffmpeg', ['-nostdin', '-v', 'error', ...args, 'pipe:1'], { stdio: ['ignore', 'pipe', 'pipe'] });

function fixtures() {
  const image = color => ffmpeg('-f', 'lavfi', '-i', `color=c=${color}:s=16x16`, '-frames:v', '1', '-c:v', 'png', '-f', 'image2pipe');
  const tone = wave(ffmpeg('-f', 'lavfi', '-i', 'sine=frequency=392:duration=0.25:sample_rate=16000', '-f', 's16le'));
  const directory = mkdtempSync(join(cwd, '.next', 'synthetic-speech-'));
  const output = join(directory, 'speech.aiff');
  let speech;
  try {
    if (!process.env.ALIA_SYNTHETIC_SPEECH) execFileSync('/usr/bin/say', ['-v', 'Samantha', '-o', output, 'Hello Alia.'], { stdio: 'ignore' });
    speech = wave(ffmpeg('-i', process.env.ALIA_SYNTHETIC_SPEECH || output, '-ac', '1', '-ar', '16000', '-f', 's16le'));
  } finally {
    // Only this invocation's generated intermediate.
    if (!process.env.ALIA_SYNTHETIC_SPEECH) unlinkSync(output);
    rmdirSync(directory);
  }
  const files = join(cwd, '..', '..', 'packages', 'alia-server', 'tests', 'fixtures');
  return [
    { name: 'sample.png', mimeType: 'image/png', buffer: image('red') },
    { name: 'sample.mp4', mimeType: 'video/mp4', buffer: readFileSync(join(files, 'av-probe.mp4')) },
    { name: 'tone.wav', mimeType: 'audio/wav', buffer: tone },
    { name: 'sample.pdf', mimeType: 'application/pdf', buffer: readFileSync(join(files, 'native-probe.pdf')) },
    { name: 'speech.wav', mimeType: 'audio/wav', buffer: speech },
    { name: 'sample.png', mimeType: 'image/png', buffer: image('blue') }
  ];
}

async function run() {
  assert.equal(real, !!token);
  for (const url of [api, web]) {
    assert.ok(url.protocol === 'http:' && url.hostname === '127.0.0.1' && !url.password && !url.username && !url.search && !url.hash);
  }
  assert.equal(api.pathname, '/api/v1');
  assert.equal(web.pathname, '/');
  stage = 'fixtures';
  const files = fixtures();
  if (graphs) {
    assert.ok(real);
    files.pop();
    const documents = JSON.parse(readFileSync(0, 'utf8'));
    for (const file of documents) files.push({ ...file, buffer: Buffer.from(file.buffer, 'base64') });
  }
  stage = 'launch';
  const chromium = require(process.env.PLAYWRIGHT_PACKAGE || 'playwright').chromium;
  const browser = await chromium.launch({ headless: true, args: ['--no-proxy-server', '--disable-background-networking'] });
  try {
    const context = await browser.newContext({ baseURL: web.origin, locale: 'zh-CN', serviceWorkers: 'block', reducedMotion: 'reduce' });
    const page = await context.newPage();
    page.setDefaultTimeout(graphs ? 6000 : 25000);
    page.on('pageerror', () => { status.pageErrors += 1; });
    const requests = [];
    const responses = [];
    const ids = [];
    if (real) {
      stage = 'ephemeral-user';
      const me = await context.request.get(api.href + '/users/me', { maxRedirects: 0, headers: { Authorization: 'Bearer ' + token } });
      assert.equal(me.status(), 200);
      await context.addInitScript(({ origin, session }) => {
        if (location.origin !== origin) return;
        const read = Storage.prototype.getItem;
        Object.defineProperty(Storage.prototype, 'getItem', { value(key) {
          if (key === 'alia.session' && this === localStorage) return JSON.stringify(session);
          return read.call(this, key);
        } });
      }, { origin: web.origin, session: { user: await me.json(), accessToken: token, refreshToken: 'unused' } });
    }
    await context.route('**/*', async route => {
      const request = route.request();
      const url = new URL(request.url());
      if (url.origin === web.origin && request.method() === 'GET' && !url.pathname.startsWith('/api/')) return route.continue();
      if (!real || (url.origin !== 'http://127.0.0.1:3000' && url.origin !== api.origin)
        || (!url.pathname.startsWith('/api/v1/') && url.pathname !== '/health')) {
        status.blocked += 1;
        return route.abort();
      }
      try {
        // The compiled Web API origin is a placeholder. Rebind only its port
        // to the isolated Rust listener. Never follow redirects to other hosts.
        const target = api.origin + url.pathname + url.search;
        const response = await route.fetch({ url: target, maxRedirects: 0, timeout: 60000 });
        const code = response.status();
        if (request.method() === 'POST' && url.pathname.endsWith('/media')) {
          const file = files[status.uploaded];
          assert.equal(code, 201);
          assert.ok(request.postDataBuffer()?.equals(file.buffer));
          assert.equal(request.headers()['content-type'], file.mimeType);
          const receipt = await response.json();
          ids.push(receipt.media_id);
          assert.equal(receipt.size, file.buffer.length);
          status.uploaded += 1;
        }
        if (request.method() === 'POST' && url.pathname.endsWith('/messages')) {
          status.posts += 1;
          assert.equal(code, 200);
          requests.push(request.postDataJSON());
          const answer = await response.json();
          responses.push(graphs ? answer.turn_id : answer.id);
          if (!graphs && status.posts === 1) return route.abort('failed');
        }
        if (!graphs && url.pathname.endsWith('/media/' + ids[0])) {
          if (request.method() === 'GET') {
            assert.equal(code, 200);
            assert.ok((await response.body()).equals(files[0].buffer));
            status.previews += 1;
          }
          if (request.method() === 'DELETE') {
            assert.equal(code, 204);
            status.revoked += 1;
          }
        }
        return route.fulfill({ response, headers: { ...response.headers(), 'access-control-allow-origin': web.origin } });
      } catch (error) {
        status.failures.push(Number.isSafeInteger(error.actual) ? error.actual : 0);
        return route.abort();
      }
    });
    const button = name => page.getByRole('button', { name, exact: true }).first();
    if (graphs) {
      stage = 'workbench';
      const { edit } = await import('./graphs.mjs');
      const saved = await edit(page);
      const samples = [null, ...files, null];
      // The next sample must wait for the current response on the same page.
      await samples.reduce(async (previous, file, i) => {
        await previous;
        stage = 'message-' + i;
        await page.goto('/conversations?new=1');
        await button('创建').click();
        await page.waitForURL('**/conversations/*');
        const form = page.getByRole('form', { name: '撰写消息' });
        const prompt = i === samples.length - 1 ? 'memory_search fruit' : 'PRIVATE-MARKER-5183';
        await form.getByRole('textbox', { name: '消息' }).fill(prompt);
        if (file) {
          await form.locator('input[type=file]').setInputFiles(file);
          await button('添加文字段').click();
          await form.getByRole('textbox', { name: '第 3 段文字' }).fill(prompt);
        }
        await button('发送').click();
        await page.locator('[data-role="assistant"]').filter({ hasText: 'ack' }).first().waitFor();
        assert.equal(status.posts, i + 1);
      }, Promise.resolve());
      stage = 'republish';
      await page.goto('/capabilities/graphs');
      const graph = name => page.getByTestId('graph-' + name);
      await graph('template').selectOption('composite');
      await graph('confirmed').check();
      await graph('preview').click();
      await graph('publish').click();
      await graph('status').filter({ hasText: '已发布' }).waitFor();
      stage = 'replay';
      await graph('replay').click();
      const timeline = page.getByTestId('replay-timeline');
      await timeline.getByText('模型请求 2', { exact: true }).waitFor();
      await timeline.getByText('版本 ' + saved.version + ' · native').waitFor();
      await timeline.getByText('计划 ' + saved.digest.slice(0, 12)).waitFor();
      await button('下一步').click();
      await timeline.getByText(rRequest, { exact: false }).first().waitFor();
      await button('下一步').click();
      await timeline.getByText('▶ turn.parts → native.parts', { exact: true }).waitFor();
      await timeline.screenshot({ path: join(graphs, 'replay.png') });
      await page.getByLabel('选择回放轮次').selectOption(responses[1]);
      await timeline.getByText('模型请求 1', { exact: true }).waitFor();
      assert.equal(status.uploaded, files.length);
      assert.equal(status.pageErrors, 0);
      assert.equal(status.blocked, 0);
      assert.deepEqual(status.failures, []);
      const hashes = files.map(({ buffer }) => createHash('sha256').update(buffer).digest('hex'));
      process.stdout.write(JSON.stringify({ hashes, responses, digest: saved.digest, version: saved.version }));
      return;
    }
    if (!real) {
      stage = 'demo-login';
      await page.goto('/login');
      await button('用演示账号登录').click();
      await page.waitForURL(web.origin + '/');
    }
    stage = 'new-thread';
    await page.goto('/conversations?new=1');
    await button('创建').click();
    await page.waitForURL('**/conversations/*');
    const form = page.getByRole('form', { name: '撰写消息' });
    const picker = form.locator('input[type=file]');
    stage = 'edit';
    await form.getByRole('textbox', { name: '消息' }).fill(first);
    await picker.setInputFiles([files[0], files[1]]);
    await button('添加文字段').click();
    await form.getByRole('textbox', { name: '第 4 段文字' }).fill(second);
    await button('上移第 4 项').click();
    await button('添加文字段').click();
    await button('移除第 5 项').click();
    await picker.setInputFiles(files.slice(2));
    assert.equal(await form.getByRole('textbox', { name: '第 3 段文字' }).inputValue(), second);
    await page.setViewportSize({ width: 390, height: 844 });
    assert.ok(await form.evaluate(element => element.scrollWidth <= element.clientWidth + 1));
    await page.setViewportSize({ width: 1366, height: 900 });
    assert.equal(await form.getByText(rPending).count(), files.length);
    if (real) {
      stage = 'lost-response';
      await button('发送').click();
      await form.getByRole('alert').waitFor({ timeout: 65000 });
      assert.equal(status.uploaded, files.length);
      assert.equal(status.posts, 1);
      stage = 'resume';
      await page.reload();
    } else {
      stage = 'offline-upload';
      await page.evaluate(() => window.aliaMock.setOffline(true));
      await button('发送').click();
      await form.getByRole('alert').waitFor();
      await page.evaluate(() => window.aliaMock.setOffline(false));
    }
    await button('重试发送').click();
    stage = 'history';
    await form.getByRole('textbox', { name: '消息', exact: true }).waitFor({ timeout: real ? 65000 : 6000 });
    const chat = page.locator('[aria-label="对话消息"]');
    const parts = chat.locator('[data-role="user"] > [data-part]');
    const verify = async () => {
      await parts.last().waitFor();
      assert.deepEqual(await parts.evaluateAll(nodes => nodes.map(node => node.dataset.part)), expectedOrder);
      assert.equal(await parts.nth(0).textContent(), first);
      assert.equal(await parts.nth(2).textContent(), second);
      assert.equal(await chat.locator('[data-role="assistant"]').count(), 1);
      assert.equal(await chat.locator('[data-role="user"]').count(), 1);
    };
    await verify();
    if (real) {
      assert.equal(status.uploaded, files.length);
      assert.equal(status.posts, 2);
      assert.equal(new Set(ids).size, files.length);
      assert.equal(responses[0], responses[1]);
      assert.deepEqual(requests[0], requests[1]);
      assert.deepEqual(requests[0].parts.flatMap(part => (part.type === 'media' ? [part.media_id] : [])), ids);
      assert.ok(requests[0].parts.every(part => !('data' in part) && !('mime_type' in part)));
      await page.reload();
      await verify();
    }
    stage = 'preview';
    const original = parts.nth(1);
    await original.getByRole('button', { name: '预览原件' }).click();
    await original.getByRole('img').waitFor();
    assert.equal(await original.getByRole('img').evaluate(element => element.decode().then(() => element.naturalWidth)), 16);
    stage = 'withdraw';
    await original.getByRole('button', { name: '撤回原件' }).click();
    await button('确认撤回').click();
    await original.getByText(rUnavailable).waitFor();
    assert.equal(await original.getByRole('img').count(), 0);
    await page.reload();
    await verify();
    await original.getByText(rUnavailable).waitFor();
    assert.equal(await original.getByRole('button').count(), 0);
    if (real) {
      assert.equal(status.previews, 1);
      assert.equal(status.revoked, 1);
    }
    assert.equal(status.pageErrors, 0);
    assert.equal(status.blocked, 0);
    assert.deepEqual(status.failures, []);
    const compare = files.map(({ buffer }) => ({ size: buffer.length, sha256: createHash('sha256').update(buffer).digest('hex') }));
    if (process.env.ALIA_P2_COMPARE === '1') process.stdout.write(JSON.stringify(compare));
    else process.stdout.write(JSON.stringify({ real, ...status, order: expectedOrder, sizes: compare.map(item => item.size) }) + '\n');
  } finally {
    await browser.close();
  }
}

run().catch(error => {
  // A browser exception may contain request text, media or headers.
  const line = error.stack?.split('\n').find(value => value.includes('/checks/media.mjs:'))?.split('/checks/media.mjs:').at(-1);
  process.stderr.write(JSON.stringify({ stage, ...status, line, error: error.name }) + '\n');
  process.exitCode = 1;
});
