'use client';

import Link from 'next/link';
import { useSearchParams } from 'next/navigation';

import { FrameSection, RowList } from '@/components/alia/frame-section';
import { PageColumn, PageHeader } from '@/components/alia/page';
import { StatusBadge } from '@/components/alia/status-badge';
import { EmptyState } from '@/components/alia/steps';
import { HistoryRow, PhaseBadge, QueryResultButton, RequestPanel, RequestRow } from '@/components/console/action-panels';
import { usePageCrumb } from '@/components/shell/crumbs';
import { RequestError } from '@/components/request-error';
import { Button } from '@/components/ui/button';
import { FramePanel } from '@/components/ui/frame';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { Skeleton } from '@/components/ui/skeleton';
import { actionPhase, HISTORY_PHASES, latestCompletion, needsReceipt, outcomeLine, RUNNING_PHASES, useActions } from '@/lib/console/actions';
import type { ActionView } from '@/lib/console/actions';
import { compareTime, formatClock, useNow } from '@/lib/console/time';
import { ListRow } from '@/components/alia/rows';
import { MOCK_TOOLS } from '@/lib/mock/dataset';

type Tab = 'pending' | 'running' | 'history';

const TAB_LABELS: Record<Tab, string> = { pending: '待审批', running: '执行中', history: '历史' };

function parseTab(value: string | null): Tab {
  return value === 'running' || value === 'history' ? value : 'pending';
}

function pageHref(tab: Tab, tool?: string, before?: string) {
  const params = new URLSearchParams();
  if (tab !== 'pending') params.set('tab', tab);
  if (tool) params.set('tool', tool);
  if (before) params.set('before', before);
  return params.size ? `/actions?${params}` : '/actions';
}

const TOOL_NAMES = new Map<string, string>([
  [MOCK_TOOLS.neck, '云台转向'],
  [MOCK_TOOLS.light, '灯光调节'],
  [MOCK_TOOLS.volume, '音量调节']
]);

/** Downloads what the history list shows; the server has no export endpoint for effects. */
function exportHistory(views: ActionView[]) {
  const blob = new Blob([JSON.stringify(views.map(view => view.original), null, 2)], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = `alia-actions-${new Date().toISOString().slice(0, 10)}.json`;
  link.click();
  URL.revokeObjectURL(url);
}

export function ActionsView() {
  const params = useSearchParams();
  const tab = parseTab(params.get('tab'));
  const tool = params.get('tool') || undefined;
  const before = params.get('before') || undefined;
  const now = useNow();
  const actions = useActions(before);
  const views = tool ? actions.views.filter(view => view.record.tool_name === tool) : actions.views;
  const paged = Boolean(before || actions.nextCursor);
  usePageCrumb(TAB_LABELS[tab]);

  const pending = views
    .filter(view => actionPhase(view.record, now) === 'pending')
    .sort((a, b) => compareTime(a.record.approval_expires_at, b.record.approval_expires_at));
  const running = views.filter(view => needsReceipt(view) || RUNNING_PHASES.has(actionPhase(view.record, now)));
  const history = views.filter(view => HISTORY_PHASES.has(actionPhase(view.record, now)));
  const lastDone = latestCompletion(history, now);
  const counts: Record<Tab, number | null> = { pending: pending.length, running: running.length, history: null };
  const loading = !actions.data && actions.error === undefined;

  return (
    <PageColumn className="wrap-anywhere max-md:gap-3">
      <PageHeader
        className="max-md:[&>div:first-child]:hidden max-md:[&>div:last-child]:w-full"
        actions={(
          <SegmentedControl aria-label="动作分类" className="max-md:w-full max-md:[&>a]:flex-1 max-md:[&>a]:text-sm" role="navigation">
            {(['pending', 'running', 'history'] as const).map(item => (
              <SegmentedControlItem aria-current={item === tab ? 'page' : undefined} key={item} render={<Link href={pageHref(item, tool, before)} />}>
                {TAB_LABELS[item]}
                {counts[item] !== null && actions.data && <span className="tabular-nums">{counts[item]}</span>}
              </SegmentedControlItem>
            ))}
          </SegmentedControl>
        )}
        description="核对待审批请求，跟进指令与设备回执。"
        title="动作"
      />

      {tool && (
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <span>筛选工具</span>
          <span className="font-medium">{TOOL_NAMES.get(tool) ?? tool}</span>
          <Button render={<Link href={pageHref(tab)} />} size="sm" variant="outline">清除筛选</Button>
        </div>
      )}

      {paged && (
        <nav aria-label="动作分页" className="flex flex-wrap items-center gap-2 text-muted-foreground text-xs">
          <span className="me-auto">{before ? '更早的记录' : '最近 100 条记录'} · 分类、筛选和导出仅限本页</span>
          {before && <Button render={<Link href={pageHref(tab, tool)} />} size="sm" variant="outline">查看最新</Button>}
          {actions.nextCursor && actions.nextCursor !== before && <Button render={<Link href={pageHref(tab, tool, actions.nextCursor)} />} size="sm" variant="outline">更早的动作</Button>}
        </nav>
      )}

      {actions.error !== undefined && (
        <RequestError error={actions.error} onRetry={() => { void actions.mutate(); }} retrying={actions.isValidating} title={actions.data ? '无法更新动作，以下是上次记录' : '无法读取动作'} />
      )}

      {tab === 'pending' && (
        <FrameSection
          action={pending.length > 0 && <StatusBadge tone="proposed">共 {pending.length} 项</StatusBadge>}
          description="优先显示即将过期的请求"
          title="待审批"
        >
          {loading && <FramePanel><Skeleton className="h-48" /></FramePanel>}
          {pending.map((view, index) => (index === 0 ? <RequestPanel key={view.id} showParameters view={view} /> : <RequestRow key={view.id} view={view} />))}
          {actions.data && pending.length === 0 && (
            <FramePanel className="p-0"><EmptyState description="Alia 发起需要你批准的动作时，会先出现在这里。" title={paged || tool ? '本页没有匹配的待审批动作' : '暂无待审批的动作'} /></FramePanel>
          )}
        </FrameSection>
      )}

      {tab === 'running' && (
        <FrameSection description="已排队、已批准或结果尚未确认的动作" title="执行中">
          {loading && <FramePanel><Skeleton className="h-32" /></FramePanel>}
          {running.length > 0 && (
            <FramePanel className="p-0">
              <RowList>
                {running.map(view => {
                  const phase = actionPhase(view.record, now);
                  const query = needsReceipt(view);
                  const href = `/actions/${view.id}`;
                  return (
                    <ListRow
                      description={outcomeLine(view, phase)}
                      href={query ? undefined : href}
                      icon={view.icon}
                      key={view.id}
                      stackOnNarrow
                      title={query ? <Link className="underline underline-offset-4" href={href}>{view.title}</Link> : view.title}
                      trailing={<><PhaseBadge phase={phase} view={view} />{query && <QueryResultButton view={view} />}</>}
                    />
                  );
                })}
              </RowList>
            </FramePanel>
          )}
          {actions.data && running.length === 0 && (
            <FramePanel className="p-0">
              <EmptyState
                description={lastDone ? `最近一项动作「${lastDone.title}」已于 ${formatClock(lastDone.record.operation?.stoppedAt ?? lastDone.record.updated_at)} 确认完成。` : '批准后可以在这里查看执行结果。'}
                title={paged || tool ? '本页没有匹配的执行中动作' : '暂无执行中的动作'}
              />
            </FramePanel>
          )}
        </FrameSection>
      )}

      {tab === 'history' && (
        <FrameSection
          action={history.length > 0 && <Button onClick={() => exportHistory(history)} variant="ghost">导出</Button>}
          description="按发起时间倒序排列"
          footer={<span>只有尚未下发的指令可以撤回。已下发的物理动作须以设备停稳回执为准。</span>}
          title="历史记录"
        >
          {loading && <FramePanel><Skeleton className="h-48" /></FramePanel>}
          {history.length > 0 && (
            <FramePanel className="p-0">
              <RowList>
                {history.map(view => <HistoryRow key={view.id} now={now} view={view} />)}
              </RowList>
            </FramePanel>
          )}
          {actions.data && history.length === 0 && (
            <FramePanel className="p-0"><EmptyState description="完成、停止、拒绝或失败的动作都会留在这里。" title={paged || tool ? '本页没有匹配的历史记录' : '还没有历史记录'} /></FramePanel>
          )}
        </FrameSection>
      )}
    </PageColumn>
  );
}
