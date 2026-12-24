import type { DeviceInfo, DeviceStatus, HealthResponse } from '@/lib/api/generated/types.gen';

export interface DeviceSummary {
  name: string,
  /** Only a successful status probe can establish a connection. */
  online: boolean | null,
  id: string | null,
  state: 'loading' | 'unavailable' | 'unknown' | 'online' | 'offline'
}

export function summarizeDevice(info: DeviceInfo | null | undefined, probe: DeviceStatus | undefined, failed?: number): DeviceSummary {
  const unavailable = failed === 403 || failed === 404 || failed === 401;
  const current = failed === undefined ? probe : undefined;
  const sameDevice = !current || info?.device_id === current.device_id;
  const name = unavailable ? '设备' : (sameDevice && info?.device_name) || current?.device_id || '设备';
  const online = current?.online ?? null;
  const id = unavailable ? null : current?.device_id ?? info?.device_id ?? null;
  if (online !== null) return { name, online, id, state: online ? 'online' : 'offline' };
  let state: DeviceSummary['state'] = 'loading';
  if (failed !== undefined) state = unavailable ? 'unavailable' : 'unknown';
  return { name, online, id, state };
}

const HEALTHY = new Set(['ok', 'healthy']);

/** An empty report, a failed read and a degraded module have different meanings. */
export function summarizeHealth(data: HealthResponse | undefined, failed: boolean) {
  const modules = failed || !data ? [] : Object.values(data.modules);
  // ModuleRegistry::health exposes "conversation". Older demo snapshots used "interaction".
  const interaction = failed ? undefined : data?.modules.conversation ?? data?.modules.interaction;
  const healthy = modules.filter(item => HEALTHY.has(item.status)).length;
  const total = modules.length;
  const ok = data && total ? HEALTHY.has(data.status) && healthy === total : null;
  let description = '正在读取服务状态';
  if (failed) description = '暂时无法读取服务状态';
  else if (data && !total) description = '服务未报告模块状态';
  else if (ok) description = `${total} 个核心模块运行正常`;
  else if (data) description = healthy < total ? `${total - healthy} 个模块需要关注` : '服务运行受限';
  return {
    healthy, total, ok, description, interaction,
    interactionReady: interaction ? HEALTHY.has(interaction.status) : null
  };
}
