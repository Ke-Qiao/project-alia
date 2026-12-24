import type { Metadata } from 'next';

import { CompanionSettings } from '@/components/views/settings-views';

export const metadata: Metadata = { title: '主动陪伴 · Alia' };

export default function Page() {
  return <CompanionSettings />;
}
