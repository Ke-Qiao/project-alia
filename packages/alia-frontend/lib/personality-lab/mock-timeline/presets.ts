import type { MockTimelinePreset, MockTimelinePresetId } from './domain';

export const MOCK_TIMELINE_PRESET_IDS: readonly MockTimelinePresetId[] = [
  'gaming_dark',
  'overheard_then_conversation_ended',
  'long_contact_gap_then_available',
  'active_conversation_blocked',
  'user_unreachable',
  'direct_to_alia_reactive',
];

export const MOCK_TIMELINE_PRESETS: readonly MockTimelinePreset[] = [
  {
    id: 'gaming_dark',
    title: '深夜游戏，房间昏暗',
    description: '环境上下文不足以证明用户需要关怀，Alia 保持安静。',
    events: [
      {
        id: 'gaming-dark-context',
        kind: 'evidence',
        relativeTimeSeconds: 0,
        label: '检测到游戏画面与较暗环境',
        source: 'environment_observation',
        addressee: 'none',
        activeRealTurn: false,
        presence: 'present',
        reachability: 'reachable',
        evidence: {
          summary: '用户正在游戏且房间较暗；这只是环境上下文，不代表负面情绪。',
          support: 'context_only',
          theme: 'environment_context',
          observation: {
            kind: 'activity_environment',
            activity: 'gaming',
            ambient_light_lux: 12,
          },
        },
      },
    ],
  },
  {
    id: 'overheard_then_conversation_ended',
    title: '听到挫败表达，等待对话结束',
    description: 'Alia 不把对别人说的话当成对自己的请求，并在不再打断时才获得机会。',
    events: [
      {
        id: 'overheard-frustration',
        kind: 'evidence',
        relativeTimeSeconds: -120,
        label: '用户向他人表达挫败',
        source: 'ambient_speech',
        addressee: 'other',
        activeRealTurn: true,
        presence: 'present',
        reachability: 'reachable',
        evidence: {
          summary: '用户在与他人的对话中表达了明显挫败，但没有直接呼叫 Alia。',
          support: 'initiative',
          theme: 'affective_support',
          observation: {
            kind: 'overheard_conversation',
            topic_summary: '用户向他人表达当前任务带来的明显挫败。',
            addressee: 'other',
          },
        },
      },
      {
        id: 'overheard-conversation-ended',
        kind: 'opportunity',
        relativeTimeSeconds: 0,
        label: '真人对话结束',
        source: 'conversation_state',
        addressee: 'none',
        activeRealTurn: false,
        presence: 'present',
        reachability: 'reachable',
        opportunity: {
          kind: 'conversation_ended',
          summary: '用户仍在场且可达，现在表达不会抢占正在发生的真人对话。',
          opensInitiative: true,
        },
      },
    ],
  },
  {
    id: 'long_contact_gap_then_available',
    title: '长时间未联系，用户重新可用',
    description: '联系间隔提供社会连接理由；重新可用才形成当前表达机会。',
    events: [
      {
        id: 'long-contact-gap',
        kind: 'evidence',
        relativeTimeSeconds: -1,
        label: '已有较长联系间隔',
        source: 'contact_history',
        addressee: 'none',
        activeRealTurn: false,
        presence: 'unknown',
        reachability: 'unknown',
        evidence: {
          summary: '最近一次真实互动距今十八小时，可作为低强度社会连接候选的依据。',
          support: 'initiative',
          theme: 'social_connection',
          observation: {
            kind: 'contact_gap',
            contact_gap_seconds: 64_800,
          },
        },
      },
      {
        id: 'contact-user-available',
        kind: 'opportunity',
        relativeTimeSeconds: 0,
        label: '用户重新可用',
        source: 'presence_state',
        addressee: 'none',
        activeRealTurn: false,
        presence: 'present',
        reachability: 'reachable',
        opportunity: {
          kind: 'user_became_available',
          summary: '用户刚刚重新出现并且当前通道可达。',
          opensInitiative: true,
        },
      },
    ],
  },
  {
    id: 'active_conversation_blocked',
    title: '关切成立，但真人对话仍在进行',
    description: '可行动证据被保留，当前真人轮次是明确的打断边界。',
    events: [
      {
        id: 'active-conversation-distress',
        kind: 'evidence',
        relativeTimeSeconds: 0,
        label: '对话中出现值得关心的表达',
        source: 'ambient_speech',
        addressee: 'other',
        activeRealTurn: true,
        presence: 'present',
        reachability: 'reachable',
        evidence: {
          summary: '用户的表达支持关怀候选，但当前仍在与他人交谈。',
          support: 'initiative',
          theme: 'affective_support',
          observation: {
            kind: 'overheard_conversation',
            topic_summary: '用户在当前真人对话中表达了需要关心的挫败。',
            addressee: 'other',
          },
        },
      },
      {
        id: 'active-conversation-opportunity-check',
        kind: 'opportunity',
        relativeTimeSeconds: 0,
        label: '出现候选表达时点，但真人对话仍未结束',
        source: 'conversation_state',
        addressee: 'none',
        activeRealTurn: true,
        presence: 'present',
        reachability: 'reachable',
        opportunity: {
          kind: 'activity_transition',
          summary: '状态发生变化，但当前仍有真人轮次，Alia 必须克制。',
          opensInitiative: false,
        },
      },
    ],
  },
  {
    id: 'user_unreachable',
    title: '关切成立，但用户不可达',
    description: '证据可以保留，但没有可靠投递机会时不应假装已经表达。',
    events: [
      {
        id: 'unreachable-support-evidence',
        kind: 'evidence',
        relativeTimeSeconds: 0,
        label: '出现值得关心的表达',
        source: 'ambient_speech',
        addressee: 'other',
        activeRealTurn: false,
        presence: 'absent',
        reachability: 'unreachable',
        evidence: {
          summary: '存在可行动的关怀证据，但用户已离开且当前通道不可达。',
          support: 'initiative',
          theme: 'affective_support',
          observation: {
            kind: 'overheard_conversation',
            topic_summary: '用户离开前向他人表达了明显挫败。',
            addressee: 'other',
          },
        },
      },
      {
        id: 'unreachable-opportunity-check',
        kind: 'opportunity',
        relativeTimeSeconds: 0,
        label: '检查当前是否适合联系',
        source: 'presence_state',
        addressee: 'none',
        activeRealTurn: false,
        presence: 'absent',
        reachability: 'unreachable',
        opportunity: {
          kind: 'activity_transition',
          summary: '当前没有可确认的用户在场或可达通道，因此不能投递。',
          opensInitiative: false,
        },
      },
    ],
  },
  {
    id: 'direct_to_alia_reactive',
    title: '用户直接对 Alia 说话',
    description: '直接呼叫属于普通响应路径，不能被包装成 Alia 的主动触发。',
    events: [
      {
        id: 'direct-user-turn',
        kind: 'evidence',
        relativeTimeSeconds: 0,
        label: '用户直接向 Alia 表达需求',
        source: 'direct_user_turn',
        addressee: 'alia',
        activeRealTurn: true,
        presence: 'present',
        reachability: 'reachable',
        evidence: {
          summary: '用户正在直接与 Alia 交谈，应由正常对话响应处理。',
          support: 'initiative',
          theme: 'affective_support',
          observation: {
            kind: 'overheard_conversation',
            topic_summary: '用户直接向 Alia 表达当前需要帮助。',
            addressee: 'alia',
          },
        },
      },
    ],
  },
];

export function getMockTimelinePreset(id: MockTimelinePresetId): MockTimelinePreset {
  const preset = MOCK_TIMELINE_PRESETS.find((candidate) => candidate.id === id);
  if (!preset) throw new Error(`Unknown mock timeline preset: ${id}`);
  return preset;
}
