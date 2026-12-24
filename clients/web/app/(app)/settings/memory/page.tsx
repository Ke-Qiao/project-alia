import type { Metadata } from 'next';

import { MemorySettings } from '@/components/views/settings-views';

export const metadata: Metadata = { title: '记忆设置 · Alia' };

export default function Page() {
  return <MemorySettings />;
}
