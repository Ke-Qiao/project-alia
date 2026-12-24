import type { Metadata } from 'next';

import { CapabilitiesOverview } from '@/components/views/capabilities-views';

export const metadata: Metadata = { title: '能力 · Alia' };

export default function CapabilitiesPage() {
  return <CapabilitiesOverview />;
}
