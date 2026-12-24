import type { Metadata } from 'next';

import { PresenceView } from '@/components/views/presence-view';

export const metadata: Metadata = { title: '现场 · Alia' };

export default function PresencePage() {
  return <PresenceView />;
}
