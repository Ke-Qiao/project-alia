'use client';

import Link from 'next/link';

import { Diagnostics } from '@/components/alia/diagnostics';
import { PostureDisc } from '@/components/alia/dot-field';
import { FrameSection, RowList } from '@/components/alia/frame-section';
import { PageColumn, PageHeader } from '@/components/alia/page';
import { ListRow } from '@/components/alia/rows';
import { StatusBadge } from '@/components/alia/status-badge';
import { EmptyState } from '@/components/alia/steps';
import { HistoryRow, PhaseBadge, ProgressPanel, QueryResultButton, StopButton } from '@/components/console/action-panels';
import { MeasuredPosture } from '@/components/console/measured-posture';
import { Telemetry } from '@/components/console/telemetry';
import { RequestError } from '@/components/request-error';
import { usePageCrumb } from '@/components/shell/crumbs';
import { Button } from '@/components/ui/button';
import { FramePanel } from '@/components/ui/frame';
import { Skeleton } from '@/components/ui/skeleton';
import { listSensors } from '@/lib/api/generated';
import type { SensorSummary } from '@/lib/api/generated/types.gen';
import { accessLost, actionPhase, needsReceipt, useRevalidateAll } from '@/lib/console/actions';
import { deviceActivity } from '@/lib/console/device-activity';
import { usePresence } from '@/lib/console/presence';
import { formatSensorValue } from '@/lib/console/sensors';
import { formatAgo, formatElapsed, useNow } from '@/lib/console/time';
import { useData } from '@/lib/data';
import { usePreview } from '@/lib/preview/store';
import { cn } from '@/lib/utils';

const trayFooter = 'mt-1 px-3.5 pt-1.5 pb-2';
const denseRows = '[&>li>*]:py-[10.5px]';

/** One sensor list, used by 设备 (read) and 设置 · 设备 (manage). */
export function SensorRows({ sensors, now, stale = false }: { sensors: SensorSummary[], now: number, stale?: boolean }) {
  return (
    <RowList>
      {sensors.map(sensor => {
        const available = sensor.online && !stale;
        const age = sensor.latest_timestamp ? formatAgo(sensor.latest_timestamp, now) : null;
        return (
          <ListRow
            stackOnNarrow
            description={<span className="block text-[13px] leading-5">{age ? `${age} · ${available ? '最近采样' : '上次采样'}` : '还没有读数'}</span>}
            key={sensor.sensor_id}
            meta={<span className={cn('text-[13px] leading-5 tabular-nums', available && 'text-foreground')}>{formatSensorValue(sensor)}</span>}
            title={<span className="block leading-5.5">{sensor.display_name}</span>}
            trailing={available ? <StatusBadge tone="verified">在线</StatusBadge> : <StatusBadge tone="unknown">{stale ? '未更新' : '离线'}</StatusBadge>}
          />
        );
      })}
    </RowList>
  );
}

export function DeviceView() {
  const now = useNow();
  const presence = usePresence();
  const { actions, device, loaded } = presence;
  const preview = usePreview()?.device;
  const example = preview?.id === device.id ? preview : null;
  const sensors = useData(listSensors, {}, { refreshInterval: 5000 });
  const readings = accessLost(sensors.error) ? undefined : sensors.data;
  const refresh = useRevalidateAll();
  usePageCrumb(device.name);

  const { recent, recentOutstanding, outstanding, neck, speaker, lamp } = deviceActivity(presence, now);
  const active = outstanding.at(0);
  const parts = [{ ...neck, name: '云台俯仰' }, { ...neck, name: '云台水平转动' }, speaker, lamp];
  const sensorError = sensors.error !== undefined;
  const failed = actions.error !== undefined;

  return (
    <PageColumn className="gap-4" width="wide">
      <PageHeader
        actions={<Button render={<Link href={example ? '/settings/devices/pi-5' : '/settings/device'} />} variant="outline">设备设置</Button>}
        className="md:pb-2"
        description={<span className="leading-5.5">硬件状态、部件占用与传感器读数。物理动作状态以设备实际回执为准。</span>}
        title={device.name}
      />

      {failed && <RequestError error={actions.error} onRetry={() => { void refresh(); }} retrying={actions.isValidating} title={actions.data ? '动作未更新，以下是上次记录' : '无法读取动作'} />}
      <div className="grid min-w-0 items-start gap-4 lg:grid-cols-[minmax(0,1fr)_min(40%,27.5rem)]">
        <div className="flex min-w-0 flex-col gap-4">
          <FrameSection
            action={<Button className="sm:text-[13px]" render={<Link href="/actions?tab=history" />} variant="ghost">全部</Button>}
            description={actions.nextCursor ? '最近 100 条请求中，24 小时内的硬件动作' : '最近 24 小时内的硬件指令与执行结果'}
            footer={actions.data && <span>共 {recent.length} 条记录{recentOutstanding > 0 ? `，${recentOutstanding} 条等待回执` : ''}</span>}
            footerClassName={cn(trayFooter, 'text-xs leading-4')}
            title="动作记录"
          >
            <FramePanel className="p-0">
              {!actions.data && (failed ? <p className="p-4 text-sm">动作记录暂不可用</p> : <Skeleton className="m-4 h-32" />)}
              {loaded && !recent.length && <EmptyState compact title={actions.nextCursor ? '已加载的记录中没有近期硬件动作' : '最近 24 小时没有硬件动作'} />}
              <RowList className={denseRows}>{recent.slice(0, 6).map(view => <HistoryRow key={view.id} now={now} view={view} />)}</RowList>
            </FramePanel>
          </FrameSection>

          <FrameSection description="同一部件的执行结果以设备回执为准" title="部件占用">
            <FramePanel className="p-0">
              {example
                ? (
                  <RowList className={denseRows}>
                    {parts.map(part => (
                      <ListRow
                        description={part.description}
                        href={part.action && `/actions/${part.action.id}`}
                        key={part.name}
                        title={part.name}
                        trailing={<StatusBadge tone={part.status === '空闲' ? 'verified' : (part.status === '跟进中' ? 'streaming' : 'unknown')}>{part.status}</StatusBadge>}
                      />
                    ))}
                  </RowList>
                )
                : <EmptyState compact description="动作记录只说明已知请求，设备尚未提供完整的部件占用表。" title="部件占用未确认" />}
            </FramePanel>
          </FrameSection>
        </div>

        {active
          ? (
            <FrameSection
              compact
              action={<PhaseBadge phase={actionPhase(active.record, now)} view={active} />}
              description={active.sourceLabel ?? active.target}
              footer={(
                <>
                  <span>查询只读取本次执行结果。</span>
                  {needsReceipt(active) && <QueryResultButton view={active} />}
                  <StopButton size="sm" view={active} />
                </>
              )}
              footerClassName="flex-wrap pt-2 pb-1.5 text-xs leading-4"
              title={<Link className="hover:underline" href={`/actions/${active.id}`}>{active.title}</Link>}
            >
              <ProgressPanel view={active} />
              {outstanding.length > 1 && (
                <FramePanel className="p-0">
                  <RowList>{outstanding.slice(1).map(view => <HistoryRow key={view.id} now={now} view={view} />)}</RowList>
                </FramePanel>
              )}
            </FrameSection>
          )
          : (
            <FrameSection description="已提交、等待最终回执的动作" title="执行跟进">
              <FramePanel className="p-0"><EmptyState compact title={loaded ? '暂无执行中的动作' : '执行状态待确认'} /></FramePanel>
            </FrameSection>
          )}
      </div>

      <FrameSection
        action={device.online === null
          ? <StatusBadge tone="unknown">未知</StatusBadge>
          : <StatusBadge tone={device.online ? 'verified' : 'failed'}>{device.online ? '在线' : '离线'}</StatusBadge>}
        description={example && device.online ? `已连续运行 ${formatElapsed(now - Date.parse(example.connectedAt))}` : '头部姿态与设备连接状态'}
        footer={<span>发送停止指令后，请等待设备确认停稳。</span>}
        footerClassName={trayFooter}
        title="实时遥测"
      >
        <FramePanel className="flex min-w-0 items-center gap-7 px-4 py-[19px] max-md:gap-3 max-md:p-3">
          {example
            ? (
              <>
                <PostureDisc {...example.posture} className={device.online === true ? undefined : 'grayscale'} />
                <Telemetry className="flex-1 md:gap-4" stale={device.online !== true} telemetry={example.telemetry} />
              </>
            )
            : <MeasuredPosture device={device} />}
        </FramePanel>
      </FrameSection>

      <FrameSection
        description="环境读数仅用于状态参考，每 5 秒刷新"
        footer={readings && readings.length > 0 && (
          <Diagnostics className="[&_button]:py-px" hint="传感器 ID 与数据源" items={readings.map(sensor => [sensor.display_name, sensor.sensor_id])} />
        )}
        footerClassName="mt-1 px-3.5 py-1.5"
        title="传感器"
      >
        <FramePanel className="p-0">
          {sensorError && (
            <div className="p-4"><RequestError error={sensors.error} onRetry={() => { void sensors.mutate(); }} retrying={sensors.isValidating} title={readings ? '传感器未更新，以下是上次读数' : '无法读取传感器'} /></div>
          )}
          {!readings && !sensorError && <Skeleton className="m-4 h-32" />}
          {readings?.length === 0 && <EmptyState compact description="管理员可以在设备设置中添加传感器。" title="还没有传感器" />}
          {readings && <SensorRows now={now} sensors={readings} stale={sensorError || actions.offline || Boolean(example && device.online !== true)} />}
        </FramePanel>
      </FrameSection>
    </PageColumn>
  );
}
