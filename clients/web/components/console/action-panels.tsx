'use client';

import Link from 'next/link';

import { Diagnostics, Disclosure, DiagnosticList } from '@/components/alia/diagnostics';
import { PulseButton } from '@/components/alia/pulse-button';
import { DetailList, IconTile, ListRow } from '@/components/alia/rows';
import { StatusBadge } from '@/components/alia/status-badge';
import { Steps } from '@/components/alia/steps';
import { PHASE_BADGES } from '@/components/console/phase';
import { AlertDialog, AlertDialogClose, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogPopup, AlertDialogTitle, AlertDialogTrigger } from '@/components/ui/alert-dialog';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { FramePanel } from '@/components/ui/frame';
import { toastManager } from '@/components/ui/toast';
import { Tooltip, TooltipPopup, TooltipTrigger } from '@/components/ui/tooltip';
import { getEffect, getEmbodimentOperation, listEffects } from '@/lib/api/generated';
import { needsOperation, observeEffect, pendingStopRequest, submittedOperationId } from '@/lib/console/action-evidence';
import { actionPhase, expiryLabel, outcomeLine, progressSteps, useActionDecision, useRevalidateAll } from '@/lib/console/actions';
import type { ActionPhase, ActionView } from '@/lib/console/actions';
import { formatWhen, useNow } from '@/lib/console/time';
import { useData, useMutation } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';
import { cn } from '@/lib/utils';

function phaseLabel(phase: ActionPhase, view?: ActionView) {
  return phase === 'dispatched' && view && !view.kind.physical ? '等待执行结果' : PHASE_BADGES[phase].label;
}

export function PhaseBadge({ phase, view }: { phase: ActionPhase, view?: ActionView }) {
  return <StatusBadge tone={PHASE_BADGES[phase].tone}>{phaseLabel(phase, view)}</StatusBadge>;
}

export function KindBadge({ view }: { view: ActionView }) {
  return view.kind.physical
    ? <StatusBadge className="h-5 gap-1.25 ps-1.25 pe-1.5 text-xs sm:h-5" tone="signal">{view.kind.label}</StatusBadge>
    : <Badge className="text-muted-foreground" variant="outline">{view.kind.label}</Badge>;
}

function RequestIcon({ view }: { view: ActionView }) {
  if (view.record.tool_name !== 'embodiment_neck_start') return <IconTile className="bg-muted" icon={view.icon} />;
  return (
    <span aria-hidden className="inline-flex size-8 shrink-0 items-center justify-center rounded-md bg-muted">
      <img alt="" className="dark:hidden" src="/figma/actions/cpu.svg" />
      <view.icon className="hidden size-4 dark:block" />
    </span>
  );
}

function ExpiryText({ view, now, compact }: { view: ActionView, now: number, compact?: boolean }) {
  const label = expiryLabel(view.record, now);
  if (!label) return null;
  return <span className={cn('shrink-0 text-warning-foreground tabular-nums', compact ? 'text-xs' : 'font-medium text-[13px] leading-5')}>{label}</span>;
}

interface RequestPanelProps {
  view: ActionView,
  compact?: boolean,
  showParameters?: boolean,
  showSource?: boolean,
  onDecided?: (outcome: 'approved' | 'rejected') => void,
  className?: string
}

export function RequestPanel({ view, compact, showParameters, showSource, onDecided, className }: RequestPanelProps) {
  const now = useNow();
  const { approve, reject, approving, rejecting, restriction } = useActionDecision(view);
  const phase = actionPhase(view.record, now);
  const expired = phase === 'expired';
  const busy = approving || rejecting || view.stale;
  const args = typeof view.record.arguments === 'object' && view.record.arguments !== null ? Object.entries(view.record.arguments as Record<string, unknown>) : [];
  const details: Array<[string, string]> = [
    ...args.map(([key, value]): [string, string] => [`参数 · ${key}`, JSON.stringify(value)]),
    ['tool', view.record.tool_name],
    ['effect', view.record.effect_id]
  ];
  const decisionClass = compact
    ? 'h-7 rounded-md px-[9px] text-[13px] leading-5'
    : 'min-w-19 text-[13px] leading-5 max-md:flex-1 sm:text-[13px]';

  return (
    <FramePanel className={cn('flex min-w-0 flex-col wrap-anywhere bg-card p-0', compact && 'gap-2 p-3', !expired && 'border-dashed border-warning', className)}>
      <div className={cn('flex items-center', compact ? 'gap-1.5' : 'gap-3 px-4.5 pt-4 max-sm:px-3')}>
        {!compact && <RequestIcon view={view} />}
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <div className={cn('flex flex-wrap items-center', compact ? 'gap-1.5' : 'gap-2')}>
            <span className={cn('font-medium text-sm', compact && 'order-1 text-[13px] leading-5')}>{view.title}</span>
            <KindBadge view={view} />
          </div>
          {!compact && view.sourceLabel && <span className="text-[13px] text-muted-foreground leading-5">来源：{view.sourceLabel}{view.sourceTurn !== undefined && ` · 第 ${view.sourceTurn} 轮`}</span>}
        </div>
        <ExpiryText compact={compact} now={now} view={view} />
      </div>
      {compact
        ? <p className="text-[13px] text-muted-foreground leading-5">{[view.facts[0]?.compactValue ?? view.facts[0]?.value, view.part && `占用${view.part}`, view.sourceLabel?.replace('对话', '来源')].filter(Boolean).join(' · ')}</p>
        : <div className="flex flex-col gap-2 px-4.5 py-3.5 max-sm:px-3">
          <DetailList className="grid-cols-[5.25rem_minmax(0,1fr)] gap-x-3 text-[13px] leading-5 max-sm:grid-cols-[4.25rem_minmax(0,1fr)]" items={view.facts} />
          {showParameters && (
            <Disclosure hint={`共 ${details.length} 项`} label="动作参数与来源">
              <DiagnosticList className="grid-cols-[minmax(0,1fr)_minmax(0,2fr)]" items={details} />
            </Disclosure>
          )}
        </div>}
      {view.stale && !expired && <p className="px-3 pb-2 text-sm text-warning-foreground" role="status">动作状态暂时无法更新，恢复连接后再审批。</p>}
      {restriction && !expired && <p className="px-3 pb-2 text-sm text-warning-foreground" role="status">{restriction}</p>}
      <div className={cn('flex flex-wrap items-center gap-2', !compact && 'border-t px-4.5 py-3 max-sm:px-3')}>
        {!compact && <div className="flex min-w-40 flex-1 flex-col gap-0.5 max-md:basis-full">
          <span className="font-medium text-[13px] leading-5">{expired ? '这项请求已过期' : '授权仅对本次参数有效'}</span>
          <span className="text-muted-foreground text-xs">{expired ? '指令没有下发。需要时请让 Alia 重新发起。' : (mockEnabled && view.kind.physical ? '批准后立即向设备下发指令' : '批准后由服务端安排执行')}</span>
        </div>}
        {showSource && view.conversationId && (
          <Button className={cn('me-auto rounded-md sm:text-[13px]', compact && '-ms-2 h-7 text-muted-foreground text-xs sm:text-xs')} render={<Link href={`/conversations/${view.conversationId}`} />} size="sm" variant="ghost">查看原对话</Button>
        )}
        {phase === 'pending' && (
          <div className={cn('ms-auto flex items-center gap-2', !compact && 'max-md:flex-1')}>
            <Button
              className={decisionClass}
              size={compact ? 'sm' : 'default'}
              disabled={busy}
              loading={rejecting}
              onClick={() => { void reject().then(ok => ok && onDecided?.('rejected')); }}
              variant="outline"
            >
              拒绝
            </Button>
            <PulseButton
              className={decisionClass}
              size={compact ? 'sm' : 'default'}
              disabled={busy || !!restriction}
              loading={approving}
              onClick={() => { void approve().then(ok => ok && onDecided?.('approved')); }}
            >
              批准
            </PulseButton>
          </div>
        )}
      </div>
    </FramePanel>
  );
}

export function RequestRow({ view }: { view: ActionView }) {
  const now = useNow();
  return (
    <FramePanel className="flex flex-wrap items-center gap-3 wrap-anywhere border-dashed border-warning p-4 max-sm:gap-2 max-sm:p-3">
      <RequestIcon view={view} />
      <div className="flex min-w-28 flex-1 flex-col gap-0.5">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-medium text-sm">{view.title}</span>
          <KindBadge view={view} />
        </div>
        <span className="truncate text-[13px] text-muted-foreground leading-5">{view.summary}</span>
      </div>
      <div className="ms-auto flex items-center gap-2">
        <ExpiryText now={now} view={view} />
        <Button render={<Link href={`/actions/${view.id}`} />} size="sm" variant="ghost">查看</Button>
      </div>
    </FramePanel>
  );
}

export function ProgressSteps({ view, compact }: { view: ActionView, compact?: boolean }) {
  const now = useNow();
  const steps = progressSteps(view, actionPhase(view.record, now));
  return <Steps className="wrap-anywhere" compact={compact} steps={steps.map(step => ({ title: step.title, description: step.description, state: step.state, aside: step.time }))} />;
}

export function ProgressPanel({ view, className }: { view: ActionView, className?: string }) {
  const now = useNow();
  const phase = actionPhase(view.record, now);
  const { approved_at: approvedAt, operation } = view.record;
  const statement = outcomeLine(view, phase);

  return (
    <FramePanel className={cn('flex flex-col wrap-anywhere p-0', className)}>
      <div className="flex flex-col gap-3 border-b p-4">
        <p className="font-medium text-sm">{statement}</p>
        <DetailList items={[
          { label: '审批记录', value: [approvedAt && formatWhen(approvedAt, now), view.sourceLabel].filter(Boolean).join(' · ') || '—' },
          view.kind.physical ? { label: '涉及部件', value: view.part ?? '未报告本体部件' } : { label: '执行端', value: view.target },
          ...view.facts.filter(fact => fact.label === '断连处理' || fact.label === '异常处理')
        ]}
        />
        <Diagnostics
          hint={operation ? '指令、设备会话与能力版本' : '指令与工具版本'}
          items={[
            ['effect', view.record.effect_id],
            ['operation', operation?.id],
            ['device', operation?.device],
            ['boot', operation?.boot],
            ['revision', operation?.revision],
            ['request', view.record.key.request_id],
            ['intent', view.record.intent_digest],
            ['catalog', view.record.catalog_digest],
            ['tool', `${view.record.tool_name} · ${view.record.tool_digest}`],
            ['channel', view.record.channel_id]
          ]}
        />
      </div>
      <div className="flex flex-col gap-3 p-4">
        <span className="font-medium text-sm">执行进度</span>
        <ProgressSteps view={view} />
      </div>
    </FramePanel>
  );
}

/** Both reads use the original IDs. Neither can execute an action. */
export function QueryResultButton({ view }: { view: ActionView }) {
  const query = useMutation(getEffect);
  const operation = useMutation(getEmbodimentOperation);
  const revalidate = useRevalidateAll();
  async function refresh() {
    try {
      const result = await query.trigger({ path: { id: view.id } });
      const id = !mockEnabled && needsOperation(result) ? (view.record.operation?.id ?? submittedOperationId(result)) : null;
      const latest = id ? [await operation.trigger({ path: { id } })] : [];
      const phase = actionPhase(mockEnabled ? result : observeEffect(result, latest), Date.now());
      toastManager.add({ type: 'info', title: phaseLabel(phase, view), description: '已查询这条指令的最新记录。' });
    } catch {
      toastManager.add({ type: 'error', title: '查询失败', description: '请稍后重新查询这条指令。' });
    } finally {
      void revalidate();
    }
  }
  return <Button loading={query.isMutating || operation.isMutating} onClick={() => { void refresh(); }} size="sm" variant="outline">查询本次结果</Button>;
}

/** The cancel endpoint only withdraws undispatched effects. Device stops require a separate approved request. */
export function StopButton({ size, view }: { size?: 'sm' | 'default', view: ActionView }) {
  const now = useNow();
  const { withdraw, withdrawing } = useActionDecision(view);
  const effects = useData(listEffects, view.record.operation ? { query: { limit: 100 } } : null);
  if (view.stale || view.record.status === 'proposed') return null;
  if (view.record.status === 'approved') {
    return (
      <AlertDialog>
        <AlertDialogTrigger render={<Button size={size} variant="outline" />}>撤回指令</AlertDialogTrigger>
        <AlertDialogPopup>
          <AlertDialogHeader>
            <AlertDialogTitle>撤回这条指令？</AlertDialogTitle>
            <AlertDialogDescription className="wrap-anywhere">只有尚未下发时才能撤回「{view.title}」。如果已经下发，请继续查看执行回执。</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose render={<Button variant="outline" />}>取消</AlertDialogClose>
            <AlertDialogClose render={<Button loading={withdrawing} onClick={() => { void withdraw(); }} />}>确认撤回</AlertDialogClose>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>
    );
  }
  if (!view.kind.physical) return null;
  const request = pendingStopRequest(view.record, effects.error ? [] : effects.data ?? [], now);
  if (request) return <Button render={<Link href={`/actions/${request.effect_id}`} />} size={size} variant="outline">查看停止申请</Button>;
  const reason = view.record.operation?.status === 'cancelling' ? '已请求停止，等待设备确认停稳。' : '此处无法直接停止设备。停止指令需要单独审批。';
  return (
    <Tooltip>
      <TooltipTrigger aria-label={reason} render={<span tabIndex={0} />}>
        <Button disabled size={size} variant="outline">请求停止</Button>
      </TooltipTrigger>
      <TooltipPopup>{reason}</TooltipPopup>
    </Tooltip>
  );
}

export function HistoryRow({ view, now }: { view: ActionView, now: number }) {
  const phase = actionPhase(view.record, now);
  return (
    <ListRow
      chevron={false}
      className="wrap-anywhere"
      description={outcomeLine(view, phase)}
      href={`/actions/${view.id}`}
      title={view.title}
      trailing={<PhaseBadge phase={phase} view={view} />}
    />
  );
}
