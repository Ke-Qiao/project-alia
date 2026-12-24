'use client';

import { listMcp } from '@/lib/api/generated';
import { useData } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';
import type { PreviewState } from '@/lib/preview/data';

export function useServiceSummary(preview: PreviewState | null, visible = true) {
  const live = useData(listMcp, visible && !mockEnabled ? {} : null, { refreshInterval: 10000 });
  if (preview) {
    return {
      ready: preview.services.filter(service => service.state === 'available').length,
      needsAuthorization: preview.services.flatMap(service => (service.state === 'reauthorize' ? [service.name] : []))
    };
  }
  return {
    ready: live.data?.filter(service => service.state === 'ready').length,
    needsAuthorization: live.data?.flatMap(service => (service.state === 'reauthorize' ? [service.display_name] : [])) ?? []
  };
}
