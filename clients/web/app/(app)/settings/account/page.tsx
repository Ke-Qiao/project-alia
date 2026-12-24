import type { Metadata } from 'next';

import { AccountSettings } from '@/components/views/settings-views';

export const metadata: Metadata = { title: '个人账号 · Alia' };

export default function Page() {
  return <AccountSettings />;
}
