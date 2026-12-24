import type { Metadata } from 'next';

import { ToolDetailView } from '@/components/views/capabilities-views';

export const metadata: Metadata = { title: '工具 · Alia' };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  const { id } = await params;
  return <ToolDetailView id={decodeURIComponent(id)} />;
}
