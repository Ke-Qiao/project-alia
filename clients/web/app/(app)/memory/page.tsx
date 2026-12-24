import type { Metadata } from 'next';

import { MemoryView } from '@/components/views/memory-view';

export const metadata: Metadata = { title: '记忆 · Alia' };

export default function MemoryPage() {
  return <MemoryView />;
}
