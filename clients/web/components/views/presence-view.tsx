'use client';

import { RefreshCwIcon } from 'lucide-react';
import Link from 'next/link';
import { useState } from 'react';

import { PostureDisc } from '@/components/alia/dot-field';
import { FrameSection } from '@/components/alia/frame-section';
import { PageColumn, SectionHeading } from '@/components/alia/page';
import { StatusBadge } from '@/components/alia/status-badge';
import type { StatusTone } from '@/components/alia/status-badge';
import { EmptyState } from '@/components/alia/steps';
import { PhaseBadge, ProgressSteps, QueryResultButton, RequestPanel, StopButton } from '@/components/console/action-panels';
import { MeasuredPosture } from '@/components/console/measured-posture';
import { Telemetry } from '@/components/console/telemetry';
import { PHASE_BADGES } from '@/components/console/phase';
import { RequestError } from '@/components/request-error';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import { FramePanel } from '@/components/ui/frame';
import { Skeleton } from '@/components/ui/skeleton';
import { MobileActionFocus, MobileEnvironment } from '@/components/views/mobile-presence';
import { useIsMobile } from '@/hooks/use-media-query';
import { healthCheck } from '@/lib/api/generated';
import { firstWhere } from '@/lib/collections';
import { actionPhase, completionText, expiryLabel, latestCompletion, needsReceipt, outcomeLine, useRevalidateAll, withExpiry } from '@/lib/console/actions';
import type { ActionView } from '@/lib/console/actions';
import { deviceActivity } from '@/lib/console/device-activity';
import { COMPANION_MODE_LABELS, usePresence } from '@/lib/console/presence';
import { summarizeHealth } from '@/lib/console/telemetry';
import { formatClock, formatElapsed, useNow } from '@/lib/console/time';
import { useData } from '@/lib/data';
import { usePreview } from '@/lib/preview/store';
import { cn } from '@/lib/utils';

type Presence = ReturnType<typeof usePresence>;
type HealthSummary = ReturnType<typeof summarizeHealth>;

interface StatFact {
  label: string,
  badge?: { tone: StatusTone, label: string },
  title: string,
  description: string
}

function StatCard({ fact }: { fact: StatFact }) {
  return (
    <Card className="min-w-0 gap-1 rounded-xl border-input px-4 pt-3.5 pb-4 shadow-alia before:hidden max-md:gap-0.75 max-md:px-2.75 max-md:py-2.5">
      <div className="flex flex-wrap items-center justify-between gap-x-1 gap-y-0.5">
        <span className="text-muted-foreground text-xs">{fact.label}</span>
        {fact.badge && <StatusBadge className={fact.badge.tone === 'unknown' ? 'min-h-5.5' : undefined} tone={fact.badge.tone}>{fact.badge.label}</StatusBadge>}
      </div>
      <span className="font-medium text-sm max-md:text-[13px] max-md:leading-5">{fact.title}</span>
      <span className="text-[13px] leading-5 text-muted-foreground max-md:text-xs max-md:leading-4">{fact.description}</span>
    </Card>
  );
}

function currentFacts(presence: Presence, health: HealthSummary, now: number, mobile: boolean, lastCompleted?: ActionView, uptime?: string): StatFact[] {
  const { device, loaded, actions, unresolved, running, active } = presence;
  const physical = firstWhere(unresolved, item => item.kind.physical) ?? firstWhere(running, item => item.kind.physical);
  const { interaction, interactionReady } = health;
  const demo = uptime !== undefined;
  const online = device.online === true;
  const facts: StatFact[] = [];

  if (interactionReady === null) {
    facts.push({ label: '对话', title: '服务状态未知', description: health.total ? '未报告对话模块状态' : health.description });
  } else if (interactionReady) {
    let description = '设备端语音连接未就绪';
    if (online) description = '对话模块正常，设备语音状态未报告';
    if (online && demo) description = mobile ? '网页与 Pi-5 均可交互' : `网页端与${device.name} 均可正常交互`;
    facts.push({
      label: '对话',
      badge: online ? { tone: 'verified', label: '正常' } : { tone: 'degraded', label: '部分可用' },
      title: online && demo ? '语音与文本就绪' : '网页端可用',
      description
    });
  } else {
    facts.push({ label: '对话', badge: { tone: 'failed', label: '异常' }, title: '对话服务异常', description: interaction?.message || '请检查对话模块' });
  }

  if (device.online === null) {
    const unavailable = device.state === 'unavailable';
    facts.push({
      label: '设备连接', badge: { tone: 'unknown', label: '未知' },
      title: unavailable ? '没有可访问的设备' : `${device.name}状态未知`,
      description: unavailable ? '请检查设备绑定与访问权限' : (device.state === 'loading' ? '正在读取设备状态' : '暂时无法确认连接')
    });
  } else {
    facts.push({
      label: '设备连接',
      badge: online ? { tone: 'verified', label: '在线' } : { tone: 'failed', label: '离线' },
      title: `${device.name} ${online ? '在线' : '离线'}`,
      description: online
        ? (uptime ? `心跳正常 · ${mobile ? '运行' : '已连续运行'} ${uptime}` : '设备已响应连接检查')
        : '设备没有连接'
    });
  }

  if (!loaded) {
    const detail = actions.error ? '刷新后再确认当前状态' : '正在读取动作';
    return [...facts, ...['硬件动作', '最近动作'].map(label => ({ label, title: '状态未知', description: detail }))];
  }

  const label = mobile ? '硬件动作' : '动作';
  if (physical) {
    const phase = actionPhase(physical.record, now);
    const detached = !online && phase === 'dispatched';
    const part = physical.part ?? '硬件';
    if (detached || needsReceipt(physical)) {
      facts.push({ label, badge: { tone: 'unknown', label: '未确认' }, title: `${part}状态未确认`, description: detached ? '等待重连与最终回执' : '等待设备确认执行结果' });
    } else if (phase === 'dispatched') {
      facts.push({
        label, badge: { tone: 'streaming', label: '跟进中' }, title: `${part}等待回执`,
        description: mobile ? '请勿重复下发指令' : `「${physical.title}」已提交，收到设备的最终回执前请勿重复操作。`
      });
    } else {
      const badge = PHASE_BADGES[phase];
      facts.push({ label, badge, title: badge.label, description: `跟进「${physical.title}」的执行结果` });
    }
  } else if (online && demo && !active) {
    facts.push({ label, badge: { tone: 'verified', label: '空闲' }, title: '随时可用', description: mobile ? '云台、扬声器与灯具空闲' : '云台、扬声器与灯具均处于空闲状态' });
  } else {
    facts.push({ label, title: online ? '暂无硬件动作记录在执行' : '部件状态未确认', description: '硬件状态以设备回执为准' });
  }

  const last = active ?? lastCompleted;
  if (last) {
    const phase = actionPhase(last.record, now);
    const time = formatClock(last.record.operation?.stoppedAt ?? last.record.updated_at);
    let description = active ? outcomeLine(last, phase) : completionText(last.record) ?? '服务端已记录执行结果';
    let badge = PHASE_BADGES[phase];
    if (phase === 'dispatched') {
      if (!online && last.kind.physical) {
        badge = PHASE_BADGES.unknown;
        description = '等待确认最终回执';
      } else {
        badge = { tone: 'streaming', label: demo ? '已下发' : '跟进中' };
        if (mobile) description = last.kind.physical ? '等待设备确认' : '等待执行结果';
      }
    } else if (phase === 'unknown') description = '尚未收到最终回执';
    facts.push({ label: '最近动作', badge, title: `${time} ${last.title}`, description });
  } else {
    facts.push({ label: '最近动作', title: '还没有已完成的动作', description: '执行结果会显示在这里' });
  }
  return facts;
}

function activityLine({ pending, running, unresolved, loaded, actions }: Presence, now: number) {
  if (actions.offline) return '网络已断开，无法更新动作状态。';
  if (!loaded) return actions.error ? '无法更新动作状态，请重试。' : '正在读取…';
  if (unresolved.length) return outcomeLine(unresolved[0], 'unknown');
  if (pending.length) {
    const expiry = expiryLabel(pending[0].record, now);
    return `当前有 ${pending.length} 项动作待审批${expiry ? `，最近一项将于 ${expiry}` : ''}。`;
  }
  if (running.length) return `动作「${running[0].title}」：${outcomeLine(running[0], actionPhase(running[0].record, now))}。`;
  return '没有待你决定的事。';
}

function FollowUp({ active, last, now, loaded }: { active?: ActionView, last?: ActionView, now: number, loaded: boolean }) {
  const phase = active && actionPhase(active.record, now);
  const at = last && formatClock(last.record.operation?.stoppedAt ?? last.record.updated_at);
  return (
    <FrameSection
      className="xl:min-h-[359px] xl:self-start"
      description="已提交、等待最终回执的动作"
      footer={active ? <span>{active.kind.physical && !needsReceipt(active) ? '停止动作需要单独审批，请等待设备确认停稳。' : '查询只同步回执，不会重复下发指令。'}</span> : undefined}
      footerClassName="mt-1 px-3.5 pt-1.5 pb-2 text-xs leading-4"
      title="执行跟进"
    >
      {active && phase
        ? (
          <FramePanel className="flex flex-col border-input px-4 pt-2.5 pb-3.5 shadow-alia before:hidden">
            <div className="flex min-h-[53px] items-start justify-between gap-3">
              <div className="flex min-w-0 flex-col gap-0.5">
                <Link className="font-medium text-sm hover:underline" href={`/actions/${active.id}`}>{active.title}</Link>
                <span className="text-[13px] leading-5 text-muted-foreground">{active.sourceLabel ?? active.target}</span>
              </div>
              <PhaseBadge phase={phase} view={active} />
            </div>
            <div className="pt-1.5 pb-1"><ProgressSteps compact view={active} /></div>
            <div className="flex flex-wrap gap-2 pt-2">
              {needsReceipt(active) && <QueryResultButton view={active} />}
              <StopButton size="sm" view={active} />
              <Button render={<Link href={active.kind.physical ? '/devices' : `/actions/${active.id}`} />} size="sm" variant="ghost">
                {active.kind.physical ? '查看设备状态' : '查看动作详情'}
              </Button>
            </div>
          </FramePanel>
        )
        : (
          <FramePanel className="flex flex-1 border-input p-0 shadow-alia before:hidden">
            {loaded
              ? <EmptyState compact description={last ? `最近一项动作「${last.title}」已于 ${at} 确认完成。` : '批准后的动作会在这里跟进到最终回执。'} title="暂无执行中的动作" />
              : <span className="m-auto p-4 text-muted-foreground text-sm">执行状态待确认</span>}
          </FramePanel>
        )}
    </FrameSection>
  );
}

export function PresenceView() {
  const mobile = useIsMobile();
  const now = useNow();
  const presence = usePresence();
  const { actions, pending, active, unresolved, device, companion } = presence;
  const preview = usePreview();
  const revalidate = useRevalidateAll();
  const [readAt, setReadAt] = useState<number | null>(null);
  const health = useData(healthCheck, {}, { refreshInterval: 30000, onSuccess: () => setReadAt(Date.now()) });
  const service = summarizeHealth(health.data, health.error !== undefined || actions.offline);
  const lastCompleted = latestCompletion(actions.views, now);
  const first = pending.at(0);
  const others = pending.slice(1);
  const headline = unresolved.at(0) ?? first ?? active;
  const example = device.id && preview?.device.id === device.id ? preview.device : null;
  const uptime = example ? formatElapsed(now - Date.parse(example.connectedAt)) : undefined;
  const facts = currentFacts(presence, service, now, mobile, lastCompleted, uptime);
  const mode = companion?.mode;
  const serviceVersion = health.data && !health.error && !actions.offline ? `alia-server v${health.data.version}` : null;
  const serverStart = preview?.serverStartedAt ? Date.parse(preview.serverStartedAt) : NaN;
  const serviceBadge = service.ok !== null && <StatusBadge tone={service.ok ? 'verified' : 'degraded'}>{service.ok ? '正常' : '降级'}</StatusBadge>;
  const modeBadge = mode && <StatusBadge tone={mode === 'shadow' ? 'shadow' : (mode === 'enabled' ? 'verified' : 'neutral')}>{COMPANION_MODE_LABELS[mode]}</StatusBadge>;
  let companionDetail = presence.policyError ? '暂时无法读取陪伴设置' : '正在读取陪伴设置';
  if (companion) {
    companionDetail = preview ? `今日已计 ${preview.companion.admittedToday} / ${companion.daily_budget} 次 · 下次最早触发 ${formatClock(preview.companion.nextEarliest)}` : `每日最多 ${companion.daily_budget} 次`;
    if (companion.quiet) companionDetail = '免打扰已开启';
    if (companion.paused) companionDetail = '已暂停主动陪伴';
    if (mode === 'disabled') companionDetail = '当前不会主动开口';
  }
  const retry = () => { void revalidate(); };
  const failed = actions.error !== undefined;
  const error = failed && (
    <RequestError error={actions.error} onRetry={retry} retrying={actions.isValidating} title={actions.data ? '动作未更新，以下是上次记录' : '无法读取动作'} />
  );

  if (actions.offline) companionDetail = '离线期间无法更新陪伴设置';

  if (mobile) {
    const expired = firstWhere(actions.views, view => {
      const at = view.record.approval_expires_at;
      return at != null && actionPhase(view.record, now) === 'expired' && now - Date.parse(at) < 60000;
    });
    return (
      <PageColumn className="gap-3" width="wide">
        {error}
        {actions.data
          ? <MobileActionFocus active={active} expired={expired} now={now} online={device.online} pending={pending} />
          : !failed && <Skeleton className="h-28" />}
        {actions.nextCursor && <Link className="text-muted-foreground text-xs underline underline-offset-4" href="/actions">仅汇总最近 100 条记录，查看更早的动作</Link>}
        <div className="grid grid-cols-2 gap-2">{facts.map(fact => <StatCard fact={fact} key={fact.label} />)}</div>
        <MobileEnvironment
          activity={deviceActivity(presence, now)}
          offline={actions.offline}
          device={device}
          companion={(
            <Link className="flex items-center justify-between gap-2 px-3 py-2.5 text-start hover:bg-accent focus-visible:ring-2 focus-visible:ring-inset" href="/settings/companion">
              <span className="flex min-w-0 flex-col gap-px text-[13px] leading-5"><span className="font-medium">主动陪伴</span><span className="text-muted-foreground text-xs">{companionDetail}</span></span>
              {modeBadge}
            </Link>
          )}
          now={now}
          preview={example}
          service={(
            <div className="flex items-center justify-between gap-2 px-3 py-2.5">
              <span className="flex min-w-0 flex-col gap-px text-[13px] leading-5"><span className="font-medium">核心服务</span><span className="text-muted-foreground text-xs">{serviceVersion && service.ok ? `${serviceVersion} · ${service.healthy} 个模块正常` : service.description}</span></span>
              {health.error ? <Button onClick={retry} size="xs" variant="outline">重试</Button> : serviceBadge}
            </div>
          )}
        />
      </PageColumn>
    );
  }

  return (
    <PageColumn className="gap-5" width="wide">
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div className="flex min-w-0 flex-col gap-1">
          <h1 className="font-medium text-2xl">现场</h1>
          <p className="flex flex-wrap items-center gap-2 text-sm leading-5.5">
            {presence.loaded && headline && <PhaseBadge phase={actionPhase(headline.record, now)} view={headline} />}
            {activityLine(presence, now)}
          </p>
        </div>
        <div className="flex items-center gap-2 text-muted-foreground text-xs">
          {readAt !== null && !health.error && !actions.offline && <time dateTime={new Date(readAt).toISOString()} title="最近一次成功读取服务状态">更新于 {formatClock(readAt)}</time>}
          <Button aria-label="刷新" loading={health.isValidating} onClick={retry} size="icon-sm" variant="outline">
            <img alt="" className="dark:hidden" src="/alia/icons/refresh.svg" />
            <RefreshCwIcon className="hidden dark:block" />
          </Button>
        </div>
      </div>
      {error}
      <div className="flex flex-col gap-2">
        <SectionHeading
          action={<Button className="sm:text-[13px]" render={<Link href="/capabilities" />} variant="ghost">查看全部能力</Button>}
          className="pb-1"
          description="对话、设备连接与物理动作的实时状态"
          title="当前状态"
        />
        <div className="grid grid-cols-2 gap-3 xl:grid-cols-4">
          {facts.map(fact => <StatCard fact={fact} key={fact.label} />)}
        </div>
      </div>

      {actions.nextCursor && <Link className="text-muted-foreground text-xs underline underline-offset-4" href="/actions">此处仅汇总最近 100 条记录，前往动作页查看更早的请求</Link>}
      <div className="grid gap-4 xl:grid-cols-[minmax(0,1fr)_clamp(20rem,37%,25rem)]">
        <FrameSection
          compact
          className="xl:self-start"
          action={pending.length > 0 && <StatusBadge tone="proposed">共 {pending.length} 项</StatusBadge>}
          description="按剩余有效时间排序，无时限的排在最后"
          footer={(
            <>
              <span>{others.length ? withExpiry(`另有 ${others.length} 项待审批：${others[0].title}`, others[0].record, now) : '暂无其他待审批项'}</span>
              <Button className="text-foreground sm:text-[13px]" render={<Link href="/actions" />} size="sm" variant="ghost">查看全部</Button>
            </>
          )}
          title="待审批动作"
        >
          {first
            ? <RequestPanel className={cn('not-dark:bg-white', !first.kind.physical && 'min-h-[257px] justify-between')} showSource view={first} />
            : <FramePanel className="p-0">
              {presence.loaded ? <EmptyState compact description="Alia 发起需要你批准的动作时，会先出现在这里。" title="暂无待审批动作" /> : (failed ? <p className="p-4 text-sm">审批状态未知</p> : <Skeleton className="m-4 h-40" />)}
            </FramePanel>}
        </FrameSection>
        <FollowUp active={active} last={lastCompleted} loaded={presence.loaded} now={now} />
      </div>

      <FrameSection action={<Button className="sm:text-[13px]" render={<Link href={example ? '/devices/pi-5' : '/devices'} />} variant="ghost">设备详情</Button>} description="姿态读数、硬件负载与后台模块" title="设备与服务概况">
        <FramePanel className="grid gap-0 divide-y border-input p-0 shadow-alia before:hidden md:max-xl:grid-cols-2 xl:grid-cols-[minmax(0,5fr)_minmax(0,3fr)_minmax(0,3fr)] xl:divide-x xl:divide-y-0">
          <div className="flex min-w-0 items-center gap-5 px-4 py-3.5 max-xl:col-span-2">
            {example
              ? (
                <>
                  <PostureDisc {...example.posture} className={device.online === true ? undefined : 'grayscale'} />
                  <Telemetry className="flex-1" stale={device.online !== true} telemetry={example.telemetry} />
                </>
              )
              : <MeasuredPosture device={device} />}
          </div>
          <div className="flex min-w-0 flex-col gap-1 px-4 py-3.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-muted-foreground text-xs">服务</span>
              {serviceBadge}
            </div>
            <span className="font-medium text-sm">{service.description}</span>
            {serviceVersion && <span className="text-[13px] leading-5 text-muted-foreground">{serviceVersion}{serverStart <= now && ` · 已运行 ${formatElapsed(now - serverStart)}`}</span>}
          </div>
          <div className="flex min-w-0 flex-col gap-1 px-4 py-3.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-muted-foreground text-xs">主动陪伴</span>
              {modeBadge}
            </div>
            <span className="font-medium text-sm">
              {mode === 'shadow' && '仅预演（仅评估触发时机，不实际播报）'}
              {mode === 'enabled' && '已启用（满足条件时会主动开口）'}
              {mode === 'disabled' && '已关闭'}
            </span>
            <span className="text-[13px] leading-5 text-muted-foreground">{companionDetail}</span>
            <Button className="-ms-2.5 self-start sm:text-[13px]" render={<Link href="/settings/companion" />} size="sm" variant="ghost">陪伴设置</Button>
          </div>
        </FramePanel>
      </FrameSection>
    </PageColumn>
  );
}
