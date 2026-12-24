'use client';

import { useSyncExternalStore } from 'react';

import { mockEnabled } from '@/lib/mock';

/** The browser can prove that it is offline. An online event alone does not prove API health. */
export function apiOffline(): boolean {
  return !mockEnabled && typeof window !== 'undefined' && !navigator.onLine;
}

function subscribe(refresh: () => void) {
  window.addEventListener('offline', refresh);
  window.addEventListener('online', refresh);
  return () => {
    window.removeEventListener('offline', refresh);
    window.removeEventListener('online', refresh);
  };
}

export function useApiOffline(): boolean {
  return useSyncExternalStore<boolean | null>(subscribe, apiOffline, () => null) ?? false;
}
