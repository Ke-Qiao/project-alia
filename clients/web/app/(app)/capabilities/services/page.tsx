import type { Metadata } from 'next';
import { Suspense } from 'react';

import PageLoading from '@/app/(app)/loading';
import { ServicesView } from '@/components/views/capabilities-views';

export const metadata: Metadata = { title: '外部服务 · Alia' };

export default function Page() {
  return (
    <Suspense fallback={<PageLoading />}>
      <ServicesView />
    </Suspense>
  );
}
