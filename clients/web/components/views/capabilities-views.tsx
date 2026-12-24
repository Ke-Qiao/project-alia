'use client';

import {
  BellIcon,
  CalendarIcon,
  CameraIcon,
  ChevronRightIcon,
  CircleAlertIcon,
  CloudSunIcon,
  CpuIcon,
  InfoIcon,
  LightbulbIcon,
  NewspaperIcon,
  PlugIcon,
  WorkflowIcon,
  SparklesIcon,
  Volume2Icon,
  WrenchIcon
} from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import Link from 'next/link';
import { useRouter, useSearchParams } from 'next/navigation';
import { useState } from 'react';

import { Diagnostics } from '@/components/alia/diagnostics';
import { FrameSection, RowList } from '@/components/alia/frame-section';
import { BackButton, PageColumn, PageHeader } from '@/components/alia/page';
import { DetailList, IconTile, ListRow } from '@/components/alia/rows';
import { StatusBadge } from '@/components/alia/status-badge';
import type { StatusTone } from '@/components/alia/status-badge';
import { EmptyState, Unavailable } from '@/components/alia/steps';
import { RequestError } from '@/components/request-error';
import { usePageCrumb } from '@/components/shell/crumbs';
import { MobilePageHeader } from '@/components/shell/mobile-page-header';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import { FramePanel } from '@/components/ui/frame';
import { ViewSwitch } from '@/components/alia/view-switch';
import { Skeleton } from '@/components/ui/skeleton';
import { Switch } from '@/components/ui/switch';
import { toastManager } from '@/components/ui/toast';
import { Tooltip, TooltipPopup, TooltipTrigger } from '@/components/ui/tooltip';
import { useServiceSummary } from '@/lib/console/service-summary';
import { LiveServicesView, LiveToolsView } from '@/components/views/live-capabilities-views';
import { getSkill, listSkills, listTools } from '@/lib/api/generated';
import type { SkillResponse } from '@/lib/api/generated/types.gen';
import { useSession } from '@/lib/auth/session';
import { indexBy } from '@/lib/collections';
import { compareTime, formatDate, formatWhen, useNow } from '@/lib/console/time';
import { useData } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';
import { MOCK_TOOLS } from '@/lib/mock/dataset';
import type { CapabilityState, ServiceItem, ToolItem } from '@/lib/preview/data';
import { previewActions, usePreview } from '@/lib/preview/store';

/** Each capability type's default icon; items without their own icon use it. */
const TYPE_ICONS = { skills: SparklesIcon, tools: WrenchIcon, services: PlugIcon, graphs: WorkflowIcon } as const;

const TOOL_ICONS: Record<ToolItem['icon'], LucideIcon> = { cpu: CpuIcon, lightbulb: LightbulbIcon, volume: Volume2Icon, camera: CameraIcon, wrench: WrenchIcon };
const SERVICE_ICONS: Record<ServiceItem['icon'], LucideIcon> = { calendar: CalendarIcon, 'cloud-sun': CloudSunIcon, newspaper: NewspaperIcon, plug: PlugIcon };
const SKILL_ICONS = new Map<string, LucideIcon>([['reminder', BellIcon]]);
const ACTION_TOOLS = new Map<string, string>([['turn-head', MOCK_TOOLS.neck], ['light', MOCK_TOOLS.light], ['volume', MOCK_TOOLS.volume]]);

const STATE_BADGES: Record<CapabilityState, { tone: StatusTone, label: string }> = {
  available: { tone: 'verified', label: '可用' },
  unavailable: { tone: 'failed', label: '不能用' },
  disabled: { tone: 'neutral', label: '已停用' },
  reauthorize: { tone: 'failed', label: '需重新授权' },
  connecting: { tone: 'streaming', label: '正在连接' },
  'no-access': { tone: 'neutral', label: '无权限' }
};

function StateBadge({ state }: { state: CapabilityState }) {
  return <StatusBadge tone={STATE_BADGES[state].tone}>{STATE_BADGES[state].label}</StatusBadge>;
}

const approvalBadgeJsx = <StatusBadge tone="proposed">单次审批</StatusBadge>;

function useIsMaintainer(): boolean {
  const role = useSession()?.user.role;
  return role === 'admin' || role === 'maintainer';
}

function previewFailed() {
  toastManager.add({ type: 'error', title: '未能更新模拟设置', description: '请检查连接和账号权限后重试。' });
}

/* 能力 overview ------------------------------------------------------------ */

function EntryCard({ href, icon, title, headline, detail, badge }: { href: string, icon: LucideIcon, title: string, headline: React.ReactNode, detail?: string | null, badge?: React.ReactNode }) {
  return (
    <Card className="gap-3 p-4 transition-colors hover:bg-accent/50" render={<Link href={href} />}>
      <div className="flex items-center gap-3">
        <IconTile icon={icon} />
        <span className="flex-1 font-medium text-sm">{title}</span>
        <ChevronRightIcon aria-hidden className="size-4 text-muted-foreground" />
      </div>
      <div className="flex flex-col gap-1 ps-11">
        <span className="font-medium text-2xl">{headline}</span>
        {detail ? <div className="text-muted-foreground text-sm">{detail}</div> : null}
        {badge ? <div>{badge}</div> : null}
      </div>
    </Card>
  );
}

function lastUsedLine(items: Array<{ name: string, lastUsed: string | null }>, now: number): string | null {
  let latest: { name: string, lastUsed: string | null } | undefined;
  for (let i = 0, len = items.length; i < len; i++) {
    const item = items[i];
    if (item.lastUsed && (!latest || compareTime(item.lastUsed, latest.lastUsed) > 0)) latest = item;
  }
  return latest?.lastUsed ? `最近调用：${latest.name} · ${formatWhen(latest.lastUsed, now)}` : null;
}

export function CapabilitiesOverview() {
  const router = useRouter();
  const now = useNow();
  const preview = usePreview();
  const skills = useData(listSkills, {});
  const liveTools = useData(listTools, mockEnabled ? null : {});
  const services = useServiceSummary(preview);
  const toolCount = preview ? preview.tools.filter(item => item.state === 'available').length : liveTools.data?.length;
  const serviceHeadline = services.ready === undefined ? '—' : `${services.ready} 项${preview ? '可用' : '已连接'}`;
  const enabledSkills = skills.data?.filter(item => preview?.skillEnabled?.[item.name] ?? item.enabled).length;
  const reauth = services.needsAuthorization;

  return (
    <>
      <MobilePageHeader onBack={() => router.push('/')} subtitle="技能、工具、外部服务与接线工作台" title="能力" />
      <PageColumn className="max-md:px-3 max-md:py-4">
        <PageHeader className="max-md:hidden" description="管理 Alia 可调用的技能、硬件工具、外部服务与模型接线。" title="能力" />
        {skills.error !== undefined && !skills.data && (
          <RequestError error={skills.error} onRetry={() => { void skills.mutate(); }} retrying={skills.isValidating} title="无法读取技能" />
        )}
        <div className="grid gap-5 md:grid-cols-2 md:gap-4">
          <EntryCard detail={preview?.lastSkillUse && lastUsedLine([preview.lastSkillUse], now)} headline={enabledSkills === undefined ? '—' : `${enabledSkills} 项可用`} href="/capabilities/skills" icon={TYPE_ICONS.skills} title="技能" />
          <EntryCard
            headline={toolCount === undefined ? '—' : `${toolCount} 项可用`}
            href="/capabilities/tools"
            icon={TYPE_ICONS.tools}
            detail={preview && lastUsedLine(preview.tools, now)}
            title="工具"
          />
          <EntryCard
            headline={serviceHeadline}
            href="/capabilities/services?view=all"
            icon={TYPE_ICONS.services}
            badge={reauth.length > 0 ? <StatusBadge className="max-w-full whitespace-normal" tone="degraded">{reauth.length === 1 ? `${reauth[0]}需重新授权` : `${reauth[0]}等 ${reauth.length} 项需重新授权`}</StatusBadge> : null}
            detail={preview && lastUsedLine(preview.services, now)}
            title="外部服务"
          />
          <EntryCard
            headline="接线工作台"
            href="/capabilities/graphs"
            icon={TYPE_ICONS.graphs}
            detail="编辑端口、预览计划与回放执行记录"
            title="模型与流程"
          />
        </div>
      </PageColumn>
    </>
  );
}

/* 技能 --------------------------------------------------------------------- */

function skillIcon(skill: SkillResponse): LucideIcon {
  return SKILL_ICONS.get(skill.category) ?? TYPE_ICONS.skills;
}

export function SkillsView() {
  const all = useSearchParams().get('view') === 'all';
  const skills = useData(listSkills, {});
  const preview = usePreview();
  const list = skills.data?.map(skill => ({ ...skill, enabled: preview?.skillEnabled?.[skill.name] ?? skill.enabled })) ?? [];
  const enabled = list.filter(item => item.enabled);
  const shown = all ? list : enabled;
  usePageCrumb('技能');

  return (
    <PageColumn>
      <BackButton href="/capabilities" />
      <PageHeader
        actions={<ViewSwitch all={all} available={skills.data ? enabled.length : null} base="/capabilities/skills" total={skills.data?.length ?? null} />}
        description="组合多项基础工具完成特定任务的流程。若依赖的工具停用，对应技能也会暂停。"
        title="技能"
      />
      {skills.error !== undefined && !skills.data && (
        <RequestError error={skills.error} onRetry={() => { void skills.mutate(); }} retrying={skills.isValidating} title="无法读取技能" />
      )}
      <FrameSection
        description={skills.data && `共 ${shown.length} 项${all ? `，其中 ${shown.length - enabled.length} 项已停用` : ''}`}
        footer={<span>{mockEnabled ? '仅管理员与维护者可启用或停用。' : '当前管理界面仅支持查看技能状态。'}</span>}
        title={all ? '全部技能' : '当前可用'}
      >
        <FramePanel className="p-0">
          {!skills.data && skills.error === undefined && <Skeleton className="m-4 h-24" />}
          {skills.data && shown.length === 0 && <EmptyState compact title={all ? '还没有接入技能' : '没有可用的技能'} />}
          <RowList>
            {shown.map(skill => (
              <ListRow
                stackOnNarrow
                description={skill.description}
                href={`/capabilities/skills/${encodeURIComponent(skill.name)}`}
                icon={skillIcon(skill)}
                key={skill.id}
                meta={`依赖 ${skill.preferred_tools.length} 项工具`}
                muted={!skill.enabled}
                title={skill.display_name}
                trailing={!skill.enabled && <StateBadge state="disabled" />}
              />
            ))}
          </RowList>
        </FramePanel>
      </FrameSection>
    </PageColumn>
  );
}

export function SkillDetailView({ name }: { name: string }) {
  const skill = useData(getSkill, { path: { name } });
  const data = skill.data;
  const preview = usePreview();
  const maintainer = useIsMaintainer();
  const [saving, setSaving] = useState(false);
  const enabled = preview?.skillEnabled?.[name] ?? data?.enabled ?? false;
  usePageCrumb(data?.display_name ?? '技能');

  return (
    <PageColumn>
      <BackButton href="/capabilities/skills" />
      {skill.error !== undefined && !data && (
        <RequestError error={skill.error} onRetry={() => { void skill.mutate(); }} retrying={skill.isValidating} title="无法读取这个技能" />
      )}
      {!data && skill.error === undefined && <Skeleton className="h-64 rounded-2xl" />}
      {data && (
        <>
          <PageHeader description={data.description} icon={<IconTile icon={skillIcon(data)} size="lg" />} title={data.display_name} />
          <FrameSection title="基本信息">
            <FramePanel className="p-4">
              <DetailList items={[
                { label: '类型', value: '技能' },
                { label: '依赖能力', value: data.preferred_tools.length > 0 ? data.preferred_tools.map(tool => ({ scheduler_create: '定时任务', voice_notify: '语音播报' })[tool] ?? tool).join('、') : '不依赖工具' },
                ...(preview ? [{ label: '可用范围', value: '全体成员' }, { label: '审批策略', value: '无需审批' }] : []),
                { label: '当前状态', value: enabled ? '可用' : '已停用' }
              ]}
              />
            </FramePanel>
          </FrameSection>
          <FrameSection
            description={mockEnabled ? '停用后对全体成员生效 · 仅管理员与维护者可修改' : undefined}
            footer={<Diagnostics hint="技能标识、来源与依赖的工具名" items={[['name', data.name], ['id', data.id], ['source', data.source], ['category', data.category], ['tools', data.preferred_tools.join(', ')]]} />}
            title="管理"
          >
            <FramePanel className="flex items-center justify-between gap-4 p-4">
              <div className="flex flex-col gap-0.5">
                <span className="font-medium text-sm">启用该技能</span>
                <span className="text-muted-foreground text-sm">{preview ? '停用后系统将不再调用该技能。' : '当前管理界面仅支持查看技能状态。'}</span>
              </div>
              <Switch
                aria-label="启用该技能"
                checked={enabled}
                disabled={!preview || !maintainer || saving}
                onCheckedChange={(next) => {
                  setSaving(true);
                  void previewActions.setSkillEnabled(name, next).catch(previewFailed).finally(() => setSaving(false));
                }}
              />
            </FramePanel>
          </FrameSection>
        </>
      )}
    </PageColumn>
  );
}

/* 工具 --------------------------------------------------------------------- */

function PreviewUnavailable({ title }: { title: string }) {
  return (
    <PageColumn>
      <BackButton href="/capabilities" />
      <PageHeader title={title} />
      <Card><Unavailable what={title} /></Card>
    </PageColumn>
  );
}

export function ToolsView() {
  const all = useSearchParams().get('view') === 'all';
  const state = usePreview();
  usePageCrumb('工具');
  if (!mockEnabled) return <LiveToolsView />;
  if (!state) return <PreviewUnavailable title="工具" />;
  const available = state.tools.filter(item => item.state === 'available');
  const shown = all ? state.tools : available;
  return (
    <PageColumn>
      <BackButton href="/capabilities" />
      <PageHeader
        actions={<ViewSwitch all={all} available={available.length} base="/capabilities/tools" total={state.tools.length} />}
        description="操控桌面硬件或读写外部数据的原子能力。涉及状态变更的工具每次执行前均需确认。"
        title="工具"
      />
      <FrameSection
        description={`共 ${shown.length} 项${all || !shown.length ? '' : '，运行正常'}`}
        footer={<span>标有「单次审批」的工具，每次调用前均需人工确认。</span>}
        title={all ? '全部已接入' : '当前可用'}
      >
        <FramePanel className="p-0">
          {!shown.length && <EmptyState compact title={all ? '还没有接入工具' : '当前没有可用的工具'} />}
          <RowList>
            {shown.map(tool => (
              <ListRow
                stackOnNarrow
                description={tool.description}
                href={`/capabilities/tools/${tool.id}`}
                icon={TOOL_ICONS[tool.icon]}
                key={tool.id}
                meta={tool.target}
                muted={tool.state !== 'available'}
                title={tool.name}
                trailing={tool.state === 'available' ? (tool.approval && approvalBadgeJsx) : <StateBadge state={tool.state} />}
              />
            ))}
          </RowList>
        </FramePanel>
      </FrameSection>
    </PageColumn>
  );
}

export function ToolDetailView({ id }: { id: string }) {
  const maintainer = useIsMaintainer();
  const [saving, setSaving] = useState(false);
  const state = usePreview();
  const tool = state ? indexBy(state.tools, item => item.id).get(id) : undefined;
  usePageCrumb(mockEnabled ? tool?.name ?? '工具' : id);

  if (!mockEnabled) return <LiveToolsView name={id} />;
  if (!state) return <PreviewUnavailable title="工具" />;
  if (!tool) return <PageColumn><BackButton href="/capabilities/tools" /><Card><EmptyState title="找不到这个工具" /></Card></PageColumn>;
  const enabled = tool.state !== 'disabled';
  const actionTool = ACTION_TOOLS.get(tool.id);
  return (
    <PageColumn>
      <div className="flex items-center justify-between">
        <BackButton href="/capabilities/tools" />
        <Button render={<Link href={actionTool ? `/actions?tab=history&tool=${encodeURIComponent(actionTool)}` : '/actions?tab=history'} />} variant="ghost">
          {actionTool ? '查看关联请求' : '查看全部动作历史'}
        </Button>
      </div>
      <PageHeader description={`${tool.description}。`} icon={<IconTile icon={TOOL_ICONS[tool.icon]} size="lg" />} title={tool.name} />
      <FrameSection title="基本信息">
        <FramePanel className="p-4">
          <DetailList items={[
            { label: '类型', value: '工具' },
            { label: '作用对象', value: tool.target },
            { label: '可用范围', value: tool.scope },
            { label: '审批策略', value: tool.approval ? '单次审批（每次执行前均需确认，仅当次有效）' : '无需审批' },
            { label: '前置条件', value: tool.precondition },
            { label: '当前状态', value: STATE_BADGES[tool.state].label }
          ]}
          />
        </FramePanel>
      </FrameSection>
      <FrameSection
        description="停用后对全体成员生效 · 仅管理员与维护者可修改"
        footer={<Diagnostics hint="工具标识符、注册来源与参数定义" items={[['tool', tool.id], ['target', tool.target]]} />}
        title="管理"
      >
        <FramePanel className="flex items-center justify-between gap-4 p-4">
          <div className="flex flex-col gap-0.5">
            <span className="font-medium text-sm">启用该工具</span>
            <span className="text-muted-foreground text-sm">停用后系统将不再发起该工具的调用请求。</span>
          </div>
          <Switch
            aria-label="启用该工具"
            checked={enabled}
            disabled={!maintainer || saving || (tool.state !== 'available' && tool.state !== 'disabled')}
            onCheckedChange={(checked) => {
              setSaving(true);
              void previewActions.setToolEnabled(tool.id, checked).then(() => {
                toastManager.add({ type: 'success', title: checked ? `已启用「${tool.name}」` : `已停用「${tool.name}」`, description: '对全体成员生效。' });
              }).catch(previewFailed).finally(() => setSaving(false));
            }}
          />
        </FramePanel>
      </FrameSection>
    </PageColumn>
  );
}

/* 外部服务 ------------------------------------------------------------------ */

function serviceMeta(service: ServiceItem): string {
  return service.usableTools > 0 ? `${service.usableTools} 项可用工具` : '无可用工具';
}

export function ServicesView() {
  const all = useSearchParams().get('view') === 'all';
  const state = usePreview();
  usePageCrumb('外部服务');
  if (!mockEnabled) return <LiveServicesView />;
  if (!state) return <PreviewUnavailable title="外部服务" />;
  const available = state.services.filter(item => item.state === 'available');
  const shown = all ? state.services : available;
  const reauth = state.services.filter(item => item.state === 'reauthorize').length;
  return (
    <PageColumn>
      <BackButton href="/capabilities" />
      <PageHeader
        actions={<ViewSwitch all={all} available={available.length} base="/capabilities/services" total={state.services.length} />}
        description="已接入的第三方服务。服务连接由全员共享，具体可用工具取决于账号权限。"
        title="外部服务"
      />
      <FrameSection
        description={all ? `已接入 ${state.services.length} 项服务${reauth > 0 ? `，其中 ${reauth} 项需重新授权` : ''}` : `共 ${shown.length} 项`}
        footer={<span>外部服务连接由全体成员共享，可调用的工具取决于当前账号权限。</span>}
        title={all ? '全部项目' : '当前可用'}
      >
        <FramePanel className="p-0">
          {!shown.length && <EmptyState compact title={all ? '还没有接入外部服务' : '当前没有可用的外部服务'} />}
          <RowList>
            {shown.map(service => (
              <ListRow
                stackOnNarrow
                description={service.stateNote}
                href={`/capabilities/services/${service.id}`}
                icon={SERVICE_ICONS[service.icon]}
                key={service.id}
                meta={serviceMeta(service)}
                title={service.name}
                trailing={<StateBadge state={service.state} />}
              />
            ))}
          </RowList>
        </FramePanel>
      </FrameSection>
    </PageColumn>
  );
}

function NotLive({ label, reason, variant = 'ghost' }: { label: string, reason: string, variant?: 'ghost' | 'outline' }) {
  return (
    <Tooltip>
      <TooltipTrigger render={<span tabIndex={0} />}>
        <Button disabled variant={variant}>{label}</Button>
      </TooltipTrigger>
      <TooltipPopup>{reason}</TooltipPopup>
    </Tooltip>
  );
}

export function ServiceDetailView({ id }: { id: string }) {
  return mockEnabled ? <PreviewServiceDetail id={id} /> : <LiveServicesView id={id} />;
}

function PreviewServiceDetail({ id }: { id: string }) {
  const maintainer = useIsMaintainer();
  const [connecting, setConnecting] = useState(false);
  const state = usePreview();
  const item = state && indexBy(state.services, entry => entry.id).get(id);
  const service = connecting && item ? { ...item, state: 'connecting' as const, stateNote: '正在模拟重新授权' } : item;
  usePageCrumb(service?.name ?? '外部服务');

  if (!state) return <PreviewUnavailable title="外部服务" />;
  if (!service) return <PageColumn><BackButton href="/capabilities/services?view=all" /><Card><EmptyState title="找不到这项服务" /></Card></PageColumn>;
  const restricted = service.state === 'no-access';
  let toolStatus = '暂不可用';
  if (restricted) toolStatus = '无权限';
  else if (connecting) toolStatus = '等待连接验证';
  else if (service.state === 'available' && service.usableTools > 0) {
    toolStatus = service.usableTools === service.tools.length ? '可用' : '按账号权限';
  }
  return (
    <PageColumn className="max-w-220 gap-5">
      <BackButton href="/capabilities/services?view=all" size="sm" />
      <PageHeader description={<span className="leading-5.5">{service.description}</span>} icon={<IconTile icon={SERVICE_ICONS[service.icon]} size="lg" />} title={service.name} />
      {service.state === 'reauthorize' && (
        <Alert variant="error">
          <CircleAlertIcon />
          <AlertTitle>{service.name}授权已过期</AlertTitle>
          <AlertDescription>凭证已于 {service.expiredAt ? formatDate(service.expiredAt) : '近期'}失效，重新授权后即可恢复。</AlertDescription>
        </Alert>
      )}
      {connecting && (
        <Alert role="status" variant="info">
          <InfoIcon />
          <AlertTitle>正在验证{service.name}连接</AlertTitle>
          <AlertDescription>正在模拟验证服务凭证，验证完成前无法调用工具。</AlertDescription>
        </Alert>
      )}
      <FrameSection title="基本信息">
        <FramePanel className="px-4 py-3.5">
          <DetailList items={[
            { label: '类型', value: '外部服务' },
            { label: '支持操作', value: service.operations },
            { label: '可用范围', value: restricted ? service.stateNote : '全体成员共享同一服务连接' },
            { label: '审批策略', value: service.approvalPolicy },
            { label: '前置条件', value: service.precondition },
            { label: '当前状态', value: service.state === 'reauthorize' ? <span className="text-destructive-foreground">{STATE_BADGES[service.state].label}（{service.stateNote}）</span> : <StateBadge state={service.state} /> }
          ]}
          />
        </FramePanel>
      </FrameSection>
      <FrameSection description={`共 ${service.tools.length} 项${service.state === 'reauthorize' ? '，恢复连接后可用' : ''}`} title="包含的工具">
        <FramePanel className="p-0">
          <RowList className="md:[&>li>*]:py-[13px]">
            {service.tools.map(tool => (
              <ListRow stackOnNarrow description={tool.description} icon={WrenchIcon} key={tool.name} meta={toolStatus} title={tool.name} trailing={tool.approval && approvalBadgeJsx} />
            ))}
          </RowList>
        </FramePanel>
      </FrameSection>
      <FrameSection
        description="全体成员共享该服务连接 · 仅管理员与维护者可操作"
        footer={<Diagnostics hint="服务标识符、连接状态与错误详情" items={[['service', service.id], ['state', service.state]]} />}
        footerClassName="py-[5px]"
        title="连接管理"
      >
        <FramePanel className="p-0">
          <RowList className="md:[&>li>*]:py-[13px]">
            {(service.state === 'reauthorize' || service.state === 'connecting') && (
              <ListRow
                stackOnNarrow
                description="此处仅模拟重新授权，不会连接真实服务。"
                title={connecting ? '正在验证连接' : '重新授权'}
                trailing={(
                  <Button
                    disabled={!maintainer || connecting}
                    onClick={() => {
                      setConnecting(true);
                      void previewActions.reauthorizeService(service.id).catch(previewFailed).finally(() => setConnecting(false));
                    }}
                    size="sm"
                  >
                    {service.state === 'connecting' ? '正在连接' : '重新授权'}
                  </Button>
                )}
              />
            )}
            <ListRow
              stackOnNarrow
              description={`断开后将停用所有${service.name}相关工具，可随时重新接入。`}
              title="断开连接"
              trailing={<NotLive label="断开连接" reason="此预演只模拟重新授权流程" />}
            />
          </RowList>
        </FramePanel>
      </FrameSection>
    </PageColumn>
  );
}
