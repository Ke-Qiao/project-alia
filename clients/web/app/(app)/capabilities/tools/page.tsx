import type { Metadata } from 'next';
import { Suspense } from 'react';

import PageLoading from '@/app/(app)/loading';
import { ToolsView } from '@/components/views/capabilities-views';

export const metadata: Metadata = { title: '工具 · Alia' };

export default function Page() {
  return (
    <Suspense fallback={<PageLoading />}>
      <ToolsView />
    </Suspense>
  );
}
