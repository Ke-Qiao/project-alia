'use client';

import { getBoundDevice, getBoundDeviceStatus, getCompanionPolicy } from '@/lib/api/generated';
import type { CompanionMode } from '@/lib/api/generated/types.gen';
import { ApiError, isRetryableError } from '@/lib/api-error';
import { useData } from '@/lib/data';

import { actionPhase, RUNNING_PHASES, useActions } from './actions';
import type { ActionView } from './actions';
import { useApiOffline } from './network';
import { summarizeDevice } from './telemetry';
import type { DeviceSummary } from './telemetry';
import { compareTime, useNow } from './time';

export type { DeviceSummary } from './telemetry';

/** A positive device connection requires the live binding-status probe. */
export function useDevice(): DeviceSummary {
  const offline = useApiOffline();
  const info = useData(getBoundDevice, {}, { refreshInterval: 30000, shouldRetryOnError: isRetryableError });
  const probe = useData(getBoundDeviceStatus, {}, { refreshInterval: 15000, shouldRetryOnError: isRetryableError });
  const failed = probe.error instanceof ApiError ? probe.error.status : (probe.error === undefined ? undefined : 0);
  return summarizeDevice(info.error ? undefined : info.data, probe.data, offline ? 0 : failed);
}

export function deviceLine(name: string, online: boolean | null): string {
  if (online === true) return `${name} 已连接`;
  if (online === false) return `${name} 已离线`;
  return `${name} 状态未知`;
}

export const COMPANION_MODE_LABELS: Record<CompanionMode, string> = {
  disabled: '已关闭',
  shadow: '仅预演',
  enabled: '已启用'
};

/** What the sidebar, header and mobile top bar say about Alia right now. */
export function usePresence() {
  const now = useNow();
  const actions = useActions();
  const policy = useData(getCompanionPolicy, {}, { refreshInterval: 60000 });
  const device = useDevice();

  const companion = policy.error === undefined ? policy.data?.policy : undefined;

  const pending: ActionView[] = [];
  const running: ActionView[] = [];
  const unresolved: ActionView[] = [];
  for (let i = 0, len = actions.views.length; i < len; i++) {
    const view = actions.views[i];
    const phase = actionPhase(view.record, now);
    if (phase === 'pending') pending.push(view);
    else if (RUNNING_PHASES.has(phase)) running.push(view);
    else if (phase === 'unknown') unresolved.push(view);
  }
  pending.sort((a, b) => compareTime(a.record.approval_expires_at, b.record.approval_expires_at));

  let statusLine = '静默待命中';
  if (actions.offline) statusLine = '网络已断开';
  else if (actions.error !== undefined) statusLine = '动作状态未更新';
  else if (!actions.data) statusLine = '正在读取动作';
  else if (device.online === false) statusLine = '设备已离线';
  else if (unresolved.length > 0) statusLine = '动作结果未确认';
  else if (running.length > 0) statusLine = running.some(view => view.kind.physical && actionPhase(view.record, now) === 'dispatched') ? '等待设备回执' : '动作处理中';
  else if (pending.length > 0) statusLine = `${pending.length} 项待审批`;
  else if (device.state === 'unknown') statusLine = '设备状态未知';

  return {
    pending,
    running,
    unresolved,
    active: unresolved.at(0) ?? running.at(0),
    statusLine,
    device,
    actions,
    companion,
    companionMode: companion?.mode ?? null,
    policyError: policy.error,
    loaded: !actions.offline && actions.data !== undefined && actions.error === undefined
  };
}
