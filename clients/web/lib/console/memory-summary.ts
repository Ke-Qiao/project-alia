'use client';

import { getMemoryPrivacy, listMemories } from '@/lib/api/generated';
import { useData } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';
import { usePreview } from '@/lib/preview/store';

import { MEMORY_LIMIT, memoryMode, memorySubtitle } from './memory';
import { useNow } from './time';

/** The drawer needs only the rule. Read private entries only on the memory page. */
export function useMemorySummary(visible: boolean, includeCount = false) {
  const preview = usePreview();
  const now = useNow();
  const live = visible && !mockEnabled;
  const privacy = useData(getMemoryPrivacy, live ? {} : null);
  const records = useData(listMemories, live && includeCount ? { query: { limit: MEMORY_LIMIT } } : null);
  const count = preview?.memories.length ?? records.data?.length;
  const limited = !mockEnabled && count === MEMORY_LIMIT;
  const mode = memoryMode(privacy.error ? undefined : privacy.data, preview?.memorySettings, now);
  return { preview, records, privacy, limited, mode, subtitle: memorySubtitle(count, mode, limited) };
}
