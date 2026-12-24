import type { Metadata } from 'next';

import { MembersSettings } from '@/components/views/settings-views';

export const metadata: Metadata = { title: '成员与访问 · Alia' };

export default function Page() {
  return <MembersSettings />;
}
