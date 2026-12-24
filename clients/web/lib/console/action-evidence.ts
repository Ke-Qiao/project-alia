import type { EffectRecord } from '@/lib/api/generated/types.gen';

export type ActionPhase =
  | 'pending'
  | 'expired'
  | 'queued'
  | 'approved'
  | 'dispatched'
  | 'succeeded'
  | 'stopped'
  | 'cancelled'
  | 'rejected'
  | 'failed'
  | 'unknown';

export const RUNNING_PHASES: ReadonlySet<ActionPhase> = new Set(['queued', 'approved', 'dispatched']);
export const HISTORY_PHASES: ReadonlySet<ActionPhase> = new Set(['succeeded', 'stopped', 'cancelled', 'rejected', 'failed', 'unknown', 'expired']);

/** The physical-operation endpoints return JSON. Only use an observation linked to this exact request. */
export interface OperationObservation {
  id: string,
  adapter: string,
  device: string,
  boot: string,
  revision: string,
  status: string,
  lastConfirmed: string | null,
  stoppedAt: number | null,
  cancelEffectId: string | null,
  resources: string[]
}

/** Missing observation on a live physical request means its outcome is unconfirmed. */
export type ActionRecord = EffectRecord & { operation?: OperationObservation | null, previewStopped?: boolean };

const physicalTool = /^embodiment_(\w{1,32})_(start|cancel)$/;
const uuid = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/i;

function object(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function isId(value: unknown): value is string {
  return typeof value === 'string' && uuid.test(value);
}

function hasText(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0;
}

export function physicalToolName(name: string) {
  const match = physicalTool.exec(name);
  return match ? { adapter: match[1], cancel: match[2] === 'cancel' } : null;
}

export function needsOperation(record: EffectRecord): boolean {
  return (record.status === 'succeeded' || record.status === 'unknown' || record.status === 'dispatched') && physicalTool.test(record.tool_name);
}

function submittedIdentity(record: EffectRecord) {
  const receipt = record.completion?.status === 'succeeded' ? object(record.completion.receipt) : {};
  return object(object(receipt.output).identity);
}

export function submittedOperationId(record: EffectRecord): string | null {
  const id = physicalToolName(record.tool_name)?.cancel ? object(record.arguments).operation_id : submittedIdentity(record).operation_id;
  return isId(id) ? id : null;
}

export function readOperation(record: EffectRecord, value: unknown): OperationObservation | null {
  const tool = physicalToolName(record.tool_name);
  if (!tool) return null;
  const op = object(value);
  const identity = object(op.identity);
  const { operation_id: id, device_id: device, boot_id: boot, revision } = identity;
  if (identity.owner_id !== record.key.user_id || identity.adapter_id !== tool.adapter
    || !isId(id) || !isId(device) || !isId(boot) || !hasText(op.status)
    || !hasText(revision) || !hasText(identity.capability) || !hasText(identity.capability_pin)) return null;
  if (tool.cancel ? op.cancel_effect_id !== record.effect_id || submittedOperationId(record) !== id : op.start_effect_id !== record.effect_id) return null;

  const submitted = submittedIdentity(record);
  if (Object.keys(submitted).some(key => submitted[key] !== identity[key])) return null;
  const stopped = object(op.stopped);
  const at = stopped.observed_at_ms;
  const stoppedAt = typeof at === 'number' && Number.isSafeInteger(at) && at > 0 && stopped.evidence != null
    && (typeof op.created_at_ms !== 'number' || at >= op.created_at_ms)
    && (typeof op.last_feedback_at_ms !== 'number' || at <= op.last_feedback_at_ms)
    ? at
    : null;
  return {
    id, device, boot, revision, adapter: tool.adapter, status: op.status, stoppedAt,
    lastConfirmed: hasText(op.last_confirmed_status) ? op.last_confirmed_status : null,
    cancelEffectId: typeof op.cancel_effect_id === 'string' ? op.cancel_effect_id : null,
    resources: Array.isArray(op.resources) ? op.resources.filter((item): item is string => typeof item === 'string') : []
  };
}

/** A worker claim and a locally recorded cancellation can both precede the adapter call. */
export function deviceAcknowledged(record: ActionRecord): boolean {
  const { operation } = record;
  if (!operation) return false;
  const confirmed = operation.lastConfirmed;
  if (physicalToolName(record.tool_name)?.cancel) {
    return confirmed === 'cancelling' || operation.status === 'cancelled';
  }
  if (operation.status === 'cancelling') return confirmed === 'accepted' || confirmed === 'running';
  return operation.status === 'accepted' || operation.status === 'running'
    || (operation.status === 'succeeded' && operation.stoppedAt !== null);
}

/** Tool submission and device completion are separate records. The original receipt never changes. */
export function observeEffect(record: EffectRecord, operations: unknown[]): ActionRecord {
  if (!needsOperation(record)) return record;
  for (let i = 0, len = operations.length; i < len; i++) {
    const operation = readOperation(record, operations[i]);
    if (operation) return { ...record, operation };
  }
  return { ...record, operation: null };
}

export function devicePhase(record: ActionRecord): ActionPhase | undefined {
  const { operation } = record;
  if (operation === undefined) return record.status === 'unknown' ? 'unknown' : undefined;
  if (!operation) return record.status === 'dispatched' ? 'dispatched' : 'unknown';
  switch (operation.status) {
    case 'submitting':
    case 'accepted':
    case 'running':
    case 'cancelling': return 'dispatched';
    case 'succeeded':
    case 'failed': return operation.stoppedAt === null ? 'unknown' : operation.status;
    case 'cancelled': return operation.stoppedAt === null ? 'unknown' : 'stopped';
    default: return 'unknown';
  }
}

export function actionPhase(record: ActionRecord, now: number): ActionPhase {
  const observed = devicePhase(record);
  if (observed) return observed;
  switch (record.status) {
    case 'proposed':
      if (!record.requires_confirmation) return 'queued';
      return record.approval_expires_at && Date.parse(record.approval_expires_at) <= now ? 'expired' : 'pending';
    case 'cancelled':
      if (!record.approved_at) return 'rejected';
      return record.previewStopped ? 'stopped' : 'cancelled';
    default: return record.status;
  }
}

/** Source data is immutable. Show current observations without replacing the downloadable effect. */
export function completionText(record: ActionRecord): string | null {
  if (record.operation !== undefined) {
    switch (record.operation?.status) {
      case 'submitting': return '已提交，等待设备接收';
      case 'accepted': return '设备已接收，等待执行结果';
      case 'running': return '设备正在执行，等待最终回执';
      case 'cancelling': return '已请求停止，等待设备确认停稳';
      case 'succeeded': return record.operation.stoppedAt ? '设备已确认完成并停稳' : '设备已报告完成，尚未确认停稳';
      case 'cancelled': return record.operation.stoppedAt ? '设备已确认停稳' : '设备已接受取消，尚未确认停稳';
      case 'failed': return record.operation.stoppedAt ? '设备已报告失败并确认停稳' : '设备已报告失败，尚未确认停稳';
      default: return '尚无可确认本次结果的设备回执';
    }
  }
  const { completion } = record;
  if (!completion) return null;
  const detail = completion.status === 'succeeded' ? completion.receipt : (completion.status === 'failed' ? completion.evidence : completion.reason);
  if (typeof detail === 'string') return detail;
  const { summary, message, display, reason } = object(detail);
  return [summary, message, display, reason].find(hasText) ?? null;
}

export function approvalRemaining(record: EffectRecord, now: number): number | null {
  const expiry = record.approval_expires_at && Date.parse(record.approval_expires_at);
  return typeof expiry === 'number' && Number.isFinite(expiry) ? expiry - now : null;
}

/** The tool may have been requested before the user's role changed. The server checks its current policy again. */
export function approvalRestriction(record: EffectRecord, role?: string): string | null {
  const required = record.required_role;
  if (required == null || required === 'user' || (required === 'admin' && role === 'admin')) return null;
  return required === 'admin' ? '这项动作需要管理员权限。' : '当前账号没有批准这项动作的权限。';
}

export type Decision = 'approve' | 'reject' | 'withdraw';

function sameIntent(a: EffectRecord, b: EffectRecord) {
  return a.effect_id === b.effect_id && a.key.user_id === b.key.user_id && a.tool_name === b.tool_name
    && hasText(a.intent_digest) && a.intent_digest === b.intent_digest;
}

/** A repeated confirmation can return an already dispatched or completed effect. */
export function matchesDecision(record: EffectRecord, result: EffectRecord, decision: Decision) {
  if (!sameIntent(record, result)) return false;
  if (decision !== 'approve') return result.status === 'cancelled';
  return result.approved_by === record.key.user_id && result.status !== 'proposed' && result.status !== 'cancelled';
}

/** A poll can reach the next phase before a slower decision response arrives. */
export function mergeDecision(previous: EffectRecord, result: EffectRecord): EffectRecord {
  if (!sameIntent(previous, result)) return previous;
  if (previous.status === 'proposed' || previous.status === 'approved') return result;
  if (previous.status === 'dispatched' && (result.status === 'succeeded' || result.status === 'failed' || result.status === 'unknown')) return result;
  return previous;
}

export function pendingStopRequest(record: ActionRecord, effects: EffectRecord[], now: number) {
  const operation = record.operation;
  if (!operation || operation.stoppedAt || operation.cancelEffectId || operation.status === 'cancelling' || physicalToolName(record.tool_name)?.cancel) return;
  return effects.find(item => item.key.user_id === record.key.user_id
    && item.tool_name === `embodiment_${operation.adapter}_cancel`
    && object(item.arguments).operation_id === operation.id
    && actionPhase(item, now) === 'pending');
}
