import type { ActionRecord } from './action-evidence';

export interface ActionFact {
  label: string,
  value: string,
  compactValue?: string
}

export interface ActionPresentation {
  title: string,
  kind: { label: string, physical: boolean },
  icon: 'cpu' | 'light' | 'volume' | 'other',
  facts: ActionFact[],
  summary: string,
  target: string,
  part: string | null
}

const PHYSICAL = { label: '物理动作', physical: true };
const NECK_TITLES = new Map([['user', '转头看你'], ['door', '看向门口'], ['hold', '保持头部姿势']]);

function num(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

function valueText(value: unknown): string {
  return typeof value === 'string' ? value.trim() : '';
}

function demoNeck(args: Record<string, unknown>): ActionPresentation {
  const yaw = num(args.yaw_deg);
  const duration = num(args.duration_ms);
  const target = args.target === 'user' ? '用户' : '目标方向';
  const title = NECK_TITLES.get(valueText(args.target));
  const compactValue = yaw === null ? '保持当前头部姿势' : `水平转向${target}约 ${Math.abs(yaw)}°`;
  const timing = duration === null ? '' : `，预计耗时 ${duration / 1000} 秒`;
  return {
    title: title ?? '转动头部', kind: PHYSICAL, icon: 'cpu', target: '书桌 Pi-5', part: '头部云台',
    facts: [
      { label: '执行内容', value: compactValue + timing, compactValue },
      { label: '占用部件', value: '头部云台（俯仰与水平旋转）' },
      { label: '完成条件', value: '收到设备到位并停稳的回执' },
      { label: '断连处理', value: '保持当前角度，不自动回正；确认停稳前暂停接收新指令' }
    ],
    summary: `${compactValue}${timing} · 占用头部云台`
  };
}

/** The design's dimmer and percentage controls are preview fixtures. Live tools have different parameters. */
export function presentAction(record: ActionRecord, preview: boolean, tool: { adapter: string, cancel: boolean } | null): ActionPresentation {
  const args = typeof record.arguments === 'object' && record.arguments !== null && !Array.isArray(record.arguments) ? record.arguments as Record<string, unknown> : {};
  const parameters = record.arguments == null ? '未提供参数' : JSON.stringify(record.arguments);
  const channel = valueText(args.channel_id) || (record.channel_id?.startsWith('embedded:') ? record.channel_id : '');
  if (tool) {
    if (preview && record.tool_name === 'embodiment_neck_start') return demoNeck(args);
    const label = tool.adapter === 'neck' ? '头部云台' : tool.adapter;
    const part = record.operation?.resources.join('、') || null;
    const title = tool.cancel ? `请求停止${label}` : `执行${label}动作`;
    const summary = tool.cancel ? `停止申请仅针对原动作 ${valueText(args.operation_id) || '（未提供标识）'}` : parameters;
    return {
      title, kind: PHYSICAL, icon: 'cpu', target: record.operation?.device ?? '设备', part, summary,
      facts: [
        { label: '执行内容', value: summary },
        { label: '占用部件', value: part ?? '以设备回执为准' },
        { label: '完成条件', value: '收到设备的最终结果和停稳回执' },
        { label: '断连处理', value: '查询原动作的最新回执，确认前请勿重复下发' }
      ]
    };
  }
  if (record.tool_name === 'home_assistant_light_control') {
    const entity = valueText(args.entity_id);
    const name = preview && entity === 'light.study' ? '书房灯' : (entity || valueText(args.name) || '灯具');
    const brightness = preview ? num(args.brightness_pct) : null;
    const transition = num(args.transition_s);
    const verb = args.state === 'on' ? '打开' : (args.state === 'off' ? '关闭' : null);
    const title = brightness === null ? `${verb ?? '控制'}${name}` : `把${name}调到 ${brightness}%`;
    const content = brightness === null
      ? (verb ? title : parameters)
      : `将${name}亮度调节至 ${brightness}%${transition === null ? '' : `（渐变耗时 ${transition} 秒）`}`;
    return {
      title, kind: { label: '家居', physical: false }, icon: 'light', target: '家居网关', part: null, summary: content,
      facts: [
        { label: '执行内容', value: content },
        { label: '占用部件', value: '不占用本体部件（仅调节外部灯具）' },
        { label: '完成条件', value: brightness === null ? '家居网关返回执行结果' : `收到家居网关回报目标亮度已达 ${brightness}%` },
        { label: '异常处理', value: brightness === null ? '实际开关状态请在家居网关核对' : '保持当前亮度，系统不自动重试' }
      ]
    };
  }
  if (record.tool_name === 'embedded_volume_control') {
    const volume = preview ? num(args.volume) : null;
    const capture = num(args.capture_volume);
    const playback = num(args.playback_volume);
    const read = args.operation === 'get';
    const parts = [
      capture !== null && '麦克风',
      (playback !== null || volume !== null) && '扬声器'
    ].filter(Boolean).join('与') || '设备';
    const gain = [
      capture !== null && `麦克风增益 ${capture}×`,
      playback !== null && `扬声器增益 ${playback}×`
    ].filter(Boolean).join('、');
    const content = volume === null ? (read ? '读取麦克风与扬声器的当前音量' : (gain || parameters)) : `将扬声器音量调到 ${volume}%`;
    const target = preview ? '书桌 Pi-5' : (channel || '设备');
    return {
      title: read ? '读取设备音量' : `调节${parts}音量`, kind: PHYSICAL, icon: 'volume', part: read ? null : parts, target,
      facts: [
        { label: '执行内容', value: content },
        { label: '目标设备', value: target },
        { label: '完成条件', value: '收到设备返回的音量设置' }
      ],
      summary: `${content} · ${target}`
    };
  }
  return {
    title: record.tool_name, kind: { label: '外部动作', physical: false }, icon: 'other',
    facts: [{ label: '执行内容', value: parameters }], summary: parameters, target: '服务端', part: null
  };
}
