import type { AgentEvent, HistoryPart, Message } from '@/lib/api/generated/types.gen';

import type { ActionView } from './actions';

export function payloadField(event: AgentEvent, key: string): unknown {
  return typeof event.payload === 'object' && event.payload !== null ? (event.payload as Record<string, unknown>)[key] : undefined;
}

/** A key shared by different replies cannot identify a single message. */
function associate(map: Map<string, Message | null>, key: unknown, reply: Message | null | undefined) {
  if (!reply || typeof key !== 'string') return;
  if (map.has(key) && map.get(key)?.id !== reply.id) map.set(key, null);
  else map.set(key, reply);
}

export function conversationTimeline(messages: Message[], events: AgentEvent[], actions: ActionView[]) {
  const byId = new Map<string, Message>();
  const byTurn = new Map<string, Message | null>();
  const bySource = new Map<string, Message | null>();
  const byEffect = new Map<string, Message | null>();
  for (let i = 0, len = messages.length; i < len; i++) {
    const message = messages[i];
    if (message.role !== 'assistant') continue;
    byId.set(message.id, message);
    associate(byTurn, message.turn_id, message);
    associate(bySource, message.source_event_id, message);
  }
  for (let i = 0, len = events.length; i < len; i++) {
    const event = events[i];
    const id = payloadField(event, 'message_id');
    if (typeof id === 'string') associate(byTurn, event.turn_id, byId.get(id));
  }
  const eventsByMessage = new Map<string, AgentEvent[]>();
  for (let i = 0, len = events.length; i < len; i++) {
    const event = events[i];
    const reply = byTurn.get(event.turn_id);
    if (!reply) continue;
    const list = eventsByMessage.get(reply.id) ?? [];
    list.push(event);
    eventsByMessage.set(reply.id, list);
    associate(byEffect, payloadField(event, 'effect_id'), reply);
  }

  const actionsByMessage = new Map<string, ActionView[]>();
  const unlinked: ActionView[] = [];
  for (let i = 0, len = actions.length; i < len; i++) {
    const action = actions[i];
    const candidates = [byEffect.get(action.id), byTurn.get(action.record.key.request_id)];
    if (action.record.source_event_id) candidates.push(bySource.get(action.record.source_event_id));
    const replies = new Set(candidates.filter(item => item !== undefined));
    const [reply] = replies;
    if (!reply || replies.size !== 1) {
      unlinked.push(action);
      continue;
    }
    const list = actionsByMessage.get(reply.id) ?? [];
    list.push(action);
    actionsByMessage.set(reply.id, list);
  }
  const turnId = events.at(-1)?.turn_id;
  return {
    repliesById: byId,
    eventsByMessage,
    actionsByMessage,
    unlinked,
    latestTurn: events.filter(event => event.turn_id === turnId).sort((a, b) => a.sequence - b.sequence),
    latestReply: turnId ? byTurn.get(turnId) : undefined
  };
}

/** Keep the selected reply pinned when a new turn arrives. Unlinked events stay unlinked. */
export function inspectedTurn(timeline: ReturnType<typeof conversationTimeline>, selectedId: string | null) {
  const selected = selectedId ? timeline.repliesById.get(selectedId) : null;
  const reply = selected ?? timeline.latestReply ?? null;
  const events = selected
    ? [...(timeline.eventsByMessage.get(selected.id) ?? [])].sort((a, b) => a.sequence - b.sequence)
    : timeline.latestTurn;
  return {
    reply,
    events,
    actions: reply ? timeline.actionsByMessage.get(reply.id) ?? [] : [],
    historical: !!selected && selected.id !== timeline.latestReply?.id
  };
}

export type HistoryMedia = Exclude<HistoryPart, { type: 'text' }>;

export function mediaLabel(part: HistoryMedia) {
  let label: string;
  switch (part.type) {
    case 'image':
      label = '图片';
      break;
    case 'audio':
    case 'video':
      label = part.type === 'audio' ? '音频' : `视频 · 音轨 ${part.audio_track}`;
      if (part.start_ms != null || part.end_ms != null) {
        label += ` · ${part.start_ms ?? 0} ms 至${part.end_ms == null ? '结尾' : ` ${part.end_ms} ms`}`;
      }
      break;
    case 'document':
      label = part.mime_type.includes('wordprocessingml') ? 'DOCX 文档' : (part.mime_type.includes('opendocument') ? 'ODT 文档' : 'PDF 文档');
      if (part.start_page != null || part.end_page != null) {
        label += ` · 第 ${part.start_page ?? 1} 页至${part.end_page == null ? '末页' : `第 ${part.end_page} 页`}`;
      }
      break;
    default: throw new Error('未知消息类型');
  }
  return `${label} · ${part.derived ? '选取片段' : '原件'}${part.available ? '' : ' · 已不可用'}`;
}
