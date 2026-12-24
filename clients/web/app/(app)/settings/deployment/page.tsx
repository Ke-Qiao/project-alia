import type { Metadata } from 'next';

import { DeploymentSettings } from '@/components/views/deployment-settings';

export const metadata: Metadata = { title: '模型部署 · Alia' };

export default function Page() {
  return <DeploymentSettings />;
}
