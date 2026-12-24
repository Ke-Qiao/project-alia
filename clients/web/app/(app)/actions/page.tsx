import type { Metadata } from 'next';
import { Suspense } from 'react';

import PageLoading from '@/app/(app)/loading';
import { ActionsView } from '@/components/views/actions-view';

export const metadata: Metadata = { title: '动作 · Alia' };

export default function ActionsPage() {
  return (
    <Suspense fallback={<PageLoading />}>
      <ActionsView />
    </Suspense>
  );
}
