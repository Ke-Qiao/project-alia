import type { Metadata } from 'next';

import { DeviceSettings } from '@/components/views/settings-views';

export const metadata: Metadata = { title: '设备设置 · Alia' };

export default function Page() {
  return <DeviceSettings />;
}
