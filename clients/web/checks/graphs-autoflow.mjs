// Called from the same disposable Chromium fixture as onboarding. The only
// evidence returned to Rust consists of public test IDs and observed counts.
import assert from 'node:assert/strict';

const graphApi = '/api/v1/graphs';
const readBinding = (graph, kind) => graph.nodes.find(node => node.kind === kind);
const test = (page, name) => page.getByTestId('graph-' + name);
const card = (page, name) => page.locator('[data-node="' + name + '"]');

async function request(page, method, path, action) {
  const [response] = await Promise.all([
    page.waitForResponse(r => new URL(r.url()).pathname === path && r.request().method() === method), action()
  ]);
  assert.equal(response.status(), 200);
  return response.json();
}

async function openEditor(page) {
  const state = await request(page, 'GET', graphApi, () => page.goto('/capabilities/graphs'));
  await test(page, 'workbench').waitFor();
  return state;
}

async function preview(page) {
  const state = await request(page, 'POST', graphApi + '/preview', () => test(page, 'preview').click());
  assert.ok(state.preview_digest && state.plan);
  await test(page, 'digest').filter({ hasText: state.plan.digest }).waitFor();
  return state;
}

async function publish(page) {
  const proposed = await preview(page);
  const result = await request(page, 'POST', graphApi + '/publish', () => test(page, 'publish').click());
  await test(page, 'status').filter({ hasText: '已发布' }).waitFor();
  assert.equal(result.active.plan.digest, proposed.plan.digest);
  assert.deepEqual(result.active.graph, proposed.graph);
  assert.deepEqual(result.active.layout, proposed.layout);
  return result;
}

async function observe(page, id) {
  const panel = page.getByRole('region', { name: '只读回放' });
  const select = panel.getByLabel('选择回放轮次');
  await select.waitFor();
  if (await select.inputValue() !== id) await select.selectOption(id);
  const observed = page.waitForResponse(r => new URL(r.url()).pathname.endsWith('/' + id) && r.request().method() === 'GET');
  await panel.getByRole('button', { name: '刷新记录' }).click();
  const response = await observed;
  assert.equal(response.status(), 200);
  const replay = await response.json();
  assert.ok(replay.selection?.selected);
  assert.equal(Object.hasOwn(replay.selection, 'excluded'), false);
  await panel.getByTestId('replay-selection').filter({ hasText: 'v' + replay.version + ' ·' }).first().waitFor();
  return replay;
}

async function replace(page, target, apply) {
  const proposal = await request(page, 'POST', graphApi + '/replace', () => page.getByTestId('replace-' + target).click());
  const dialog = page.getByRole('dialog');
  await dialog.waitFor();
  if (target === 'native') {
    assert.ok(!proposal.graph);
    assert.equal(proposal.diagnostics[0].code, 'required_transcript');
    assert.ok(await page.getByTestId('replace-apply').isDisabled());
  } else {
    assert.equal(proposal.diagnostics.length, 0);
    assert.equal(proposal.mapping.length, 7);
    assert.ok(proposal.mapping.some(edge => edge.from === 'transcribe' && edge.to === 'journal'));
    assert.equal(await dialog.locator('table').first().locator('tbody tr').count(), proposal.mapping.length);
    assert.equal(proposal.impacts.find(item => item.item === '独立转写').status, 'preserve');
  }
  if (apply) {
    await page.getByTestId('replace-confirm').check();
    await page.getByTestId('replace-apply').click();
  } else {
    await page.getByTestId('replace-cancel').click();
  }
  await dialog.waitFor({ state: 'detached' });
  return proposal;
}

async function diary(page, first, second) {
  await test(page, 'template').selectOption('composite');
  await card(page, 'summarize').press('Enter');
  await page.locator('[data-profile="summarize"]').selectOption(second);
  await card(page, 'transcribe').press('Enter');
  await page.locator('[data-profile="transcribe"]').selectOption(first);
  await page.locator('[data-add="journal"]').press('Enter');
  await card(page, 'journal').waitFor();
  await page.locator('[data-port="transcribe.derived"][data-direction="out"]').press('Enter');
  await page.locator('[data-port="journal.transcript"][data-direction="in"]').press('Enter');
  await test(page, 'confirmed').check();
  const source = await publish(page);
  const journal = source.graph.edges.find(edge => edge.to === 'journal');
  assert.ok(journal && journal.from === 'transcribe');
  await card(page, 'transcribe').press('Enter');
  await card(page, 'transcribe').press('Delete');
  await page.getByRole('alert').filter({ hasText: '日记仍依赖转写' }).waitFor();
  await card(page, 'transcribe').waitFor();
  await page.getByRole('button', { name: 'composite · 选中 6 项' }).click();
  await replace(page, 'native', false);
  const cancelled = await replace(page, 'answer', false);
  const afterCancel = await preview(page);
  assert.deepEqual(afterCancel.graph, source.graph);
  assert.equal(afterCancel.revision, source.revision);
  const proposal = await replace(page, 'answer', true);
  assert.deepEqual(proposal, cancelled);
  await test(page, 'undo').click();
  const afterUndo = await preview(page);
  assert.deepEqual(afterUndo.graph, source.graph);
  assert.deepEqual(afterUndo.layout, source.layout);
  await test(page, 'redo').click();
  await card(page, 'native').press('Enter');
  const profile = page.locator('[data-profile="native"]');
  assert.equal(await profile.inputValue(), second);
  await profile.selectOption('');
  await test(page, 'confirmed').check();
  const restored = await publish(page);
  assert.equal(restored.active.plan.bindings.native.fixed, false);
  assert.equal(restored.active.plan.bindings.transcribe.fixed, true);
  assert.deepEqual(readBinding(restored.graph, 'transcribe'), readBinding(source.graph, 'transcribe'));
  assert.deepEqual(restored.graph.edges.find(edge => edge.id === journal.id), journal);
  assert.deepEqual(restored.graph.edges, proposal.graph.edges);
  return proposal.mapping.length;
}

export async function run(page, { files }) {
  const { activate, chat } = await import('./autoflow.mjs');
  let graphActions = 0;
  let replacements = 0;
  let editorOpened = false;
  page.on('request', r => {
    const path = new URL(r.url()).pathname;
    if (path === '/capabilities/graphs' && r.isNavigationRequest()) editorOpened = true;
    if (path === graphApi + '/replace') replacements++;
  });
  await page.addInitScript(() => {
    if (location.pathname !== '/capabilities/graphs') return;
    let actions = 0;
    const record = () => { document.documentElement.dataset.actions = String(++actions); };
    window.addEventListener('click', record, { capture: true });
    window.addEventListener('keydown', e => { if (e.key === 'Delete' || e.key.startsWith('Arrow')) record(); }, { capture: true });
    window.addEventListener('change', e => { if (e.target instanceof HTMLSelectElement) record(); }, { capture: true });
  });
  const count = async () => Number(await page.locator('html').getAttribute('data-actions'));
  const { id: first } = await activate(page, 'first', 'A');
  await chat(page, 'first graph turn');
  assert.equal(editorOpened, false);
  const initial = await openEditor(page);
  assert.equal(initial.version, 2);
  assert.equal(initial.active.plan.bindings.native.fixed, false);
  await card(page, 'native').press('ArrowRight');
  await page.getByTestId('split-text').click();
  await page.locator('[data-profile="native.text"]').selectOption(first);
  const pinned = await publish(page);
  assert.equal(pinned.version, 3);
  assert.equal(pinned.active.plan.bindings.native_text.fixed, true);
  assert.deepEqual(pinned.active.plan.bindings.native_text.candidates, [first]);
  assert.ok(pinned.layout.positions.native);
  await card(page, 'turn').press('Enter');
  await card(page, 'turn').press('Delete');
  await card(page, 'turn').waitFor({ state: 'detached' });
  const draft = await request(page, 'PUT', graphApi, () => test(page, 'save').click());
  await test(page, 'status').filter({ hasText: '草稿已保存' }).waitFor();
  assert.equal(draft.graph.entry, '');
  graphActions += await count();
  const { id: second, preview: addition } = await activate(page, 'second', 'B');
  assert.equal(addition.after, first);
  assert.ok(addition.added.includes('video_audio'));
  const disabled = await request(page, 'POST', '/api/v1/deployment/preview', () => page.getByTestId('disable-' + first).click());
  assert.equal(disabled.can_apply, false);
  assert.deepEqual(disabled.references, ['native/纯文字']);
  await page.getByTestId('autoflow-preview').filter({ hasText: 'native/纯文字' }).waitFor();
  const text = await chat(page, 'fixed graph turn');
  await chat(page, 'video graph turn', files[1]);
  const state = await openEditor(page);
  assert.equal(state.version, 4);
  assert.deepEqual(state.graph, draft.graph);
  assert.deepEqual(state.layout, draft.layout);
  assert.deepEqual(state.active.graph, pinned.active.graph);
  assert.deepEqual(state.active.layout, pinned.active.layout);
  assert.deepEqual(state.active.plan.bindings.native_text, pinned.active.plan.bindings.native_text);
  assert.deepEqual(state.active.plan.bindings.native.candidates, [first, second]);
  const boundary = await diary(page, first, second);
  assert.equal(replacements, 3);
  graphActions += await count();
  const audio = await chat(page, 'journal graph turn', files[2]);
  await openEditor(page);
  await test(page, 'replay').click();
  const latest = await observe(page, audio.turn_id);
  assert.equal(latest.model_requests, 2);
  assert.equal(latest.events.filter(e => e.phase === 'journal_consumed').length, 1);
  assert.equal(latest.events.filter(e => e.phase === 'model' && e.path === latest.graph.steps.transcribe).length, 1);
  assert.equal(latest.conversion_selections[0].selected, first);
  const old = await observe(page, text.turn_id);
  assert.equal(old.version, 4);
  assert.equal(old.selection.selected, first);
  assert.equal(old.selection.node, 'native_text');
  assert.equal(old.selection.reason, 'fixed');
  await page.getByTestId('replay-timeline').getByText('固定部署', { exact: false }).waitFor();
  graphActions += await count();
  return { graphActions, replacements, references: disabled.references, boundary, oldReason: old.selection.reason };
}
