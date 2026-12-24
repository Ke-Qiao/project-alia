import type { Metadata } from 'next';

import { GraphWorkbench } from '@/components/graph/workbench';

export const metadata: Metadata = { title: '接线工作台 · Alia' };

export default function GraphPage() {
  return <GraphWorkbench />;
}
