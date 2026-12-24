import type {
  AgentEvent,
  CompanionPolicy,
  Conversation,
  EffectRecord,
  HealthResponse,
  Message,
  SensorSummary,
  SkillResponse,
  UserResponse
} from '@/lib/api/generated/types.gen';

export interface MockAccount {
  user: UserResponse,
  /** Mock-only sign-in password. These accounts do not exist on any server. */
  password: string
}

export interface MockDataset {
  accounts: MockAccount[],
  health: HealthResponse,
  approvalExamples: ReadonlyArray<{ id: string, windowSeconds: number, receipt: string }>,
  /** Builds the console records, timed relative to `now`. */
  createRecords: (now: number) => MockRecords
}

/** Records whose timestamps are relative to the moment the mock host is first seeded. */
export interface MockRecords {
  effects: EffectRecord[],
  conversations: Conversation[],
  messages: Record<string, Message[]>,
  events: Record<string, AgentEvent[]>,
  sensors: SensorSummary[],
  skills: SkillResponse[],
  policy: { policy: CompanionPolicy, revision: number }
}

const ADMIN_ID = '0b6f3c1e-5a52-4c8e-9a54-1f0d6a7e0001';
export const DEMO_NECK_ID = 'e-4a7c9';
export const DEMO_LIGHT_ID = 'e-2c18f';

/**
 * Seed data for the in-browser mock host. Shapes come from the generated
 * OpenAPI types; module names and status values follow what
 * packages/alia-server/src/api/health.rs can return.
 */
export const mockDataset: MockDataset = {
  approvalExamples: [
    { id: DEMO_NECK_ID, windowSeconds: 38, receipt: '设备已确认停稳' },
    { id: DEMO_LIGHT_ID, windowSeconds: 220, receipt: '家居网关已确认灯光亮度为 40%' }
  ],
  accounts: [
    {
      password: 'alia-mock-admin',
      user: {
        id: ADMIN_ID,
        email: 'admin@alia.test',
        name: '林知夏',
        role: 'admin',
        status: 'active',
        created_at: '2026-09-07T02:15:00Z',
        updated_at: '2026-11-10T12:00:00Z',
        last_login_at: '2026-11-10T12:00:00Z'
      }
    },
    {
      password: 'alia-mock-member',
      user: {
        id: '0b6f3c1e-5a52-4c8e-9a54-1f0d6a7e0002',
        email: 'member@alia.test',
        name: '陈默',
        role: 'user',
        status: 'active',
        created_at: '2026-10-01T08:30:00Z',
        updated_at: '2026-10-01T08:30:00Z',
        last_login_at: null
      }
    },
    {
      password: 'alia-mock-disabled',
      user: {
        id: '0b6f3c1e-5a52-4c8e-9a54-1f0d6a7e0003',
        email: 'disabled@alia.test',
        name: '周予安',
        role: 'user',
        status: 'disabled',
        created_at: '2026-10-12T08:30:00Z',
        updated_at: '2026-10-20T08:30:00Z',
        last_login_at: '2026-10-19T21:04:00Z'
      }
    }
  ],

  createRecords: createMockRecords,
  health: {
    status: 'ok',
    version: '0.1.0',
    modules: {
      companion: { status: 'healthy' },
      delivery: { status: 'healthy' },
      embodiment: { status: 'healthy' },
      execution: { status: 'healthy' },
      conversation: { status: 'healthy' },
      memory: { status: 'healthy' },
      platform: { status: 'healthy' }
    }
  }
};

export const MOCK_CONVERSATION_ID = 'c-7f31a0';
const HEAD_TURN = 12;
const LIGHT_TURN = 11;
export const MOCK_TURN_ID = `t-${HEAD_TURN}`;
const LIGHT_TURN_ID = `t-${LIGHT_TURN}`;

/** Conversation sequence numbers are known for the two narrated examples only. */
export function demoTurnNumber(effectId: string): number | undefined {
  if (effectId === DEMO_NECK_ID) return HEAD_TURN;
  if (effectId === DEMO_LIGHT_ID) return LIGHT_TURN;
}

/** Tool names the mock effects use; the console's tool catalog describes them. */
export const MOCK_TOOLS = {
  neck: 'embodiment_neck_start',
  light: 'home_assistant_light_control',
  volume: 'embedded_volume_control'
} as const;

function iso(at: number): string {
  return new Date(at).toISOString();
}

function effect(now: number, fields: Partial<EffectRecord> & Pick<EffectRecord, 'effect_id' | 'tool_name' | 'arguments' | 'status'> & { createdAgo: number }): EffectRecord {
  const { createdAgo, ...rest } = fields;
  const created = iso(now - createdAgo);
  return {
    catalog_digest: 'cat-3a91',
    created_at: created,
    intent_digest: `intent-${fields.effect_id}`,
    key: { invocation_key: `inv-${fields.effect_id}`, request_id: `req-${fields.effect_id}`, user_id: ADMIN_ID },
    model_call_id: `mc-${fields.effect_id}`,
    policy_digest: 'pol-77c2',
    requires_confirmation: true,
    source: 'conversation',
    source_received_at: created,
    tool_digest: 'tool-51e0',
    updated_at: created,
    channel_id: 'embedded:pi-5',
    ...rest
  };
}

const MINUTE = 60000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

export function createMockRecords(now: number): MockRecords {
  const effects: EffectRecord[] = [
    effect(now, {
      effect_id: DEMO_NECK_ID,
      tool_name: MOCK_TOOLS.neck,
      arguments: { target: 'user', yaw_deg: 20, duration_ms: 1500 },
      status: 'proposed',
      conversation_id: MOCK_CONVERSATION_ID,
      createdAgo: 20000,
      approval_expires_at: iso(now + 4 * MINUTE)
    }),
    effect(now, {
      effect_id: DEMO_LIGHT_ID,
      tool_name: MOCK_TOOLS.light,
      arguments: { entity_id: 'light.study', brightness_pct: 40, transition_s: 0.8 },
      status: 'proposed',
      conversation_id: MOCK_CONVERSATION_ID,
      createdAgo: 70000,
      approval_expires_at: iso(now + 8 * MINUTE)
    }),
    effect(now, {
      effect_id: 'e-91d02',
      tool_name: MOCK_TOOLS.neck,
      arguments: { target: 'door', yaw_deg: -35, duration_ms: 1200 },
      status: 'succeeded',
      createdAgo: 43 * MINUTE,
      approved_at: iso(now - 43 * MINUTE + 4000),
      approval_kind: 'explicit',
      completion: { status: 'succeeded', receipt: { summary: '设备已确认到位并停稳' } }
    }),
    effect(now, {
      effect_id: 'e-77ab3',
      tool_name: MOCK_TOOLS.neck,
      arguments: { target: 'hold', duration_ms: 600000 },
      status: 'cancelled',
      createdAgo: 9 * MINUTE,
      approved_at: iso(now - 9 * MINUTE + 3000),
      approval_kind: 'explicit',
      completion: { status: 'succeeded', receipt: { summary: '设备已确认停稳' } }
    }),
    effect(now, {
      effect_id: 'e-5f2e1',
      tool_name: MOCK_TOOLS.volume,
      arguments: { volume: 60 },
      status: 'failed',
      createdAgo: 2 * HOUR,
      approved_at: iso(now - 2 * HOUR + 5000),
      approval_kind: 'explicit',
      completion: { status: 'failed', evidence: { message: '设备固件版本不兼容，音量未变更' } }
    }),
    effect(now, {
      effect_id: 'e-0b3c4',
      tool_name: MOCK_TOOLS.light,
      arguments: { entity_id: 'light.study', brightness_pct: 80, transition_s: 0.8 },
      status: 'cancelled',
      createdAgo: 3 * HOUR
    })
  ];

  const conversations: Conversation[] = [
    { id: MOCK_CONVERSATION_ID, title: '晚间整理', channel_id: 'web', creator_id: ADMIN_ID, created_at: iso(now - 15 * MINUTE), updated_at: iso(now - 20000) },
    { id: 'c-52b9e1', title: '明早提醒', channel_id: 'embedded:pi-5', creator_id: ADMIN_ID, created_at: iso(now - 6 * HOUR), updated_at: iso(now - 6 * HOUR) },
    { id: 'c-1d4f88', title: '关于那本书', channel_id: 'embedded:pi-5', creator_id: ADMIN_ID, created_at: iso(now - DAY - 2 * HOUR), updated_at: iso(now - DAY - 2 * HOUR) },
    { id: 'c-a0c3d2', title: '调试舵机', channel_id: 'web', creator_id: ADMIN_ID, created_at: iso(now - 16 * DAY), updated_at: iso(now - 16 * DAY) },
    { id: 'c-6e9b07', title: '周末计划', channel_id: 'embedded:pi-5', creator_id: ADMIN_ID, created_at: iso(now - 17 * DAY), updated_at: iso(now - 17 * DAY) }
  ];

  const messages: Record<string, Message[]> = {
    [MOCK_CONVERSATION_ID]: [
      { id: 'm-1', role: 'user', user_id: ADMIN_ID, parts: [{ type: 'text', text: '帮我把书房的灯调暗一点，我要开始看书了。' }], created_at: iso(now - 75000) },
      { id: 'm-2', role: 'assistant', parts: [{ type: 'text', text: '我可以把书房灯调到 40% 亮度，你点「批准」后我就调。' }], created_at: iso(now - 72000) },
      { id: 'm-3', role: 'user', user_id: ADMIN_ID, parts: [{ type: 'text', text: '你转过来看着我说吧。' }], created_at: iso(now - 25000) },
      { id: 'm-4', role: 'assistant', parts: [{ type: 'text', text: '好的，你点「批准」后我就转过来。' }], created_at: iso(now - 22000) }
    ],
    'c-52b9e1': [
      { id: 'm-5', role: 'user', user_id: ADMIN_ID, parts: [{ type: 'text', text: '明早七点提醒我带伞。' }], created_at: iso(now - 6 * HOUR) },
      { id: 'm-6', role: 'assistant', parts: [{ type: 'text', text: '好的，明早七点我会提醒你带伞。' }], created_at: iso(now - 6 * HOUR + 3000) }
    ]
  };

  const events: Record<string, AgentEvent[]> = {
    [MOCK_CONVERSATION_ID]: [
      { id: 'ev-previous-text', turn_id: LIGHT_TURN_ID, sequence: 1, actor: 'delivery', event_type: 'text.delivered', summary: '回复文本已完整输出', payload: { message_id: 'm-2' }, created_at: iso(now - 72000) },
      { id: 'ev-previous-voice', turn_id: LIGHT_TURN_ID, sequence: 2, actor: 'delivery', event_type: 'voice.played', summary: '语音播报完成', payload: { message_id: 'm-2' }, created_at: iso(now - 71000) },
      { id: 'ev-previous-action', turn_id: LIGHT_TURN_ID, sequence: 3, actor: 'execution', event_type: 'effect.proposed', summary: '已发起书房灯请求', payload: { effect_id: DEMO_LIGHT_ID }, created_at: iso(now - 70000) },
      { id: 'ev-1', turn_id: MOCK_TURN_ID, sequence: 1, actor: 'interaction', event_type: 'appraisal.completed', summary: '识别用户意图：请求设备转向面对面交流', payload: { elapsed_ms: 120, ref: 'appraisal 9b2e…41' }, created_at: iso(now - 24500) },
      { id: 'ev-2', turn_id: MOCK_TURN_ID, sequence: 2, actor: 'interaction', event_type: 'plan.completed', summary: '生成文本与语音回复，并提交物理动作请求：转头看你', payload: { elapsed_ms: 400 }, created_at: iso(now - 24200) },
      { id: 'ev-3', turn_id: MOCK_TURN_ID, sequence: 3, actor: 'delivery', event_type: 'text.delivered', summary: '回复文本已完整输出', payload: { message_id: 'm-4', elapsed_ms: 620 }, created_at: iso(now - 24000) },
      { id: 'ev-4', turn_id: MOCK_TURN_ID, sequence: 4, actor: 'delivery', event_type: 'voice.played', summary: '书桌 Pi-5 语音播报完成', payload: { message_id: 'm-4', elapsed_ms: 1100 }, created_at: iso(now - 23500) },
      { id: 'ev-5', turn_id: MOCK_TURN_ID, sequence: 5, actor: 'execution', event_type: 'effect.proposed', summary: '已发起动作「转头看你」，等待审批', payload: { effect_id: DEMO_NECK_ID, ref: 'effect e-4a7…c9' }, created_at: iso(now - 20000) }
    ]
  };

  const sensors: SensorSummary[] = [
    { sensor_id: 'room:temperature', display_name: '书房温度', unit: '°C', latest_value: 23.4, latest_timestamp: iso(now - 2000), online: true, reading_count: 8640 },
    { sensor_id: 'room:humidity', display_name: '书房湿度', unit: '%', latest_value: 48, latest_timestamp: iso(now - 2000), online: true, reading_count: 8640 },
    { sensor_id: 'room:light', display_name: '环境光', unit: 'lux', latest_value: 120, latest_timestamp: iso(now - 10000), online: true, reading_count: 4320 },
    { sensor_id: 'desk:presence', display_name: '桌前状态', unit: '', latest_value: true, latest_timestamp: iso(now - MINUTE), online: true, reading_count: 1440 },
    { sensor_id: 'weather:humidity', display_name: '室外湿度', unit: '%', latest_value: 71, latest_timestamp: iso(now - 3 * HOUR), online: false, reading_count: 96 }
  ];

  const skills: SkillResponse[] = [
    { id: 'sk-reminder', name: 'reminder', display_name: '日程提醒', description: '在指定时间发送语音或消息提醒', category: 'reminder', enabled: true, cacheable: false, preferred_tools: ['scheduler_create', 'voice_notify'], priority: 10, intent_patterns: [], source: 'builtin', created_at: '2026-09-07T02:15:00Z', updated_at: '2026-11-20T02:15:00Z' },
    { id: 'sk-memory', name: 'memory_search', display_name: '记忆检索', description: '检索历史会话中保存的个人记忆', category: 'memory', enabled: true, cacheable: true, preferred_tools: ['memory_search'], priority: 20, intent_patterns: [], source: 'builtin', created_at: '2026-09-07T02:15:00Z', updated_at: '2026-11-20T02:15:00Z' }
  ];

  return {
    effects,
    conversations,
    messages,
    events,
    sensors,
    skills,
    policy: {
      revision: 4,
      policy: {
        mode: 'shadow',
        quiet: false,
        paused: false,
        daily_budget: 3,
        cooldown_seconds: 900,
        candidate_ttl_seconds: 60,
        require_response_before_next: true
      }
    }
  };
}
