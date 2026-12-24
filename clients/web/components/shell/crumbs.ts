'use client';

import { createContext, use, useEffect, useSyncExternalStore } from 'react';

/** The page after the section name in the header breadcrumb, e.g. 动作 › 转头看你. */
export interface CrumbStore {
  get: () => string | null,
  set: (page: string | null) => void,
  subscribe: (listener: () => void) => () => void
}

export function createCrumbStore(): CrumbStore {
  let page: string | null = null;
  const listeners = new Set<() => void>();
  return {
    get: () => page,
    set(next) {
      if (next === page) return;
      page = next;
      listeners.forEach(listener => listener());
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    }
  };
}

/** Outside a CrumbProvider the breadcrumb is simply not shown. */
export const CrumbContext = createContext<CrumbStore>(createCrumbStore());

function useCrumbStore(): CrumbStore {
  return use(CrumbContext);
}

export function useCrumbPage(): string | null {
  const store = useCrumbStore();
  return useSyncExternalStore(store.subscribe, store.get, store.get);
}

/** Names the current page in the header breadcrumb while the calling component is mounted. */
export function usePageCrumb(page: string | null | undefined) {
  const store = useCrumbStore();
  useEffect(() => {
    store.set(page ?? null);
    return () => store.set(null);
  }, [page, store]);
}
