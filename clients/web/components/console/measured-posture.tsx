'use client';

import { PostureDisc } from '@/components/alia/dot-field';
import { StatusBadge } from '@/components/alia/status-badge';
import { Skeleton } from '@/components/ui/skeleton';
import { getBoundDevicePosture } from '@/lib/api/generated';
import { ApiError } from '@/lib/api-error';
import type { DeviceSummary } from '@/lib/console/telemetry';
import { formatClockSeconds, formatDuration } from '@/lib/console/time';
import { useData } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';

/** A failed device read never advances the timestamp or confirms a cached angle. */
export function MeasuredPosture({ device }: { device: DeviceSummary }) {
  const { data, error } = useData(getBoundDevicePosture, mockEnabled ? null : {}, {
    refreshInterval: 5000,
    refreshWhenOffline: true,
    errorRetryInterval: 5000,
    shouldRetryOnError: problem => problem instanceof ApiError && (problem.status === 503 || problem.status === 0)
  });
  if (mockEnabled) {
    return <span className="text-muted-foreground text-sm">{device.state === 'loading' ? '正在读取设备' : '没有可访问的设备，无法读取头部姿态'}</span>;
  }
  const failed = error !== undefined;
  if (!data && !failed) return <Skeleton aria-label="正在读取头部姿态" className="h-16 w-full" />;
  const code = error instanceof ApiError ? error.status : undefined;
  const reportable = device.state !== 'unavailable' && (!failed || code === 503 || code === 0);
  const sample = reportable ? data?.sample : null;
  if (sample) {
    const historical = failed || device.online !== true || data?.status === 'stale';
    return (
      <div className="flex min-w-0 flex-wrap items-center gap-4">
        <PostureDisc className={historical ? 'grayscale' : undefined} pitch={sample.pitch} roll={sample.roll} showEnvelope={false} yaw={sample.yaw} />
        <div className="flex min-w-0 flex-col items-start gap-1.5">
          <StatusBadge tone={historical ? 'unknown' : 'verified'}>{historical ? '上次实测' : '传感器实测'}</StatusBadge>
          <time className="text-muted-foreground text-xs tabular-nums" dateTime={sample.sampled_at}>采样于 {formatClockSeconds(sample.sampled_at)}</time>
          <span className="break-all text-muted-foreground text-xs">{sample.sensor_id}</span>
          {historical && <span className="text-xs">{failed || device.online !== true ? '设备暂不可达，当前姿态未知' : `样本已过期 · 查询时已过去 ${formatDuration(sample.age_ms)}`}</span>}
        </div>
      </div>
    );
  }
  let message = device.state === 'unavailable' ? '没有可访问的设备' : '传感器尚无有效读数';
  if (failed) {
    if (code === 404) message = '没有可访问的设备';
    else if (code === 403 || code === 401) message = '当前账号无法读取设备姿态';
    else message = '设备暂不可达，当前姿态未知';
  } else if (data?.status === 'sensor_missing') message = '设备未接入头部姿态传感器';
  else if (data?.status === 'invalid_sample') message = '传感器样本无效，无法确认姿态';
  return (
    <div className="flex flex-col items-start gap-1.5">
      <span className="text-sm font-medium">头部姿态</span>
      <span className="text-muted-foreground text-sm">{message}</span>
    </div>
  );
}
