import type { ActionView } from './actions';
import type { DeviceSummary } from './telemetry';

const DAY = 86_400_000;
const isLight = (view: ActionView) => view.record.tool_name === 'home_assistant_light_control';

interface Activity {
  device: DeviceSummary,
  loaded: boolean,
  pending: ActionView[],
  running: ActionView[],
  unresolved: ActionView[],
  actions: { views: ActionView[] }
}

/** Show recent device operations, but never time out a still-unconfirmed resource. */
export function deviceActivity({ device, loaded, pending, running, unresolved, actions }: Activity, now: number) {
  const related = (view: ActionView) => {
    if (isLight(view)) return true;
    if (!view.kind.physical) return false;
    const target = view.record.operation?.device;
    return !target || !device.id || target === device.id;
  };
  const outstanding = [...unresolved, ...running].filter(related);
  const inProgress = new Set(outstanding.map(item => item.id));
  const recent = actions.views.filter(view => {
    if (!related(view)) return false;
    const { record } = view;
    if (record.status === 'proposed' && record.requires_confirmation) return false;
    if (record.status === 'cancelled' && !record.approved_at) return false;
    const lastUpdate = record.operation?.stoppedAt ?? Date.parse(record.updated_at);
    return now - lastUpdate < DAY;
  });
  const pendingLights = pending.filter(isLight).length;
  const neck = outstanding.find(view => view.part === '头部云台');
  const speaker = outstanding.find(view => view.part === '扬声器');
  const lamp = outstanding.find(isLight);

  function part(name: string, action?: ActionView, external = false) {
    const unknown = !loaded || (!external && device.online !== true);
    let status = unknown ? '未确认' : '空闲';
    let description = unknown ? '当前部件占用尚未确认' : '暂无涉及该部件的执行请求';
    if (external && loaded && pendingLights) description = `有 ${pendingLights} 项待审批调光请求`;
    if (action) {
      status = unknown || unresolved.includes(action) ? '未确认' : '跟进中';
      description = `等待「${action.title}」的${external ? '网关' : '设备'}回执`;
    }
    return { name, action, status, description };
  }

  return {
    recent,
    outstanding,
    recentOutstanding: recent.filter(view => inProgress.has(view.id)).length,
    pendingLights,
    neck: part('头部云台', neck),
    speaker: part('扬声器', speaker),
    lamp: part('台灯', lamp, true)
  };
}
