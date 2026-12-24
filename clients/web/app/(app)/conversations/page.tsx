import type { Metadata } from 'next';

import { ConversationsView } from '@/components/views/conversations-view';

export const metadata: Metadata = { title: '对话 · Alia' };

export default function ConversationsPage() {
  return <ConversationsView />;
}
