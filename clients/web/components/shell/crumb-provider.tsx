'use client';

import { useMemo } from 'react';

import { createCrumbStore, CrumbContext } from './crumbs';

export function CrumbProvider({ children }: React.PropsWithChildren) {
  const store = useMemo(() => createCrumbStore(), []);
  return <CrumbContext value={store}>{children}</CrumbContext>;
}
