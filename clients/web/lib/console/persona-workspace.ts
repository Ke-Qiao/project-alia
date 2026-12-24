'use client';

import { getMyPersona, getPersonaCatalog, listPersonaDrafts, publishPersonaDraft, savePersonaDraft, updateMyPersona } from '@/lib/api/generated';
import { useSession } from '@/lib/auth/session';
import { ApiError, isRetryableError } from '@/lib/api-error';
import { indexBy } from '@/lib/collections';
import { useData, useMutation } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';
import { EXAMPLE_QUESTION } from '@/lib/preview/data';
import type { Persona, PersonaScope, PersonaVersion } from '@/lib/preview/data';
import { previewActions, usePreview } from '@/lib/preview/store';
import type { DraftInput } from '@/lib/preview/store';

interface StoredVersion extends PersonaVersion {
  id?: string,
  name?: string,
  summary?: string,
  visibility?: string
}

export interface StoredPersona extends Persona {
  versions: StoredVersion[],
  baseVersionId?: string,
  proposedVersion?: number
}

export interface PersonaWorkspace {
  personas: StoredPersona[],
  current: { personaId: string, version: number },
  currentLabel?: string,
  question: string,
  canAuthor: boolean,
  switchPersona: (id: string, version: number) => Promise<void>,
  saveDraft: (input: DraftInput, id: string, baseVersionId?: string) => Promise<string>,
  publishDraft: (id: string, scope: PersonaScope, changeNote?: string) => Promise<{ id: string, version: number, current?: string }>
}

export function usePersonaWorkspace() {
  const preview = usePreview();
  const role = useSession()?.user.role;
  const canAuthor = role === 'admin' || role === 'maintainer';
  const query = mockEnabled ? null : {};
  const catalog = useData(getPersonaCatalog, query);
  const drafts = useData(listPersonaDrafts, query);
  const active = useData(getMyPersona, query);
  const switchPersona = useMutation(updateMyPersona);
  const saveDraft = useMutation(savePersonaDraft);
  const publishDraft = useMutation(publishPersonaDraft);
  const noDefault = active.error instanceof ApiError && active.error.status === 404;
  const error = catalog.error ?? drafts.error ?? (noDefault ? undefined : active.error);
  const retry = () => Promise.all([catalog.mutate(), drafts.mutate(), active.mutate()]);
  let state: PersonaWorkspace | undefined;
  if (preview) {
    const current = indexBy(preview.personas, persona => persona.id).get(preview.current.personaId);
    state = {
      canAuthor, personas: preview.personas, current: preview.current, question: EXAMPLE_QUESTION,
      currentLabel: current && `「${current.name}」v${preview.current.version}`,
      switchPersona: (id, version) => previewActions.switchPersona(id, version),
      saveDraft: (values, id) => previewActions.saveDraft(values, preview.personas.some(p => p.id === id) ? id : undefined),
      async publishDraft(id, scope, changeNote) {
        await previewActions.publishDraft(id, scope, changeNote);
        return { id, version: 1, current: current && `${current.name} v${preview.current.version}` };
      }
    };
  } else if (!mockEnabled && catalog.data && drafts.data && (noDefault || active.data) && (!error || isRetryableError(error))) {
    const groups = new Map<string, StoredPersona>();
    catalog.data.versions.forEach(entry => {
      let persona = groups.get(entry.persona_id);
      if (!persona) {
        persona = { id: entry.persona_id, name: entry.fields.name, summary: entry.fields.summary ?? '', description: entry.fields.summary ?? '', versions: [] };
        groups.set(persona.id, persona);
      }
      persona.versions.push({ id: entry.id, version: entry.version, name: entry.fields.name, summary: entry.fields.summary ?? '',
        changeNote: entry.change_note ?? undefined, visibility: entry.visibility,
        publishedAt: entry.published_at, example: entry.example ?? null, guidance: entry.fields.guidance, greeting: entry.fields.greeting, voice: entry.fields.voice });
    });
    const versions = new Map(catalog.data.versions.map(v => [v.id, v]));
    const privateDrafts: StoredPersona[] = drafts.data.map(({ id, base_version_id, fields }) => ({
      id, baseVersionId: base_version_id ?? undefined, proposedVersion: (versions.get(base_version_id ?? '')?.version ?? 0) + 1,
      name: fields.name, summary: fields.summary ?? '', description: fields.summary ?? '', versions: [],
      draft: { guidance: fields.guidance ?? '', example: fields.example || null, greeting: fields.greeting ?? '', voice: fields.voice ?? '' }
    }));
    state = {
      canAuthor, personas: [...groups.values(), ...privateDrafts], question: catalog.data.example_question,
      current: { personaId: active.data?.persona_id ?? '', version: active.data?.version ?? 0 },
      currentLabel: active.data && `「${active.data.display_name}」v${active.data.version}`,
      async switchPersona(id, version) {
        const target = groups.get(id)?.versions.find(v => v.version === version);
        if (!target?.id) throw new Error('找不到这个版本。');
        const result = await switchPersona.trigger({ body: { persona_id: id, version_id: target.id } });
        await active.mutate(result, { revalidate: false });
      },
      async saveDraft(fields, id, baseVersionId) {
        const saved = await saveDraft.trigger({ path: { id }, body: { base_version_id: baseVersionId, fields } });
        await drafts.mutate(previous => [...(previous ?? []).filter(item => item.id !== id), saved], { revalidate: false });
        return saved.id;
      },
      async publishDraft(id, scope, changeNote) {
        const result = await publishDraft.trigger({ path: { id }, body: { visibility: scope, change_note: changeNote } });
        await Promise.all([catalog.mutate(), drafts.mutate(), active.mutate()]);
        return { id: result.published.persona_id, version: result.published.version,
          current: result.current ? `${result.current.fields.name} v${result.current.version}` : undefined };
      }
    };
  }
  return { state, error, retry, retrying: catalog.isValidating || drafts.isValidating || active.isValidating };
}
