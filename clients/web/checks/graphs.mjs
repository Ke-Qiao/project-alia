// The caller owns the fresh authenticated Chromium page and loopback-only
// request forwarding. No request bodies, credentials, messages or media are logged.
import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import process from 'node:process';
import { isDeepStrictEqual } from 'node:util';

const endpoint = '/api/v1/graphs';
const sameDraft = (a, b) => isDeepStrictEqual(a.graph, b.graph) && isDeepStrictEqual(a.layout, b.layout);
const rSource = /graphs\.mjs:\d+:\d+/;

// Avoid forwarding browser error details that could contain the page or a request.
function failure(stage, error, results) {
  const line = rSource.exec(error.stack ?? '')?.[0] ?? 'unknown';
  const cause = error instanceof assert.AssertionError ? 'assertion' : 'browser action';
  results.failure = { line, cause };
  return new Error(`Graph acceptance failed at ${stage}, ${line}`, { cause });
}

async function center(locator) {
  const rect = await locator.boundingBox();
  assert.ok(rect);
  return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
}

// Layout and available sockets change after every edit, so these interactions
// have to run in order, including the geometry reads before a pointer drag.
function series(items, action) {
  let pending = Promise.resolve();
  for (const [index, item] of items.entries()) pending = pending.then(() => action(item, index));
  return pending;
}

export async function edit(page) {
  const directory = process.env.ALIA_P5_EVIDENCE;
  if (directory) mkdirSync(directory, { recursive: true });
  let stage = 'navigation';
  const results = { stages: [], requests: [], pageErrors: 0 };
  const record = response => {
    const path = new URL(response.url()).pathname;
    if (path === endpoint || path.startsWith(endpoint + '/')) {
      results.requests.push([response.request().method(), path.slice(endpoint.length) || '/', response.status()]);
    }
  };
  const countError = () => { results.pageErrors++; };
  page.on('response', record);
  page.on('pageerror', countError);

  function checkpoint(next) {
    results.stages.push(stage);
    stage = next;
  }
  const test = name => page.getByTestId('graph-' + name);
  const node = id => page.locator(`button[data-node="${id}"]`);
  const socket = (id, port, direction) => page.locator(`button[data-direction="${direction}"][data-port="${id}.${port}"]`);
  const count = expected => page.waitForFunction(n => document.querySelectorAll('[data-disconnect]').length === n, expected);
  const waiting = (method, suffix = '') => page.waitForResponse(response => {
    const url = new URL(response.url());
    return url.hostname === '127.0.0.1' && url.pathname === endpoint + suffix && response.request().method() === method;
  });
  async function request(method, suffix, action) {
    const [response] = await Promise.all([waiting(method, suffix), action()]);
    assert.equal(response.status(), 200);
    return response.json();
  }
  async function shot(name, target) {
    if (!directory) return;
    const path = join(directory, name + '.png');
    if (target) {
      await target.screenshot({ path, animations: 'disabled' });
      return;
    }
    // The editor may extend beyond the viewport. Capturing a full element
    // changes responsive breakpoints in Chromium. Keep the original viewport
    // and crop out the account sidebar, header and any other app content.
    const workbench = test('workbench');
    await workbench.evaluate(element => element.scrollIntoView({ block: 'start', behavior: 'instant' }));
    const box = await workbench.boundingBox();
    const size = page.viewportSize();
    const x = Math.ceil(box.x);
    const y = Math.max(Math.ceil(box.y), 64);
    const clip = {
      x, y, width: Math.floor(Math.min(box.x + box.width, size.width) - x),
      height: Math.floor(Math.min(box.y + box.height, size.height) - y)
    };
    await page.screenshot({ path, clip, animations: 'disabled' });
  }
  async function preview(mode) {
    const data = await request('POST', '/preview', () => test('preview').click());
    if (mode) {
      assert.equal(data.plan?.mode, mode);
      assert.ok(data.preview_digest);
      assert.equal(data.diagnostics.length, 0);
      await test('digest').filter({ hasText: data.plan.digest }).waitFor();
      assert.ok(await test('publish').isEnabled());
    } else {
      assert.ok(!data.plan && !data.preview_digest && data.diagnostics.length);
      await test('diagnostic').first().waitFor();
      assert.ok(await test('publish').isDisabled());
    }
    return data;
  }
  async function drag(from, to) {
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(to.x, to.y, { steps: 12 });
    await page.mouse.up();
  }
  async function wire(edge, keyboard) {
    const from = socket(edge.from, edge.out, 'out');
    const to = socket(edge.to, edge.input, 'in');
    if (keyboard) {
      await from.press('Enter');
      await to.press('Enter');
    } else {
      await test('canvas').scrollIntoViewIfNeeded();
      await drag(await center(from), await center(to));
    }
  }
  async function build(template, keyboard) {
    await test('template').selectOption('blank');
    await count(0);
    // The editor restores focus on its next frame. Wait for that behaviour
    // before sending another keyboard action so it cannot land on the canvas.
    await page.waitForFunction(() => document.activeElement?.dataset.testid === 'graph-canvas');
    await series(template.nodes, async item => {
      const add = page.locator(`[data-add="${item.kind}"]`);
      if (keyboard) await add.press('Enter');
      else await add.click();
      await node(item.id).waitFor();
      await page.waitForFunction(id => document.activeElement?.dataset.node === id, item.id);
    });
    const first = template.edges[0];
    const source = socket(first.from, first.out, 'out');
    await source.press('Enter');
    await page.getByRole('button', { name: '取消连线' }).waitFor();
    await source.press('Escape');
    assert.ok(await source.evaluate(element => element === document.activeElement));
    await count(0);
    await series(template.edges, async (edge, index) => {
      await wire(edge, keyboard);
      await count(index + 1);
    });
  }
  async function replace(mode, cancel, original) {
    const result = await request('POST', '/replace', () => page.getByTestId('replace-' + mode).click());
    assert.equal(result.diagnostics.length, 0);
    assert.ok(result.graph);
    assert.equal(result.mapping.length, 4);
    assert.ok(result.mapping.every(edge => original.edges.some(old => old.id === edge.id)));
    assert.ok(result.impacts.some(item => item.status === 'loss'));
    const modal = page.getByRole('dialog');
    await modal.waitFor();
    assert.equal(await modal.locator('tr[data-status]').count(), result.impacts.length);
    assert.equal(await modal.locator('table').first().locator('tbody tr').count(), result.mapping.length);
    assert.ok(await page.getByTestId('replace-apply').isDisabled());
    if (cancel) {
      await shot('replacement', modal);
      await page.getByTestId('replace-cancel').click();
    } else {
      await page.getByTestId('replace-confirm').check();
      await page.getByTestId('replace-apply').click();
    }
    await modal.waitFor({ state: 'detached' });
    await count(cancel ? original.edges.length : result.graph.edges.length);
    return result;
  }

  try {
    await page.setViewportSize({ width: 1560, height: 1000 });
    await page.goto('/');
    assert.equal(new URL(page.url()).hostname, '127.0.0.1');
    const initial = await request('GET', '', () => page.getByRole('navigation', { name: '主导航' }).getByRole('link', { name: '接线工作台' }).click());
    await test('workbench').waitFor();
    const native = initial.templates.native;
    assert.ok(initial.profiles.includes('chat'));
    checkpoint('pointer-build');
    await build(native, false);
    await test('budget').fill('7');
    const pointer = await preview('native');
    assert.equal(pointer.plan.budget, 7);
    assert.equal(pointer.plan.scope.length, 0);
    const handle = node(native.entry);
    const start = await center(handle);
    await drag(start, { x: start.x + 23, y: start.y + 17 });
    const moved = await preview('native');
    assert.equal(moved.plan.digest, pointer.plan.digest);
    assert.ok(!isDeepStrictEqual(moved.layout.positions, pointer.layout.positions));
    await shot('pointer');

    checkpoint('diagnose-reconnect');
    const first = moved.graph.edges[0];
    await page.locator(`[data-disconnect="${first.id}"]`).click();
    await count(native.edges.length - 1);
    await test('undo').click();
    await count(native.edges.length);
    await test('redo').click();
    await count(native.edges.length - 1);
    const invalid = await preview();
    assert.equal(invalid.version, initial.version);
    assert.ok(invalid.diagnostics.some(d => d.code === 'required_port'));
    await shot('diagnostics');
    await test('diagnostic').filter({ hasText: 'required_port' }).first().click();
    await page.waitForFunction(() => document.activeElement?.hasAttribute('data-node'));
    await wire(first, true);
    await count(native.edges.length);
    await preview('native');

    checkpoint('keyboard-build');
    await build(native, true);
    const focus = node(native.result);
    await focus.press('Enter');
    await focus.press('Delete');
    await focus.waitFor({ state: 'detached' });
    await test('canvas').press('Control+z');
    await focus.waitFor();
    await test('canvas').press('Control+Shift+z');
    await focus.waitFor({ state: 'detached' });
    await test('canvas').press('Control+z');
    await focus.waitFor();
    await count(native.edges.length);
    await test('budget').fill('8');
    // A pending undo must not steal focus from a field already being edited.
    // Send a real keyboard event without re-focusing it through a locator.
    await page.evaluate(() => new Promise(resolve => {
      const frame = requestAnimationFrame(() => resolve(frame));
    }));
    assert.equal(await test('budget').evaluate(field => field === document.activeElement), true);
    await page.keyboard.press('ArrowUp');
    assert.equal(await test('budget').inputValue(), '9');

    checkpoint('network-retry');
    const offline = route => (route.request().method() === 'PUT' ? route.abort('internetdisconnected') : route.fallback());
    await page.route('**/api/v1/graphs', offline);
    try {
      await test('save').click();
      await test('workbench').getByRole('alert').waitFor();
      assert.equal(await test('budget').inputValue(), '9');
      await shot('offline');
    } finally {
      await page.unroute('**/api/v1/graphs', offline);
    }
    const saved = await request('PUT', '', () => test('save').click());
    await test('status').filter({ hasText: '草稿已保存' }).waitFor();
    const reopened = await request('GET', '', () => page.reload());
    await test('workbench').waitFor();
    assert.ok(sameDraft(saved, reopened));
    assert.equal(saved.revision, reopened.revision);
    assert.equal(await test('budget').inputValue(), '9');
    assert.equal((await preview('native')).plan.budget, 9);

    checkpoint('stale-preview');
    let sent, release;
    const intercepted = new Promise(resolve => { sent = resolve; });
    const resume = new Promise(resolve => { release = resolve; });
    const delay = async route => { sent(); await resume; await route.fallback(); };
    await page.route('**/api/v1/graphs/preview', delay);
    try {
      const response = waiting('POST', '/preview');
      await test('preview').click();
      await intercepted;
      await test('budget').fill('10');
      release();
      assert.equal((await response).status(), 200);
      await test('status').filter({ hasText: '有未保存' }).waitFor();
      assert.equal(await test('budget').inputValue(), '10');
      assert.ok(await test('publish').isDisabled());
      assert.equal(await test('digest').count(), 0);
    } finally {
      release();
      await page.unroute('**/api/v1/graphs/preview', delay);
    }

    checkpoint('editor-conflict');
    const peer = await page.context().newPage();
    peer.on('response', record);
    peer.on('pageerror', countError);
    try {
      await peer.goto('/capabilities/graphs');
      await peer.getByTestId('graph-budget').fill('11');
      await peer.getByTestId('graph-save').click();
      await peer.getByTestId('graph-status').filter({ hasText: '草稿已保存' }).waitFor();
    } finally {
      await peer.close();
    }
    const [conflict] = await Promise.all([waiting('PUT'), test('save').click()]);
    assert.equal(conflict.status(), 409);
    await test('conflict').getByText('11 → 10', { exact: false }).waitFor();
    await shot('conflict', test('conflict'));
    assert.equal(await test('budget').inputValue(), '10');
    assert.ok(await test('publish').isDisabled());
    await test('conflict').getByRole('button', { name: '保留本地，按新版本编辑' }).click();
    const resolved = await preview('native');
    assert.equal(resolved.plan.budget, 10);
    assert.equal(resolved.version, initial.version);
    assert.equal(resolved.revision, saved.revision + 2);

    checkpoint('box-selection');
    await test('template').selectOption('composite');
    await test('confirmed').check();
    const source = await preview('composite');
    const group = source.graph.groups[0];
    await node(source.graph.entry).click();
    await test('canvas').scrollIntoViewIfNeeded();
    const bounds = await Promise.all(group.members.map(id => node(id).locator('..').boundingBox()));
    const from = { x: Math.min(...bounds.map(b => b.x)) - 7, y: Math.min(...bounds.map(b => b.y)) - 7 };
    const to = { x: Math.max(...bounds.map(b => b.x + b.width)) + 7, y: Math.max(...bounds.map(b => b.y + b.height)) + 7 };
    await drag(from, to);
    const selected = await page.locator('[data-node][aria-pressed=true]').evaluateAll(items => items.map(item => item.dataset.node));
    assert.ok(isDeepStrictEqual(selected.sort(), [...group.members].sort()));
    await shot('composite');

    checkpoint('replace-cancel');
    await replace('native', true, source.graph);
    assert.ok(await test('publish').isEnabled());
    assert.ok(sameDraft(source, await preview('composite')));
    checkpoint('replace-undo');
    const proposed = await replace('native', false, source.graph);
    await test('undo').click();
    assert.ok(sameDraft(source, await preview('composite')));
    await test('redo').click();
    const direct = await preview('native');
    assert.ok(isDeepStrictEqual(proposed.graph, direct.graph));
    checkpoint('reverse-replacement');
    const model = direct.plan.steps.native.split('/').at(-1);
    await node(model).click();
    const expanded = await replace('composite', false, direct.graph);
    const composite = await preview('composite');
    assert.ok(isDeepStrictEqual(composite.graph, expanded.graph));
    assert.ok(composite.graph.confirmed);
    await replace('native', false, composite.graph);
    await page.locator('[data-profile]').selectOption('chat');
    const final = await preview('native');
    assert.equal(final.plan.profile, 'chat');
    assert.equal(final.version, initial.version);
    assert.ok(final.plan.scope.includes('tools'));
    checkpoint('publish');
    const published = await request('POST', '/publish', () => test('publish').click());
    await test('status').filter({ hasText: '已发布' }).waitFor();
    assert.equal(published.version, final.version + 1);
    assert.equal(published.active.plan.digest, final.plan.digest);
    assert.equal(published.active.plan.profile, 'chat');
    assert.ok(sameDraft(published.active, final));
    await shot('published');
    checkpoint('phone');
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByRole('navigation', { name: '主导航' }).waitFor({ state: 'hidden' });
    await test('workbench').waitFor();
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1));
    await shot('phone');
    await page.setViewportSize({ width: 1560, height: 1000 });
    await page.getByRole('navigation', { name: '主导航' }).waitFor();
    await test('workbench').waitFor();
    assert.equal(results.pageErrors, 0);
    results.version = published.version;
    results.digest = published.active.plan.digest;
    results.mapping = proposed.mapping.length;
    results.impacts = proposed.impacts.map(item => item.status);
    checkpoint('done');
    return results;
  } catch (error) {
    throw failure(stage, error, results);
  } finally {
    page.off('response', record);
    page.off('pageerror', countError);
    const safe = JSON.stringify({ ...results, stage });
    if (directory) writeFileSync(join(directory, 'editor.json'), safe);
    else process.stdout.write(safe + '\n');
  }
}
