import assert from 'node:assert/strict';
import { test } from 'node:test';

import { filterMemories, memoryMode, memorySubtitle } from './memory.ts';

test('the drawer and memory page report pauses until they expire, including for preview accounts', () => {
  const now = Date.parse('2026-12-21T15:00:00Z');
  const until = '2026-12-22T15:00:00Z';
  const live = { enabled: true, capture_mode: 'explicit_tool_only', paused_until: until };
  const preview = { mode: 'auto', pausedUntil: until };
  assert.equal(memoryMode(undefined, undefined, now), undefined);
  assert.equal(memoryMode(live, undefined, now), '已暂停');
  assert.equal(memoryMode(undefined, preview, now), '已暂停');
  assert.equal(memoryMode({ ...live, enabled: false }, undefined, now), '关闭');
  assert.equal(memoryMode(live, undefined, Date.parse(until)), '仅手动指令');
  assert.equal(memoryMode(undefined, preview, Date.parse(until)), '自动提炼');
  assert.equal(memorySubtitle(undefined, undefined, false), undefined);
  assert.equal(memorySubtitle(0, '自动提炼', false), '共 0 条 · 自动提炼');
  assert.equal(memorySubtitle(500, '已暂停', true), '已载入 500 条 · 已暂停');
});

test('search matches tags and content, preserving different categories and privacy levels when collapsing repeated text', () => {
  const row = { content: '阅读 Dune', category: 'experience', tags: ['沙丘'], sensitive: false };
  const items = [row, { ...row }, { ...row, sensitive: true }, { ...row, category: 'core' }, { ...row, replaced: true }];
  assert.deepEqual(filterMemories(items, 'experience', ' DUNE ', true), [row, items[2], items[4]]);
  assert.deepEqual(filterMemories(items, 'all', '沙丘', false), items);
  assert.deepEqual(filterMemories(items, 'core', '', true), [items[3]]);
  assert.deepEqual(filterMemories(items, 'core', '无关', true), []);
  const live = [{ ...row, status: 'active' }, { ...row, status: 'rejected' }, { ...row, status: 'active', visibility: 'internal' }];
  assert.deepEqual(filterMemories(live, 'all', '', true), live);
});
