import type { Metadata } from 'next';
import { Suspense } from 'react';

import PageLoading from '@/app/(app)/loading';
import { SkillsView } from '@/components/views/capabilities-views';

export const metadata: Metadata = { title: '技能 · Alia' };

export default function Page() {
  return (
    <Suspense fallback={<PageLoading />}>
      <SkillsView />
    </Suspense>
  );
}
