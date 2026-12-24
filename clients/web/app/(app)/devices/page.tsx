import type { Metadata } from 'next';

import { DeviceView } from '@/components/views/device-view';

export const metadata: Metadata = { title: '设备 · Alia' };

export default function DevicePage() {
  return <DeviceView />;
}
