'use client';

import Link from 'next/link';

import { PostureDisc } from '@/components/alia/dot-field';
import { StatusBadge } from '@/components/alia/status-badge';
import { PhaseBadge, QueryResultButton, RequestPanel } from '@/components/console/action-panels';
import { MeasuredPosture } from '@/components/console/measured-posture';
import { Telemetry } from '@/components/console/telemetry';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Frame, FrameFooter, FrameHeader, FramePanel, FrameTitle } from '@/components/ui/frame';
import { listSensors } from '@/lib/api/generated';
import { accessLost, actionPhase, needsReceipt, outcomeLine, withExpiry } from '@/lib/console/actions';
import type { ActionView } from '@/lib/console/actions';
import type { deviceActivity } from '@/lib/console/device-activity';
import { formatSensorValue } from '@/lib/console/sensors';
import type { DeviceSummary } from '@/lib/console/telemetry';
import { formatAgo, formatClockSeconds } from '@/lib/console/time';
import { useData } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';
import type { PreviewState } from '@/lib/preview/data';
import { cn } from '@/lib/utils';

interface FocusProps {
  pending: ActionView[],
  active?: ActionView,
  expired?: ActionView,
  online: boolean | null,
  now: number
}

function FocusPanel({ view, online, now }: { view: ActionView, online: boolean | null, now: number }) {
  const { record, kind, title } = view;
  const phase = actionPhase(record, now);
  const expired = phase === 'expired';
  const sent = phase === 'dispatched';
  const disconnected = !expired && kind.physical && online !== true && (sent || needsReceipt(view));
  const href = `/actions/${view.id}`;
  const time = formatClockSeconds(record.updated_at);
  let heading = title;
  let detail: React.ReactNode = outcomeLine(view, phase);
  let status: React.ReactNode = <PhaseBadge phase={phase} view={view} />;
  let actions: React.ReactNode = <Button render={<Link href={href} />} size="xs" variant="outline">查看执行进度</Button>;

  if (expired) {
    heading = `「${title}」已过期`;
    status = <StatusBadge className="min-h-5.5" tone="neutral">已失效</StatusBadge>;
    detail = `已于 ${formatClockSeconds(record.approval_expires_at ?? record.updated_at)} 过期，指令未下发。如需执行，请在对话中重新发起。`;
    actions = null;
  } else if (disconnected || needsReceipt(view)) {
    if (disconnected) {
      heading = `${view.target} ${online === false ? '连接中断' : '连接未确认'}`;
      status = <StatusBadge className="min-h-5.5" tone="unknown">结果未确认</StatusBadge>;
      detail = sent && mockEnabled && online === false
        ? `${time} 已下发「${title}」。设备当前离线，收到最终回执前无法确认执行结果。`
        : `「${title}」尚无最终回执。请查询本次结果，避免重复下发。`;
    }
    actions = (
      <>
        <QueryResultButton view={view} />
        <span className="text-xs text-muted-foreground">只同步回执，不重复执行</span>
      </>
    );
  } else if (mockEnabled && sent && kind.physical && !record.operation && record.approved_at) {
    detail = <span className="block text-xs">■ 已批准 · ■ 已下发 · ◐ 等待接收 · ○ 执行与停稳</span>;
    actions = (
      <>
        <Button render={<Link href={href} />} size="xs" variant="outline">查看进度</Button>
        <span className="text-xs text-muted-foreground">{time} 已下发 · 等待设备确认</span>
      </>
    );
  }

  return (
    <FramePanel className={cn('flex flex-col gap-2 p-3', disconnected && 'border-destructive')}>
      <div className="flex items-center justify-between gap-2">
        <Link className={cn('min-w-0 font-medium text-sm hover:underline', disconnected && 'text-destructive-foreground')} href={href}>{heading}</Link>
        {status}
      </div>
      <p className="text-[13px] leading-5 text-muted-foreground">{detail}</p>
      {actions != null && <div className="flex items-center gap-2 [&>button]:h-7">{actions}</div>}
    </FramePanel>
  );
}

export function MobileActionFocus({ pending, active, expired, online, now }: FocusProps) {
  const attention = active ?? expired;
  const first = pending.at(0);
  const remaining = attention ? pending : pending.slice(1);
  const next = remaining.at(0);
  const showExpiry = !active && Boolean(expired);
  let label = pending.length ? `全部 ${pending.length} 项` : '查看动作';
  if (attention && pending.length) label = showExpiry ? '前往' : '前往审批';
  const more = next ? `另有 ${remaining.length} 项待审批：${next.title}` : '暂无其他待审批项';
  return (
    <Frame>
      {attention
        ? <FocusPanel now={now} online={online} view={attention} />
        : (first ? <RequestPanel compact showSource view={first} /> : <FramePanel className="p-3 text-sm">没有待你决定的事。</FramePanel>)}
      <FrameFooter className="mt-1 flex items-center justify-between gap-1.5 py-1 pe-2 ps-2.5 text-muted-foreground text-xs">
        <span>{showExpiry && next ? withExpiry(more, next.record, now) : more}</span>
        <Link className="relative shrink-0 font-medium text-foreground hover:underline pointer-coarse:after:absolute pointer-coarse:after:-inset-x-2 pointer-coarse:after:inset-y-[-5px]" href="/actions">{label} ›</Link>
      </FrameFooter>
    </Frame>
  );
}

interface EnvironmentProps {
  device: DeviceSummary,
  preview: PreviewState['device'] | null,
  offline: boolean,
  now: number,
  activity: ReturnType<typeof deviceActivity>,
  service: React.ReactNode,
  companion: React.ReactNode
}

export function MobileEnvironment({ preview, offline, now, activity, service, companion, device }: EnvironmentProps) {
  const sensors = useData(listSensors, {}, { refreshInterval: 5000 });
  const { online } = device;
  const { neck, speaker, lamp, pendingLights } = activity;
  const light = pendingLights && lamp.status === '空闲' ? `${pendingLights} 项待审` : lamp.status;
  const samples = accessLost(sensors.error) ? undefined : sensors.data;
  const readings = samples?.filter(sensor => sensor.online).slice(0, 4) ?? [];
  const stale = offline || sensors.error !== undefined || (preview && online !== true);
  const chip = 'h-5.5 rounded-sm bg-muted px-1.75 font-normal text-xs! text-muted-foreground sm:h-5.5';
  const panel = 'overflow-hidden border-input p-0 shadow-alia before:hidden';
  return (
    <Frame>
      <FrameHeader className="mb-1 flex-row items-center justify-between gap-1 pt-2 pe-2.5 pb-1.5 ps-3">
        <FrameTitle className="font-medium text-[13px] leading-5"><Link href={preview ? '/devices/pi-5' : '/devices'}>{device.name} 与环境</Link></FrameTitle>
        <span className="shrink-0 text-muted-foreground text-xs">{online === false ? '设备离线 · 上次采样' : (stale ? '读数未更新' : '每 5 秒刷新')}</span>
      </FrameHeader>
      {preview
        ? (
          <FramePanel className={cn(panel, 'px-3 pt-3 pb-2.5')}>
            <div className="flex items-center gap-3">
              <PostureDisc {...preview.posture} className={online === true ? undefined : 'grayscale'} />
              <Telemetry staleLabelInHeader className="flex-1" stale={online !== true} telemetry={preview.telemetry} />
            </div>
            <div className="mt-2.5 flex flex-wrap gap-1.5 border-t pt-2.5">
              <Badge className={chip} variant="secondary">云台：{neck.status}</Badge>
              <Badge className={chip} variant="secondary">扬声器：{speaker.status}</Badge>
              <Badge className={chip} variant="secondary">灯具：{light}</Badge>
            </div>
          </FramePanel>
        )
        : <FramePanel className="p-3"><MeasuredPosture device={device} /></FramePanel>}
      {(readings.length > 0 || sensors.error !== undefined) && (
        <FramePanel className={cn(panel, 'grid grid-cols-2')}>
          {sensors.error !== undefined && <div className="col-span-2 flex items-center justify-between gap-2 p-3 text-xs text-warning-foreground">环境读数未更新<Button onClick={() => { void sensors.mutate(); }} size="xs" variant="outline">重试</Button></div>}
          {readings.map((sensor, index) => (
            <div className={cn('flex min-w-0 items-center justify-between gap-1.5 px-3 py-2.25 odd:border-e', index > 1 && 'border-t')} key={sensor.sensor_id}>
              <span className="flex min-w-0 flex-col gap-px text-xs text-muted-foreground">
                <span>{sensor.display_name}</span>
                {stale ? <span>上次采样</span> : sensor.latest_timestamp && <span className="text-muted-foreground">{preview && sensor.sensor_id === 'desk:presence' ? '人体传感器' : formatAgo(sensor.latest_timestamp, now)}</span>}
              </span>
              <span className="max-w-[55%] text-end font-medium text-[13px] leading-5">{formatSensorValue(sensor)}</span>
            </div>
          ))}
        </FramePanel>
      )}
      <FramePanel className={cn(panel, 'divide-y')}>
        {service}
        {companion}
      </FramePanel>
    </Frame>
  );
}
