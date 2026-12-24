'use client';

import { CpuIcon, LightbulbIcon, Volume2Icon, ZapIcon } from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import { useCallback, useMemo, useSyncExternalStore } from 'react';
import { useSWRConfig } from 'swr';
import { isTayoriKey } from 'tayori';

import { toastManager } from '@/components/ui/toast';
import { ApiError, describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { cancelEffect, confirmEffect, getBoundDeviceStatus, getEffect, listConversations, listEffects, listEmbodimentOperations } from '@/lib/api/generated';
import type { EffectRecord, GetEffectData } from '@/lib/api/generated/types.gen';
import { sessionStore, useSession } from '@/lib/auth/session';
import { apiOffline, useApiOffline } from '@/lib/console/network';
import { useClient, useData, useMutation } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';
import { demoTurnNumber, MOCK_CONVERSATION_ID } from '@/lib/mock/dataset';

import { actionPhase, approvalRemaining, approvalRestriction, completionText, deviceAcknowledged, devicePhase, matchesDecision, mergeDecision, needsOperation, observeEffect, physicalToolName } from './action-evidence';
import type { ActionPhase, ActionRecord, Decision } from './action-evidence';
import { presentAction } from './action-presentation';
import type { ActionPresentation } from './action-presentation';
import { formatClock, formatClockSeconds, formatDuration } from './time';

export { actionPhase, approvalRemaining, completionText, HISTORY_PHASES, RUNNING_PHASES } from './action-evidence';
export type { ActionPhase } from './action-evidence';
export type { ActionFact } from './action-presentation';

const ICONS = { cpu: CpuIcon, light: LightbulbIcon, volume: Volume2Icon, other: ZapIcon };

export interface ActionView extends Omit<ActionPresentation, 'icon'> {
  id: string,
  record: ActionRecord,
  /** The unmodified API record is kept separate from the live device observation. */
  original: EffectRecord,
  icon: LucideIcon,
  sourceLabel: string | null,
  sourceTurn?: number,
  conversationId: string | null,
  stale: boolean
}

export function toActionView(original: EffectRecord, conversationTitles: ReadonlyMap<string, string>, operations: unknown[] = [], stale = false): ActionView {
  // Only the static preview contains a stopped example inline, without the operation API.
  const record = mockEnabled
    ? { ...original, previewStopped: original.status === 'cancelled' && original.completion?.status === 'succeeded' && completionText(original) === '设备已确认停稳' }
    : observeEffect(original, operations);
  const presentation = presentAction(record, mockEnabled, physicalToolName(record.tool_name));
  const conversationTitle = record.conversation_id ? conversationTitles.get(record.conversation_id) : undefined;
  return {
    ...presentation,
    id: record.effect_id,
    original,
    record,
    stale,
    icon: ICONS[presentation.icon],
    sourceLabel: conversationTitle ? `对话「${conversationTitle}」` : null,
    sourceTurn: mockEnabled && record.conversation_id === MOCK_CONVERSATION_ID ? demoTurnNumber(record.effect_id) : undefined,
    conversationId: record.conversation_id ?? null
  };
}

export function latestCompletion(views: ActionView[], now: number) {
  // The server orders requests by creation time. A delayed receipt can arrive later.
  let latestIndex = -1;
  let lastTime = -Infinity;
  for (let i = 0, len = views.length; i < len; i++) {
    const view = views[i];
    if (actionPhase(view.record, now) !== 'succeeded') continue;
    const updated = view.record.operation?.stoppedAt ?? Date.parse(view.record.updated_at);
    if (updated > lastTime) {
      latestIndex = i;
      lastTime = updated;
    }
  }
  if (latestIndex >= 0) return views[latestIndex];
}

export function needsReceipt(view: ActionView): boolean {
  return devicePhase(view.record) === 'unknown';
}

export function expiryLabel(record: EffectRecord, now: number): string | null {
  const remaining = approvalRemaining(record, now);
  if (remaining === null) return null;
  return remaining > 0 ? `${formatDuration(remaining)}后过期` : '已过期';
}

export function withExpiry(text: string, record: EffectRecord, now: number): string {
  const label = expiryLabel(record, now);
  return label ? `${text}（${label}）` : text;
}

export function outcomeLine(view: ActionView, phase: ActionPhase): string {
  const { record } = view;
  const at = formatClock(record.operation?.stoppedAt ?? record.updated_at);
  const detail = completionText(record);
  switch (phase) {
    case 'succeeded': return [`${at} 已完成`, detail].filter(Boolean).join(' · ');
    case 'stopped': return [`${at} 已停止`, detail].filter(Boolean).join(' · ');
    case 'cancelled': return `${at} 执行请求已取消`;
    case 'rejected': return `${at} 审批未通过 · 指令未下发`;
    case 'expired': return `${formatClock(record.approval_expires_at ?? record.created_at)} 审批已过期 · 指令未下发`;
    case 'failed': return detail ? `执行失败：${detail}` : `${at} 执行失败`;
    case 'unknown': return detail ? `结果未确认：${detail}` : `${at} 结果未确认，尚无最终回执`;
    case 'dispatched': return detail && record.operation ? detail : `${at} ${mockEnabled ? '已下发' : '服务端已开始处理'} · 等待${view.kind.physical ? '设备回执' : '执行结果'}`;
    case 'queued': return '服务端已记录请求，等待处理';
    case 'approved': return `${formatClock(record.approved_at ?? record.updated_at)} 已批准 · 等待下发`;
    default: return view.summary;
  }
}

export type StepState = 'done' | 'active' | 'pending' | 'failed';

export interface ProgressStep {
  title: string,
  description: string,
  state: StepState,
  time: string | null
}

/** Only show milestones the service or the device has actually reported. */
export function progressSteps(view: ActionView, phase: ActionPhase): ProgressStep[] {
  const { record, target } = view;
  const approvedAt = record.approved_at ? formatClockSeconds(record.approved_at) : null;
  const at = formatClockSeconds(record.operation?.stoppedAt ?? record.updated_at);
  const steps: ProgressStep[] = [];
  if (approvedAt) steps.push({ title: record.approval_kind === 'automatic' ? '自动批准' : '已批准', description: '审批已记录', state: 'done', time: approvedAt });
  // The demo can only time out an already dispatched command. It never confirms receipt or a physical stop.
  if (mockEnabled && phase === 'unknown' && approvedAt && record.tool_name === 'embodiment_neck_start' && record.completion?.status === 'unknown' && record.completion.reason.includes('超时')) {
    steps.push(
      { title: '已下发', description: `指令已发送至${target}`, state: 'done', time: null },
      { title: '等待接收', description: '尚未收到设备接收确认', state: 'pending', time: null },
      { title: '回执超时', description: '未收到最终执行结果', state: 'active', time: at },
      { title: '等待确认停稳', description: '请查询原动作，避免重复下发', state: 'pending', time: null }
    );
    return steps;
  }
  if (phase === 'unknown' || phase === 'cancelled' || phase === 'rejected' || phase === 'failed') {
    steps.push({ title: phase === 'unknown' ? '结果未确认' : '执行结果', description: outcomeLine(view, phase), state: phase === 'unknown' ? 'active' : (phase === 'failed' ? 'failed' : 'done'), time: at });
    if (needsReceipt(view)) steps.push({ title: view.kind.physical ? '等待设备确认' : '等待执行结果', description: '请查询原动作，避免重复下发。', state: 'pending', time: null });
    return steps;
  }
  if (!approvedAt) steps.push({ title: '执行请求', description: '服务端已记录请求', state: 'done', time: formatClockSeconds(record.created_at) });
  const processing = phase !== 'approved' && phase !== 'queued';
  const finished = phase === 'succeeded' || phase === 'stopped';
  steps.push({
    title: mockEnabled ? '指令下发' : '服务端处理',
    description: processing ? (mockEnabled ? `指令已发送至${target}` : '服务端已开始处理请求') : '等待服务端处理',
    state: processing ? 'done' : 'active',
    time: phase === 'dispatched' && record.status === 'dispatched' ? at : null
  });
  if (view.kind.physical && (mockEnabled || record.operation !== undefined)) {
    const received = mockEnabled ? finished : deviceAcknowledged(record);
    const stopping = record.operation?.status === 'cancelling';
    const settled = finished && !received;
    let description = '等待设备确认接收指令';
    if (settled) description = '原动作已确认停稳';
    else if (received) description = '设备已接收指令';
    else if (stopping) description = '已申请停止，设备接收待确认';
    steps.push({
      title: settled ? '设备状态' : '设备接收',
      description,
      state: received || settled ? 'done' : (processing ? 'active' : 'pending'),
      time: processing && !received && !settled ? '等待中' : null
    });
  }
  steps.push({
    title: '最终回执',
    description: completionText(record) ?? (finished ? '服务端已记录动作结果' : '等待执行结果'),
    state: finished ? 'done' : 'pending',
    time: finished ? at : null
  });
  return steps;
}

const REFRESH_MS = 5000;

export function accessLost(error: unknown) {
  return error instanceof ApiError && (error.status === 401 || error.status === 403 || error.status === 404);
}

const PAGE_SIZE = 100;

export function useActions(before?: string) {
  const userId = useSession()?.user.id;
  const offline = useApiOffline();
  const effects = useData(listEffects, { query: before ? { limit: PAGE_SIZE, before } : { limit: PAGE_SIZE } }, { refreshInterval: REFRESH_MS });
  const conversations = useData(listConversations, { query: { limit: 500 } });
  const data = useMemo(() => (accessLost(effects.error) ? undefined : effects.data?.filter(item => item.key.user_id === userId)), [effects.data, effects.error, userId]);
  const physical = !mockEnabled && data?.some(needsOperation);
  const observations = useData(listEmbodimentOperations, physical ? { query: { limit: 100 } } : null, { refreshInterval: REFRESH_MS });
  const titles = useMemo(() => new Map(accessLost(conversations.error) ? [] : (conversations.data ?? []).map(item => [item.id, item.title])), [conversations.data, conversations.error]);
  const operations = observations.error === undefined ? observations.data : undefined;
  const stale = offline || effects.error !== undefined;
  const views = useMemo(() => (data ?? []).map(record => toActionView(record, titles, operations, stale)), [data, stale, titles, operations]);
  const nextCursor = data?.length === PAGE_SIZE ? data.at(-1)?.effect_id : undefined;
  return { ...effects, data, views, titles, operations, offline, nextCursor };
}

/** Re-reads every cached API response; used after a write that several screens show. */
export function useRevalidateAll() {
  const { mutate } = useSWRConfig();
  return useCallback(() => mutate(isTayoriKey), [mutate]);
}

// Share the lock while the user moves between home, chat, the inbox and a detail page.
const decisions = new Map<string, Decision>();
const listeners = new Set<() => void>();
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function useActionDecision(view: ActionView) {
  const { mutate } = useSWRConfig();
  const role = useSession()?.user.role;
  const previewNeck = mockEnabled && view.record.tool_name === 'embodiment_neck_start';
  const device = useData(getBoundDeviceStatus, previewNeck ? {} : null);
  let restriction = approvalRestriction(view.record, role);
  if (!restriction && previewNeck && (device.error !== undefined || device.data?.online !== true)) {
    restriction = accessLost(device.error) ? '模拟设备未绑定，无法批准转头。' : '请先恢复模拟设备连接，再批准转头。';
  }
  const client = useClient();
  const confirm = useMutation(confirmEffect);
  const cancel = useMutation(cancelEffect);
  const busy = useSyncExternalStore(subscribe, () => decisions.get(view.id), () => null);

  async function decide(decision: Decision) {
    const actor = sessionStore.get()?.user;
    if (apiOffline() || view.stale || decisions.has(view.id) || actor?.id !== view.record.key.user_id) return false;
    if (decision === 'approve' && (restriction || approvalRestriction(view.record, actor.role))) return false;
    const phase = actionPhase(view.record, Date.now());
    if (phase !== (decision === 'withdraw' ? 'approved' : 'pending')) return false;
    decisions.set(view.id, decision);
    listeners.forEach(listener => listener());
    // Tayori keys identify the client, generated SDK method and request arguments.
    const related = (key: unknown) => Array.isArray(key) && isTayoriKey(key) && key[0] === client
      && (key[1] === listEffects || (key[1] === getEffect && (key[2] as GetEffectData | undefined)?.path.id === view.id));
    const sameActor = () => {
      const current = sessionStore.get()?.user;
      return current?.id === actor.id && current.role === actor.role && current.status === actor.status;
    };
    try {
      const path = { id: view.id };
      const result = decision === 'approve'
        ? await confirm.trigger({ path, body: { intent_digest: view.record.intent_digest } })
        : await cancel.trigger({ path });
      if (!sameActor()) return false;
      if (!matchesDecision(view.record, result, decision)) throw new ApiError(409, '审批响应与请求不符');
      // Keep a definitive response even if the next poll fails.
      await mutate(related, (previous: EffectRecord[] | EffectRecord | undefined) => {
        if (!previous) return previous;
        return Array.isArray(previous) ? previous.map(item => mergeDecision(item, result)) : mergeDecision(previous, result);
      }, { revalidate: false });
      if (!sameActor()) return false;
      const verb = decision === 'approve' ? '批准' : (result.approved_at ? '撤回' : '拒绝');
      toastManager.add({
        type: decision === 'approve' ? 'success' : 'info',
        title: `已${verb}「${view.title}」`,
        description: decision === 'approve' ? '执行进度将随服务端回执更新。' : '指令未下发。'
      });
      return true;
    } catch (error) {
      if (!sameActor()) return false;
      const conflict = error instanceof ApiError && error.status === 409;
      toastManager.add({
        type: 'error', title: conflict ? '动作状态已变化' : '未能确认操作结果',
        description: conflict ? '请核对本次请求的最新状态和参数。' : describeApiError(error, aliaApiUrl)
      });
      return false;
    } finally {
      // A conflict or a lost response leaves the old approval visible until the read finishes.
      try {
        if (sameActor()) await mutate(related);
      } finally {
        decisions.delete(view.id);
        listeners.forEach(listener => listener());
      }
    }
  }

  return {
    approve: () => decide('approve'), reject: () => decide('reject'), withdraw: () => decide('withdraw'), restriction,
    approving: busy === 'approve', rejecting: busy === 'reject', withdrawing: busy === 'withdraw'
  };
}
