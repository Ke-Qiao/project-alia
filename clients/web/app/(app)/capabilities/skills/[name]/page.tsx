import type { Metadata } from 'next';

import { SkillDetailView } from '@/components/views/capabilities-views';

export const metadata: Metadata = { title: '技能 · Alia' };

export default async function Page({ params }: { params: Promise<{ name: string }> }) {
  const { name } = await params;
  return <SkillDetailView name={decodeURIComponent(name)} />;
}
