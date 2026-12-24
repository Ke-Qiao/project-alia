import type { Metadata } from 'next';

import { ConversationsView } from '@/components/views/conversations-view';

export const metadata: Metadata = { title: '对话 · Alia' };

export default async function ConversationPage({ params }: { params: Promise<{ id: string }> }) {
  const { id } = await params;
  return <ConversationsView id={id} />;
}
