'use client';

import Link from 'next/link';
import { useMemo } from 'react';

import { FrameSection } from '@/components/alia/frame-section';
import { BackButton, PageColumn } from '@/components/alia/page';
import { EmptyState } from '@/components/alia/steps';
import { PhaseBadge, ProgressPanel, QueryResultButton, RequestPanel, StopButton } from '@/components/console/action-panels';
import { RequestError } from '@/components/request-error';
import { usePageCrumb } from '@/components/shell/crumbs';
import { Button } from '@/components/ui/button';
import { FramePanel } from '@/components/ui/frame';
import { Skeleton } from '@/components/ui/skeleton';
import { ApiError } from '@/lib/api-error';
import { getEffect, getEmbodimentOperation } from '@/lib/api/generated';
import { useSession } from '@/lib/auth/session';
import { needsOperation, submittedOperationId } from '@/lib/console/action-evidence';
import { accessLost, actionPhase, needsReceipt, RUNNING_PHASES, toActionView, useActions, withExpiry } from '@/lib/console/actions';
import { useApiOffline } from '@/lib/console/network';
import { useNow } from '@/lib/console/time';
import { useData } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';

/** One request: approve it while it waits, then follow that same request's progress. */
export function ActionDetailView({ id }: { id: string }) {
  const now = useNow();
  const owner = useSession()?.user.id;
  const offline = useApiOffline();
  const effect = useData(getEffect, { path: { id } }, { refreshInterval: 5000 });
  const actions = useActions();
  const notFound = (effect.error instanceof ApiError && effect.error.status === 404) || (!!effect.data && (effect.data.key.user_id !== owner || effect.data.effect_id !== id));
  const current = notFound || accessLost(effect.error) ? undefined : effect.data;
  const operationId = !mockEnabled && current && needsOperation(current) ? submittedOperationId(current) : null;
  const operation = useData(getEmbodimentOperation, operationId ? { path: { id: operationId } } : null, { refreshInterval: 5000 });
  const view = useMemo(() => {
    if (!current) return null;
    const observations = operationId && operation.data !== undefined ? [operation.data] : actions.operations;
    return toActionView(current, actions.titles, operation.error === undefined ? observations : [], offline || effect.error !== undefined);
  }, [current, effect.error, offline, actions.titles, actions.operations, operationId, operation.data, operation.error]);
  usePageCrumb(view?.title);

  const others = actions.views.filter(item => item.id !== id && actionPhase(item.record, now) === 'pending');
  const phase = view ? actionPhase(view.record, now) : null;
  const running = phase !== null && RUNNING_PHASES.has(phase);
  const followUp = running || (view && needsReceipt(view));

  return (
    <PageColumn className="gap-4 wrap-anywhere">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <BackButton href="/actions" />
        <div className="flex items-center gap-1">
          {view?.conversationId && <Button render={<Link href={`/conversations/${view.conversationId}`} />} variant="ghost">查看来源</Button>}
          {followUp && view?.kind.physical && <Button render={<Link href="/devices" />} variant="ghost">查看设备状态</Button>}
        </div>
      </div>

      {notFound && (
        <FramePanel className="p-0"><EmptyState description="它可能属于其他账号，或已被清理。" title="找不到这项动作" /></FramePanel>
      )}
      {effect.error !== undefined && !notFound && (
        <RequestError error={effect.error} onRetry={() => { void effect.mutate(); }} retrying={effect.isValidating} title={current ? '无法更新这项动作，以下是上次记录' : '无法读取这项动作'} />
      )}
      {operationId && operation.error !== undefined && !notFound && (
        <RequestError error={operation.error} onRetry={() => { void operation.mutate(); }} retrying={operation.isValidating} title="无法确认设备执行结果" />
      )}
      {offline && effect.error === undefined && phase !== 'pending' && <p className="text-sm text-warning-foreground" role="status">当前网络已断开，动作记录暂时无法更新。</p>}
      {!offline && !effect.data && effect.error === undefined && <Skeleton className="h-80 rounded-2xl" />}

      {view && phase && (phase === 'pending' || phase === 'expired') && (
        <FrameSection
          action={<PhaseBadge phase={phase} view={view} />}
          description={phase === 'pending' ? '请核对参数和来源，批准后由服务端安排执行' : '审批时限已过，指令没有发送'}
          title="待审批请求"
        >
          <RequestPanel showParameters view={view} />
        </FrameSection>
      )}

      {view && phase && phase !== 'pending' && phase !== 'expired' && (
        <FrameSection
          action={<PhaseBadge phase={phase} view={view} />}
          description={view.summary}
          footer={followUp && (
            <>
              <span>{needsReceipt(view) ? '查询只读取本次执行结果。' : (phase === 'approved' ? '只有尚未下发的指令可以撤回。' : '页面会自动更新执行状态。')}</span>
              <div className="flex flex-wrap gap-2">
                {needsReceipt(view) && <QueryResultButton view={view} />}
                <StopButton size="sm" view={view} />
              </div>
            </>
          )}
          title={view.title}
        >
          <ProgressPanel view={view} />
        </FrameSection>
      )}

      {actions.data && (
        <div className="flex items-center justify-between gap-4 px-1 text-muted-foreground text-sm">
          <span>{others.length > 0 ? withExpiry(`另有 ${others.length} 项待审批：${others[0].title}`, others[0].record, now) : (actions.nextCursor ? '最近 100 条中没有其他待审批项' : '没有其他待审批项')}</span>
          <Button className="text-foreground" render={<Link href="/actions" />} variant="ghost">查看全部</Button>
        </div>
      )}
    </PageColumn>
  );
}
