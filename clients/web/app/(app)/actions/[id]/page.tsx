import type { Metadata } from 'next';

import { ActionDetailView } from '@/components/views/action-detail-view';

export const metadata: Metadata = { title: '动作 · Alia' };

export default async function ActionDetailPage({ params }: { params: Promise<{ id: string }> }) {
  const { id } = await params;
  return <ActionDetailView id={id} />;
}
