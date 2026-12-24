import type { CompanionPolicy } from '@/lib/api/generated/types.gen';
import type { ShadowRecord } from '@/lib/preview/data';

// Independent examples for the mock settings screen, not device observations.
const examples: Partial<Record<string, { used: number, age: number, sinceLast?: number, unanswered?: boolean }>> = {
  'sh-1': { used: 0, age: 5 },
  'sh-2': { used: 1, age: 15, sinceLast: 300, unanswered: true },
  'sh-3': { used: 3, age: 30, sinceLast: 3600 }
};

export function previewCompanionPolicy(records: ShadowRecord[], policy: CompanionPolicy): ShadowRecord[] {
  return records.map((record) => {
    const example = examples[record.id];
    if (!example) return record;
    const reasons: string[] = [];
    if (policy.mode === 'disabled') reasons.push('已关闭主动陪伴');
    if (policy.quiet) reasons.push('已开启免打扰');
    if (policy.paused) reasons.push('已暂停发起新话题');
    if (example.age >= policy.candidate_ttl_seconds) reasons.push('已超过有效时长');
    if (example.used >= policy.daily_budget) reasons.push('已达到每日上限');
    if (example.sinceLast !== undefined && example.sinceLast < policy.cooldown_seconds) reasons.push('仍在冷却期');
    if (example.unanswered && policy.require_response_before_next) reasons.push('上次搭话未获回应');
    const wouldTrigger = reasons.length === 0;
    return { ...record, wouldTrigger, detail: wouldTrigger ? '符合当前设置，启用模式下可发起搭话' : reasons.join('、') };
  });
}
