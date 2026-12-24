import assert from 'node:assert/strict';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

import { THEME_STORAGE_KEY, themeBootScript } from './theme-bootstrap.ts';

function initialTheme(stored, systemDark, blocked = false) {
  const classes = new Set();
  runInNewContext(themeBootScript, {
    document: { documentElement: { classList: { toggle(name, dark) { if (dark) classes.add(name); } } } },
    matchMedia: () => ({ matches: systemDark }),
    localStorage: {
      getItem(key) {
        if (blocked) throw new Error('storage unavailable');
        return key === THEME_STORAGE_KEY ? stored : null;
      }
    }
  });
  return classes.has('dark') ? 'dark' : 'light';
}

test('the pre-paint script respects explicit appearance and falls back to the OS without storage', () => {
  assert.equal(initialTheme(null, true), 'dark');
  assert.equal(initialTheme('light', true), 'light');
  assert.equal(initialTheme('dark', false), 'dark');
  assert.equal(initialTheme('bad preference', false), 'light');
  assert.equal(initialTheme('light', true, true), 'dark');
});
