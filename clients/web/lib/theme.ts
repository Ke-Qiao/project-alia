'use client';

import { useSyncExternalStore } from 'react';

import { THEME_STORAGE_KEY } from './theme-bootstrap';

export type Theme = 'light' | 'dark';

const listeners = new Set<() => void>();

function read(): Theme {
  return document.documentElement.classList.contains('dark') ? 'dark' : 'light';
}

function applyTheme(theme: Theme) {
  document.documentElement.classList.toggle('dark', theme === 'dark');
  listeners.forEach(listener => listener());
}

function onPreferenceChange(event: StorageEvent) {
  if (event.key !== THEME_STORAGE_KEY) return;
  const theme = event.newValue;
  if (theme === 'light' || theme === 'dark') applyTheme(theme);
}

export function setTheme(theme: Theme) {
  applyTheme(theme);
  try {
    window.localStorage.setItem(THEME_STORAGE_KEY, theme);
  } catch {
    // The choice still applies to this page.
  }
}

function subscribe(listener: () => void) {
  if (!listeners.size) window.addEventListener('storage', onPreferenceChange);
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (!listeners.size) window.removeEventListener('storage', onPreferenceChange);
  };
}

export function useTheme(): Theme {
  return useSyncExternalStore(subscribe, read, () => 'light');
}
