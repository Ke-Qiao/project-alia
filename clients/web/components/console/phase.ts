import type { StatusTone } from '@/components/alia/status-badge';
import type { ActionPhase } from '@/lib/console/actions';

/** The status word for each phase, stopping at what is actually known. */
export const PHASE_BADGES: Record<ActionPhase, { tone: StatusTone, label: string }> = {
  pending: { tone: 'proposed', label: '待审批' },
  expired: { tone: 'neutral', label: '已过期' },
  queued: { tone: 'streaming', label: '等待处理' },
  approved: { tone: 'streaming', label: '已批准' },
  dispatched: { tone: 'streaming', label: '等待设备回执' },
  succeeded: { tone: 'verified', label: '已完成' },
  stopped: { tone: 'verified', label: '已停止' },
  cancelled: { tone: 'neutral', label: '已取消' },
  rejected: { tone: 'neutral', label: '已拒绝' },
  failed: { tone: 'failed', label: '失败' },
  unknown: { tone: 'unknown', label: '结果未确认' }
};
