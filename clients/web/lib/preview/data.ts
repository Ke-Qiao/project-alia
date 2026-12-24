/** Example records for the browser's explicitly enabled mock console. */

export const EXAMPLE_QUESTION = '今天要改报告，也要整理项目，我该先做什么？';

export interface PersonaVersion {
  version: number,
  publishedAt: string,
  changeNote?: string,
  /** The answer to EXAMPLE_QUESTION written for this version; never borrowed from another version. */
  example: string | null,
  guidance?: string,
  greeting?: string,
  voice?: string
}

export type PersonaScope = 'all' | 'staff';

export interface Persona {
  id: string,
  ownerId?: string,
  name: string,
  summary: string,
  description: string,
  versions: PersonaVersion[],
  /** Set on a private draft, which has no versions until it is published. */
  draft?: { guidance: string, example: string | null, greeting: string, voice: string },
  scope?: PersonaScope
}

export interface MemoryHistoryItem {
  title: string,
  at: string,
  detail: string,
  ref?: string
}

export type MemoryCategory = 'core' | 'preference' | 'relation' | 'experience' | 'habit';

export interface MemoryEntry {
  id: string,
  content: string,
  category: MemoryCategory,
  confidence: number,
  inferred: boolean,
  sensitive: boolean,
  replaced: boolean,
  sourceLine: string,
  updatedAt: string,
  trigger: string,
  tags: string[],
  history: MemoryHistoryItem[]
}

export type CapabilityState = 'available' | 'unavailable' | 'disabled' | 'reauthorize' | 'connecting' | 'no-access';

export interface ToolItem {
  id: string,
  name: string,
  description: string,
  icon: 'cpu' | 'lightbulb' | 'volume' | 'camera' | 'wrench',
  target: string,
  scope: string,
  approval: boolean,
  precondition: string,
  state: CapabilityState,
  lastUsed: string | null
}

export interface ServiceTool {
  name: string,
  description: string,
  approval: boolean
}

export interface ServiceItem {
  id: string,
  name: string,
  description: string,
  icon: 'calendar' | 'cloud-sun' | 'newspaper' | 'plug',
  operations: string,
  approvalPolicy: string,
  precondition: string,
  state: CapabilityState,
  /** Why it is in that state, in the user's words. */
  stateNote: string,
  tools: ServiceTool[],
  usableTools: number,
  expiredAt?: string,
  lastUsed: string | null
}

export interface ShadowRecord {
  id: string,
  title: string,
  detail: string,
  wouldTrigger: boolean
}

export interface PreviewState {
  version: number,
  device: {
    id: string,
    name: string,
    online: boolean,
    connectedAt: string,
    telemetry: { chipTempC: number, chipTempMaxC: number, memoryUsedGb: number, memoryTotalGb: number, micDb: number },
    posture: { pitch: number, yaw: number, roll: number },
    idleParts: Array<{ name: string, note: string }>
  },
  personas: Persona[],
  current: { personaId: string, version: number },
  personaSelections?: Record<string, { personaId: string, version: number }>,
  skillEnabled?: Record<string, boolean>,
  lastSkillUse?: { name: string, lastUsed: string },
  memories: MemoryEntry[],
  memorySettings: { mode: 'off' | 'manual' | 'auto', pausedUntil: string | null },
  memberMemory?: Record<string, Pick<PreviewState, 'memories' | 'memorySettings'>>,
  tools: ToolItem[],
  services: ServiceItem[],
  serverStartedAt?: string,
  companion: { admittedToday: number, nextEarliest: string, shadow: ShadowRecord[] }
}

export const PREVIEW_VERSION = 1;

const HOUR = 3_600_000;
const DAY = 24 * HOUR;

function iso(at: number): string {
  return new Date(at).toISOString();
}

export function createPreviewState(now: number): PreviewState {
  const today = (h: number, m: number) => {
    const at = new Date(now);
    at.setHours(h, m, 0, 0);
    return at.toISOString();
  };
  return {
    version: PREVIEW_VERSION,
    device: {
      id: 'pi-5',
      name: '书桌 Pi-5',
      online: true,
      connectedAt: iso(now - 3 * HOUR),
      telemetry: { chipTempC: 45.2, chipTempMaxC: 85, memoryUsedGb: 3.1, memoryTotalGb: 8, micDb: -14 },
      posture: { pitch: -4, yaw: 11, roll: 0 },
      idleParts: [
        { name: '扬声器', note: '上一条语音已播报完成' },
        { name: '台灯', note: '没有正在执行的调光' }
      ]
    },
    personas: [
      {
        id: 'gentle',
        name: '温和陪伴',
        summary: '语气温和简练，优先确认需求意图',
        description: '语气温和简练，优先确认需求意图。',
        versions: [
          { version: 3, publishedAt: '2026-11-15T02:00:00Z', example: '先改报告吧，它有截止时间。改完再整理项目，到时候我帮你列个清单。报告大概要改多久？' },
          { version: 2, publishedAt: '2026-10-28T02:00:00Z', example: '先改报告，改完再整理项目。需要我帮你记下来吗？' },
          { version: 1, publishedAt: '2026-09-30T02:00:00Z', example: null }
        ]
      },
      {
        id: 'concise',
        name: '简洁助手',
        summary: '直接输出结论与后续步骤',
        description: '直接输出结论与操作建议，适合信息查询与设备控制。',
        versions: [
          { version: 2, publishedAt: '2026-11-20T02:00:00Z', example: '先改报告，它有截止时间。整理项目放到下午。' },
          { version: 1, publishedAt: '2026-10-02T02:00:00Z', example: null }
        ]
      },
      {
        id: 'casual',
        name: '轻松闲聊',
        summary: '语调自然轻松，适合日常交流',
        description: '语调自然轻松，适合日常交流。',
        versions: [
          { version: 1, publishedAt: '2026-10-10T02:00:00Z', example: '报告先搞定吧，截止时间不等人～项目晚点再慢慢理。' }
        ]
      }
    ],
    current: { personaId: 'gentle', version: 3 },
    lastSkillUse: { name: '日程提醒', lastUsed: today(8, 40) },
    memories: [
      {
        id: 'mem-4c1e9a', content: '正在读《沙丘》，上次停在第三章，厄拉科斯的夜晚那一段。', category: 'experience', confidence: 0.92, inferred: false, sensitive: false, replaced: false,
        sourceLine: '来源：对话「晚间整理」', updatedAt: today(14, 2), trigger: '涉及「阅读」或《沙丘》话题时', tags: ['阅读', '沙丘'],
        history: [
          { title: '首次记录', at: '2026-11-15T12:00:00Z', detail: '对话「周末计划」：记录正在阅读《沙丘》' },
          { title: '内容更新', at: '2026-11-16T12:00:00Z', detail: '对话「关于那本书」：阅读进度更新至第二章' },
          { title: '内容更新', at: today(14, 2), detail: '对话「晚间整理」：进度更新至第三章，旧记录已归档', ref: 'mem 4c1e…9a' }
        ]
      },
      {
        id: 'mem-7a20c1', content: '读书时喜欢把灯调到四成左右，太亮会累。', category: 'preference', confidence: 0.88, inferred: false, sensitive: false, replaced: false,
        sourceLine: '累计提及 2 次', updatedAt: iso(now - DAY), trigger: '调节书房灯光时', tags: ['灯光', '阅读'],
        history: [{ title: '首次记录', at: iso(now - 5 * DAY), detail: '对话「关于那本书」：提到读书时灯光偏暗更舒服' }]
      },
      {
        id: 'mem-3f9b02', content: '希望 Alia 说话简短一点，不要一次讲太多。', category: 'core', confidence: 0.97, inferred: false, sensitive: false, replaced: false,
        sourceLine: '用户明确告知', updatedAt: '2026-11-12T10:00:00Z', trigger: '每次回复', tags: ['说话方式'],
        history: [{ title: '首次记录', at: '2026-11-12T10:00:00Z', detail: '对话「调试舵机」：用户明确要求回答简短' }]
      },
      {
        id: 'mem-0e6d77', content: '工作日早上八点四十左右会问天气。', category: 'habit', confidence: 0.61, inferred: true, sensitive: false, replaced: false,
        sourceLine: '基于 9 次早间会话归纳', updatedAt: iso(now - 2 * DAY), trigger: '工作日早间', tags: ['天气', '早间'],
        history: [{ title: '归纳生成', at: iso(now - 2 * DAY), detail: '基于 9 次早间会话归纳' }]
      },
      {
        id: 'mem-b81c45', content: '最近睡得不太好。', category: 'experience', confidence: 0.9, inferred: false, sensitive: true, replaced: false,
        sourceLine: '用户明确告知 · 仅被动触发时引用', updatedAt: iso(now - 3 * DAY), trigger: '用户主动提起睡眠时', tags: ['睡眠'],
        history: [{ title: '首次记录', at: iso(now - 3 * DAY), detail: '对话「明早提醒」：用户提到最近睡眠不好' }]
      },
      {
        id: 'mem-5d3a10', content: '朋友小林常约周末去爬山，最近一次是上个月。', category: 'relation', confidence: 0.84, inferred: false, sensitive: false, replaced: false,
        sourceLine: '来源：对话「周末计划」', updatedAt: iso(now - 3 * DAY), trigger: '聊到周末安排时', tags: ['朋友', '爬山'],
        history: [{ title: '首次记录', at: iso(now - 3 * DAY), detail: '对话「周末计划」：提到和小林去爬山' }]
      },
      {
        id: 'mem-9c7e2b', content: '晚上十点以后不太想被主动打扰。', category: 'preference', confidence: 0.58, inferred: true, sensitive: false, replaced: false,
        sourceLine: '基于多次晚间未响应记录推断', updatedAt: iso(now - 4 * DAY), trigger: '晚间主动搭话前', tags: ['主动陪伴'],
        history: [{ title: '归纳生成', at: iso(now - 4 * DAY), detail: '基于多次晚间未响应记录推断' }]
      },
      {
        id: 'mem-2a4f6e', content: '上次读到第二章。', category: 'experience', confidence: 0.8, inferred: false, sensitive: false, replaced: true,
        sourceLine: '已被今日更新记录替代', updatedAt: today(14, 2), trigger: '涉及「阅读」话题时', tags: ['阅读'],
        history: [{ title: '已替代', at: today(14, 2), detail: '对话「晚间整理」：被新的阅读进度替代' }]
      }
    ],
    memorySettings: { mode: 'auto', pausedUntil: null },
    tools: [
      { id: 'turn-head', name: '云台转向', description: '控制头部云台的水平旋转与俯仰角度', icon: 'cpu', target: '书桌 Pi-5', scope: '全体成员', approval: true, precondition: '书桌 Pi-5 在线且头部云台未被占用', state: 'available', lastUsed: today(13, 20) },
      { id: 'light', name: '灯光调节', description: '调节书房灯具亮度', icon: 'lightbulb', target: '书房灯', scope: '全体成员', approval: true, precondition: '家居网关在线', state: 'available', lastUsed: iso(now - 3 * HOUR) },
      { id: 'volume', name: '音量调节', description: '调节设备扬声器音量', icon: 'volume', target: '书桌 Pi-5', scope: '全体成员', approval: true, precondition: '书桌 Pi-5 在线', state: 'available', lastUsed: iso(now - 2 * HOUR) },
      { id: 'camera', name: '拍照', description: '用设备摄像头拍一张照片', icon: 'camera', target: '书桌 Pi-5', scope: '管理员', approval: true, precondition: '书桌 Pi-5 在线且摄像头已授权', state: 'disabled', lastUsed: null }
    ],
    services: [
      {
        id: 'calendar', name: '日历', description: '查询、创建与管理个人日历日程。', icon: 'calendar', operations: '查询、创建与删除日程事项', approvalPolicy: '读取免审；创建与删除操作需单次审批', precondition: '有效的第三方日历访问凭证',
        state: 'reauthorize', stateNote: '授权已于 11 月 21 日过期，当前无法读写日程', expiredAt: '2026-11-21T01:12:00Z', usableTools: 0, lastUsed: null,
        tools: [
          { name: '查询日程', description: '查询指定日期范围内的日程安排', approval: false },
          { name: '新建日程', description: '在日历中创建新的日程事项', approval: true },
          { name: '删除日程', description: '移除日历中的指定日程事项', approval: true }
        ]
      },
      {
        id: 'weather', name: '天气', description: '查询当日及未来数日的天气预报。', icon: 'cloud-sun', operations: '查询实时天气与预报', approvalPolicy: '只读，无需审批', precondition: '服务连接正常',
        state: 'available', stateNote: '查询当日及未来数日的天气预报', usableTools: 2, lastUsed: iso(now - DAY + 7 * HOUR),
        tools: [
          { name: '实时天气', description: '查询当前所在地的天气', approval: false },
          { name: '天气预报', description: '查询未来数日的天气预报', approval: false }
        ]
      },
      {
        id: 'news', name: '新闻', description: '获取当日新闻资讯摘要。', icon: 'newspaper', operations: '获取新闻摘要', approvalPolicy: '只读，无需审批', precondition: '服务连接正常',
        state: 'available', stateNote: '获取当日新闻资讯摘要', usableTools: 1, lastUsed: null,
        tools: [{ name: '新闻摘要', description: '获取当日新闻资讯摘要', approval: false }]
      },
      {
        id: 'album', name: '家庭相册', description: '浏览家庭相册中的照片。', icon: 'plug', operations: '浏览相册与照片', approvalPolicy: '只读，无需审批', precondition: '资源所有者授权',
        state: 'no-access', stateNote: '连接正常，仅限资源所有者调用', usableTools: 0, lastUsed: null,
        tools: [{ name: '浏览相册', description: '列出相册中的照片', approval: false }]
      }
    ],
    serverStartedAt: iso(now - 3 * DAY),
    companion: {
      admittedToday: 1,
      nextEarliest: today(14, 17),
      shadow: [
        { id: 'sh-1', title: '邀请你继续读《沙丘》', detail: '满足全部触发条件，启用模式下将发起搭话', wouldTrigger: true },
        { id: 'sh-2', title: '确认明早的提醒', detail: '未满足条件：前序搭话未获响应且处于冷却期内', wouldTrigger: false },
        { id: 'sh-3', title: '聊聊周末计划', detail: '未满足条件：已达到当日触发次数上限', wouldTrigger: false }
      ]
    }
  };
}
