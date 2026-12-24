'use client';

import { CalendarIcon, CircleAlertIcon, InfoIcon, PlugIcon, WrenchIcon } from 'lucide-react';
import { useSearchParams } from 'next/navigation';
import { useEffect, useState } from 'react';

import { Diagnostics } from '@/components/alia/diagnostics';
import { FrameSection, RowList } from '@/components/alia/frame-section';
import { BackButton, PageColumn, PageHeader } from '@/components/alia/page';
import { DetailList, IconTile, ListRow } from '@/components/alia/rows';
import { StatusBadge } from '@/components/alia/status-badge';
import type { StatusTone } from '@/components/alia/status-badge';
import { EmptyState } from '@/components/alia/steps';
import { ViewSwitch } from '@/components/alia/view-switch';
import { RequestError } from '@/components/request-error';
import { usePageCrumb } from '@/components/shell/crumbs';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Card } from '@/components/ui/card';
import { FramePanel } from '@/components/ui/frame';
import { Skeleton } from '@/components/ui/skeleton';
import { toastManager } from '@/components/ui/toast';
import { describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { finishMcpAuthorization, listMcp, restartMcp, startMcpAuthorization, stopMcp } from '@/lib/api/generated';
import type { McpStatus } from '@/lib/api/generated/types.gen';
import { useSession } from '@/lib/auth/session';
import { firstWhere } from '@/lib/collections';
import { formatDate } from '@/lib/console/time';
import { useData, useMutation } from '@/lib/data';

const states: Record<string, { label: string, tone: StatusTone }> = {
  ready: { label: '已连接', tone: 'verified' },
  stopped: { label: '已断开', tone: 'neutral' },
  stopping: { label: '正在断开', tone: 'neutral' },
  connecting: { label: '正在验证连接', tone: 'streaming' },
  authorizing: { label: '等待服务商授权', tone: 'proposed' },
  reauthorize: { label: '需重新授权', tone: 'failed' },
  credentials_required: { label: '需更新凭证', tone: 'failed' },
  failed: { label: '连接失败', tone: 'failed' }
};

const moving = new Set(['connecting', 'authorizing', 'stopping']);

function serviceIcon(id: string) {
  return id === 'calendar' ? CalendarIcon : PlugIcon;
}

function stateOf(service: McpStatus) {
  return states[service.state] ?? { label: service.state, tone: 'neutral' };
}

function listNote(service: McpStatus) {
  if (service.state === 'reauthorize') return '服务需要有效的第三方授权。';
  if (service.state === 'credentials_required') return '请管理员更新服务配置中的凭证。';
  return service.description;
}

export function LiveServicesView({ id }: { id?: string }) {
  const user = useSession()?.user;
  const all = useSearchParams().get('view') === 'all';
  const services = useData(listMcp, user ? {} : null, { refreshInterval: list => (list?.some(item => moving.has(item.state)) ? 1000 : 10000) });
  const rows = services.data;
  const item = firstWhere(rows ?? [], row => row.id === id);
  usePageCrumb(item?.display_name ?? id ?? '外部服务');
  const available = rows?.filter(row => row.state === 'ready' && row.usable_tools > 0);
  const shown = all ? rows : available;
  const action = !id && <ViewSwitch all={all} available={available?.length ?? null} base="/capabilities/services" total={rows?.length ?? null} />;
  return (
    <PageColumn>
      <BackButton href={id ? '/capabilities/services?view=all' : '/capabilities'} />
      <PageHeader actions={action} description={id ? item?.description : '已接入的第三方服务。可用工具取决于当前账号权限。'} icon={item && <IconTile icon={serviceIcon(item.id)} size="lg" />} title={id ? item?.display_name ?? id : '外部服务'} />
      {services.error !== undefined && <RequestError error={services.error} onRetry={() => { void services.mutate(); }} retrying={services.isValidating} title="无法读取服务连接" />}
      {!rows && !services.error && <Skeleton className="h-32" />}
      {id && rows && !item && <Card><EmptyState compact title="找不到这项服务" /></Card>}
      {item && user && <ServiceDetails item={item} key={`${user.id}/${item.id}`} onRefresh={services.mutate} user={user.id} />}
      {!id && shown && <FrameSection description={`共 ${shown.length} 项`} title={all ? '全部项目' : '当前可用'}>
        <FramePanel className="p-0">
          {shown.length === 0 && <EmptyState compact title={all ? '还没有接入外部服务' : '当前没有可用的外部服务'} />}
          <RowList>{shown.map(service => (
            <ListRow
              stackOnNarrow
              description={listNote(service)}
              href={`/capabilities/services/${encodeURIComponent(service.id)}`}
              icon={serviceIcon(service.id)}
              key={service.id}
              meta={service.usable_tools ? `${service.usable_tools} 项可用工具` : '无可用工具'}
              title={service.display_name}
              trailing={<StatusBadge tone={stateOf(service).tone}>{stateOf(service).label}</StatusBadge>}
            />
          ))}</RowList>
        </FramePanel>
      </FrameSection>}
    </PageColumn>
  );
}

function ServiceDetails({ item, onRefresh, user }: { item: McpStatus, onRefresh: () => Promise<unknown>, user: string }) {
  const start = useMutation(startMcpAuthorization);
  const finish = useMutation(finishMcpAuthorization);
  const stop = useMutation(stopMcp);
  const restart = useMutation(restartMcp);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const { id } = item;
  const storageKey = `alia.mcp.authorization.${user}.${id}`;
  const complete = finish.trigger;
  useEffect(() => {
    const receipt = new URLSearchParams(window.location.hash.slice(1)).get('authorization');
    if (!receipt) return;
    window.history.replaceState(window.history.state, '', window.location.pathname + window.location.search);
    const browserKey = sessionStorage.getItem(storageKey);
    if (!browserKey) {
      toastManager.add({ type: 'error', title: '请在发起授权的账号与浏览器标签页中重新授权。' });
      return;
    }
    sessionStorage.removeItem(storageKey);
    async function confirm(body: { browser_key: string, receipt: string }) {
      try {
        await complete({ path: { id }, body });
      } catch {
        // The mutation's error is rendered next to the provider status.
      } finally {
        await onRefresh();
      }
    }
    void confirm({ browser_key: browserKey, receipt });
  }, [complete, id, onRefresh, storageKey]);

  async function act(action: 'authorize' | 'restart' | 'stop') {
    setBusy(true);
    setError(null);
    try {
      if (action === 'authorize') {
        const challenge = await start.trigger({ path: { id } });
        sessionStorage.setItem(storageKey, challenge.browser_key);
        window.location.assign(challenge.authorization_url);
        return;
      }
      if (action === 'stop') await stop.trigger({ path: { id } });
      else await restart.trigger({ path: { id } });
    } catch (error_) {
      setError(describeApiError(error_, aliaApiUrl));
    } finally {
      setBusy(false);
      await onRefresh();
    }
  }

  const operationError = error ?? (finish.error ? describeApiError(finish.error, aliaApiUrl) : null);
  const status = stateOf(item);
  const needsGrant = item.state === 'reauthorize';
  const waiting = item.state === 'authorizing';
  const connecting = item.state === 'connecting';
  let authorizationNote = '完成服务商授权并验证连接后，工具即可恢复。';
  if (item.error === 'Provider authorization was declined.') authorizationNote = '你已取消服务商授权。可重新发起授权。';
  if (item.error === 'Could not verify or store the new authorization.') authorizationNote = '服务未能验证或保存新授权。请重新授权，或请管理员检查服务配置。';
  if (item.error === 'Authorization timed out. Start again.') authorizationNote = '授权已超时，请重新发起。';
  const canRestart = item.state === 'failed' || item.state === 'stopped' || item.state === 'credentials_required';
  return (
    <>
      {(needsGrant || item.state === 'credentials_required') && <Alert variant="error">
        <CircleAlertIcon /><AlertTitle>{item.display_name}{needsGrant ? '需要重新授权' : '需要更新凭证'}</AlertTitle>
        <AlertDescription>{needsGrant ? authorizationNote : '请管理员更新配置中的凭证，再重新连接。'}</AlertDescription>
      </Alert>}
      {(waiting || connecting) && <Alert><InfoIcon />
        <AlertTitle>{waiting ? '正在等待服务商授权' : `正在验证${item.display_name}连接`}</AlertTitle>
        <AlertDescription>{waiting ? '请在服务商页面确认授权。' : '正在等待服务确认连接，完成后即可使用。'}</AlertDescription>
      </Alert>}
      {operationError && <Alert variant="error"><CircleAlertIcon /><AlertTitle>连接操作未完成</AlertTitle><AlertDescription>{operationError}</AlertDescription></Alert>}
      <FrameSection title="基本信息"><FramePanel className="p-4"><DetailList items={[
        { label: '类型', value: '外部服务' }, { label: '可用范围', value: item.required_role ? `服务凭证所属账号 · ${item.required_role}` : '服务凭证所属账号' },
        { label: '审批策略', value: item.require_confirmation ? '每次执行需要审批' : '无需单次审批' },
        { label: '当前状态', value: status.label }
      ]}
      /></FramePanel></FrameSection>
      <FrameSection description={`当前账号可用 ${item.usable_tools} 项`} title="包含的工具"><FramePanel className="p-0">
        {item.catalog.length === 0 && <EmptyState compact title={item.state === 'ready' ? '此服务没有提供工具' : '连接后读取工具清单'} />}
        <RowList>{item.catalog.map(tool => (
          <ListRow
            stackOnNarrow
            description={tool.description}
            href={item.usable_tools > 0 ? `/capabilities/tools/${encodeURIComponent(tool.name)}` : undefined}
            icon={WrenchIcon}
            key={tool.name}
            meta={item.usable_tools > 0 ? '可用' : '暂不可用'}
            title={tool.title}
            trailing={item.require_confirmation && <StatusBadge tone="proposed">单次审批</StatusBadge>}
          />
        ))}</RowList>
      </FramePanel></FrameSection>
      <FrameSection
        footer={<Diagnostics
          hint="服务标识符、连接状态与错误详情"
          items={[
            ['服务', id], ['状态', status.label], ['状态更新时间', formatDate(item.state_since)],
            ...(item.error ? [['错误详情', item.error] as [string, string]] : [])
          ]}
        />}
        title="连接管理"
      ><FramePanel className="p-0"><RowList>
          {(needsGrant || waiting) && <ListRow
            stackOnNarrow
            description={item.can_reauthorize ? '前往服务商页面登录并确认授权。' : '请服务凭证所属账号完成授权。'}
            title="重新授权"
            trailing={item.can_reauthorize && <Button disabled={busy} onClick={() => { void act('authorize'); }} size="sm">{waiting ? '重新发起授权' : '重新授权'}</Button>}
          />}
          {connecting && <ListRow stackOnNarrow description="正在等待服务确认连接。" title="正在验证连接" trailing={<StatusBadge tone="streaming">正在验证连接</StatusBadge>} />}
          {canRestart && item.can_manage && <ListRow stackOnNarrow description="使用此服务已配置的凭证建立连接。" title="重新连接" trailing={<Button disabled={busy} onClick={() => { void act('restart'); }} size="sm">重新连接</Button>} />}
          {item.can_manage && item.state !== 'stopped' && item.state !== 'stopping' && <ListRow stackOnNarrow description="断开后将停用这项服务的工具。" title="断开连接" trailing={<Button disabled={busy} onClick={() => { void act('stop'); }} size="sm" variant="outline">断开连接</Button>} />}
        </RowList></FramePanel></FrameSection>
    </>
  );
}
