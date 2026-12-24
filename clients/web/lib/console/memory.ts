import type { MemoryPrivacyResponse } from '@/lib/api/generated/types.gen';
import type { PreviewState } from '@/lib/preview/data';

// The list endpoint clamps to 500 and does not return a total or a cursor.
export const MEMORY_LIMIT = 500;

const CAPTURE = { none: '关闭', explicit_tool_only: '仅手动指令', llm_selected: '自动提炼' };

export function memoryMode(privacy: MemoryPrivacyResponse | undefined, preview: PreviewState['memorySettings'] | undefined, now: number) {
  if (!privacy && !preview) return;
  if (privacy && !privacy.enabled) return '关闭';
  const until = preview?.pausedUntil ?? privacy?.paused_until;
  if (until && Date.parse(until) > now) return '已暂停';
  if (preview) return { off: CAPTURE.none, manual: CAPTURE.explicit_tool_only, auto: CAPTURE.llm_selected }[preview.mode];
  return privacy && CAPTURE[privacy.capture_mode];
}

export function memorySubtitle(count: number | undefined, mode: string | undefined, limited: boolean) {
  const amount = count === undefined ? undefined : `${limited ? '已载入' : '共'} ${count} 条`;
  return [amount, mode].filter(Boolean).join(' · ') || undefined;
}

interface SearchableMemory {
  category: string,
  content: string,
  sensitive: boolean,
  status?: string,
  visibility?: string,
  replaced?: boolean,
  tags: string[]
}

/** Collapsing identical text must not hide differences in category, status or privacy. */
export function filterMemories<T extends SearchableMemory>(entries: T[], category: string, query: string, collapse: boolean) {
  const needle = query.trim().toLowerCase();
  const seen = new Set<string>();
  return entries.filter(entry => {
    if (category !== 'all' && category !== entry.category) return false;
    if (needle && !entry.content.toLowerCase().includes(needle) && !entry.tags.some(tag => tag.toLowerCase().includes(needle))) return false;
    if (!collapse) return true;
    const key = JSON.stringify([entry.content.trim(), entry.category, entry.sensitive, entry.visibility, entry.status, entry.replaced]);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}
