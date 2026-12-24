import type { Metadata } from 'next';
import { Suspense } from 'react';

import PageLoading from '@/app/(app)/loading';
import { PersonaView } from '@/components/views/persona-view';

export const metadata: Metadata = { title: '人格 · Alia' };

export default function PersonaPage() {
  return (
    <Suspense fallback={<PageLoading />}>
      <PersonaView />
    </Suspense>
  );
}
