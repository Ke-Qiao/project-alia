import type { Metadata } from 'next';

import { ServiceDetailView } from '@/components/views/capabilities-views';

export const metadata: Metadata = { title: '外部服务 · Alia' };

export default async function Page({ params }: { params: Promise<{ id: string }> }) {
  const { id } = await params;
  return <ServiceDetailView id={decodeURIComponent(id)} />;
}
