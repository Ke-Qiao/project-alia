'use client';

import { useMemo, useSyncExternalStore } from 'react';

import { sessionStore, useSession } from '@/lib/auth/session';
import { mockEnabled } from '@/lib/mock';
import { mockDataset } from '@/lib/mock/dataset';

import { createPreviewState, PREVIEW_VERSION } from './data';
import type { Persona, PersonaScope, PreviewState } from './data';

const STORAGE_KEY = 'alia.preview.state';

function load(): PreviewState {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    const parsed = raw ? JSON.parse(raw) as PreviewState : null;
    if (parsed?.version === PREVIEW_VERSION) {
      // Older previews persisted a pending OAuth step that could never finish.
      parsed.services.forEach((service) => {
        if (service.state === 'connecting') {
          service.state = 'reauthorize';
          service.stateNote = '上次模拟已中断，请重新授权';
        }
      });
      return parsed;
    }
  } catch {
    // Fall through to a fresh seed.
  }
  return createPreviewState(Date.now());
}

let state: PreviewState | null = null;
const listeners = new Set<() => void>();

function current(): PreviewState {
  state ??= load();
  return state;
}

function commit(next: PreviewState) {
  state = next;
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    // Keep the in-memory copy.
  }
  listeners.forEach(listener => listener());
}

function update(recipe: (draft: PreviewState) => void) {
  const next = structuredClone(current());
  recipe(next);
  commit(next);
}

function syncPreview(event: StorageEvent) {
  if (event.key !== STORAGE_KEY && event.key !== null) return;
  state = load();
  listeners.forEach(listener => listener());
}

function subscribe(listener: () => void) {
  if (mockEnabled && listeners.size === 0) window.addEventListener('storage', syncPreview);
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (listeners.size === 0) window.removeEventListener('storage', syncPreview);
  };
}

const getServerSnapshot = () => null;
const getClientSnapshot = () => (mockEnabled ? current() : null);

/**
 * Preview data for areas the server contract does not cover yet.
 * `null` outside mock mode: those screens then say they are not connected.
 */
export function usePreview(): PreviewState | null {
  const raw = useSyncExternalStore(subscribe, getClientSnapshot, getServerSnapshot);
  const user = useSession()?.user;
  return useMemo(() => (raw && user ? forMember(raw, user.id, user.role) : null), [raw, user]);
}

function forMember(raw: PreviewState, userId: string, role: string): PreviewState {
  const personas = raw.personas.filter(persona => personaVisible(persona, userId, role));
  const legacyAdmin = userId === mockDataset.accounts[0].user.id;
  const selected = raw.personaSelections?.[userId] ?? (legacyAdmin ? raw.current : null);
  const current = selected && personas.some(item => item.id === selected.personaId)
    ? selected
    : { personaId: 'gentle', version: 3 };
  const { memories, memorySettings } = memoryFor(raw, userId);
  return { ...raw, personas, current, memories, memorySettings };
}

// Existing browser data and seeded examples belong to the original demo account.
function memoryFor(state: PreviewState, userId: string) {
  if (userId === mockDataset.accounts[0].user.id) return state;
  return state.memberMemory?.[userId] ?? { memories: [], memorySettings: { mode: 'auto' as const, pausedUntil: null } };
}

function updateMemory(apply: (memory: Pick<PreviewState, 'memories' | 'memorySettings'>) => void) {
  return memberRequest(userId => update((draft) => {
    const memory = memoryFor(draft, userId);
    apply(memory);
    if (memory !== draft) (draft.memberMemory ??= {})[userId] = memory;
  }));
}

function personaVisible(persona: Persona, userId: string, role: string) {
  if (persona.draft) return (role === 'admin' || role === 'maintainer') && (persona.ownerId ?? mockDataset.accounts[0].user.id) === userId;
  return persona.scope !== 'staff' || role === 'admin' || role === 'maintainer';
}

/** Keep a delayed preview mutation tied to the account that started it. */
function memberRequest<T>(apply: (userId: string, role: string) => T, delay = 600): Promise<T> {
  const actor = sessionStore.get()?.user.id;
  return later(() => {
    const user = sessionStore.get()?.user;
    if (!user || user.id !== actor || window.aliaMock?.isOffline() || !navigator.onLine) throw new Error('请求未完成');
    return apply(user.id, user.role);
  }, delay);
}

function updateCapability(apply: (draft: PreviewState) => void, delay?: number) {
  return memberRequest((_, role) => {
    if (role !== 'admin' && role !== 'maintainer') throw new Error('只有管理员与维护者可以修改能力设置');
    update(apply);
  }, delay);
}

/** Simulates the server's latency so loading states are visible in mock mode. */
async function later<T>(fn: () => T, ms = 600): Promise<T> {
  await new Promise<void>((resolve) => {
    const timer = setTimeout(() => {
      clearTimeout(timer);
      resolve();
    }, ms);
  });
  return fn();
}

export interface DraftInput {
  name: string,
  summary: string,
  guidance: string,
  example: string,
  greeting: string,
  voice: string
}

export const previewActions = {
  switchPersona(personaId: string, version: number) {
    return memberRequest((userId, role) => update((draft) => {
      const persona = draft.personas.find(item => item.id === personaId);
      if (!persona || !personaVisible(persona, userId, role) || !persona.versions.some(item => item.version === version)) throw new Error('人格版本不可用');
      (draft.personaSelections ??= {})[userId] = { personaId, version };
    }));
  },
  saveDraft(input: DraftInput, id?: string) {
    return memberRequest((userId, role) => {
      if (role !== 'admin' && role !== 'maintainer') throw new Error('只有管理员与维护者可以编写人格草稿');
      const draftId = id ?? `draft-${crypto.randomUUID()}`;
      update((draft) => {
        const index = draft.personas.findIndex(item => item.id === draftId);
        const existing = draft.personas[index];
        if (!input.name.trim() || (id && (index < 0 || !existing.draft || !personaVisible(existing, userId, role)))) throw new Error('无法保存该草稿');
        const persona: Persona = {
          id: draftId,
          ownerId: userId,
          name: input.name.trim(),
          summary: input.summary.trim(),
          description: input.summary.trim() ? `${input.summary.trim()}。` : '',
          versions: [],
          draft: { guidance: input.guidance, example: input.example.trim() || null, greeting: input.greeting, voice: input.voice }
        };
        if (index === -1) draft.personas.push(persona);
        else draft.personas[index] = persona;
      });
      return draftId;
    }, 1200);
  },
  publishDraft(id: string, scope: PersonaScope, changeNote?: string) {
    return memberRequest((userId, role) => update((draft) => {
      const persona = draft.personas.find(item => item.id === id);
      if (!persona?.draft?.guidance.trim() || !personaVisible(persona, userId, role) || (role !== 'admin' && role !== 'maintainer')) throw new Error('无法发布该草稿');
      persona.versions = [{ version: 1, publishedAt: new Date().toISOString(), changeNote, ...persona.draft }];
      persona.scope = scope;
      delete persona.draft;
    }));
  },
  forgetMemory(id: string) {
    return updateMemory((draft) => {
      draft.memories = draft.memories.filter(item => item.id !== id);
    });
  },
  editMemory(id: string, content: string) {
    return updateMemory((draft) => {
      const entry = draft.memories.find(item => item.id === id);
      if (!entry) return;
      entry.content = content;
      entry.history.push({ title: '手动编辑', at: new Date().toISOString(), detail: '你在网页上修改了这条记忆' });
    });
  },
  setMemoryMode(mode: PreviewState['memorySettings']['mode']) {
    return updateMemory((draft) => {
      draft.memorySettings.mode = mode;
    });
  },
  pauseMemory(days: number | null) {
    return updateMemory((draft) => {
      draft.memorySettings.pausedUntil = days === null ? null : new Date(Date.now() + days * 86_400_000).toISOString();
    });
  },
  setToolEnabled(id: string, enabled: boolean) {
    return updateCapability((draft) => {
      const tool = draft.tools.find(item => item.id === id);
      if (!tool || (tool.state !== 'available' && tool.state !== 'disabled')) throw new Error('当前无法修改该工具');
      tool.state = enabled ? 'available' : 'disabled';
    }, 400);
  },
  setSkillEnabled(name: string, enabled: boolean) {
    return updateCapability((draft) => {
      (draft.skillEnabled ??= {})[name] = enabled;
    });
  },
  reauthorizeService(id: string) {
    return updateCapability((draft) => {
      const service = draft.services.find(item => item.id === id);
      if (service?.state !== 'reauthorize') throw new Error('当前无法重新授权该服务');
      service.state = 'available';
      service.stateNote = service.description;
      service.usableTools = service.tools.length;
      delete service.expiredAt;
    }, 1500);
  },
  reset() {
    commit(createPreviewState(Date.now()));
  }
};
