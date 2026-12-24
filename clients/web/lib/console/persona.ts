'use client';

import { getMyPersona } from '@/lib/api/generated';
import { firstWhere } from '@/lib/collections';
import { useData } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';
import { usePreview } from '@/lib/preview/store';

export function useActivePersonaLabel(): string | undefined {
  const preview = usePreview();
  const live = useData(getMyPersona, mockEnabled ? null : {});
  if (!preview) return live.data && `${live.data.display_name} v${live.data.version}`;
  const persona = firstWhere(preview.personas, item => item.id === preview.current.personaId);
  return persona && `${persona.name} v${preview.current.version}`;
}
