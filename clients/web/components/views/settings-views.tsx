'use client';

import Link from 'next/link';
import { useEffect, useRef, useState } from 'react';

import { Choice } from '@/components/alia/choice';
import { Disclosure } from '@/components/alia/diagnostics';
import { FrameSection, RowList } from '@/components/alia/frame-section';
import { PageHeader } from '@/components/alia/page';
import { PulseButton } from '@/components/alia/pulse-button';
import { ListRow } from '@/components/alia/rows';
import { Sigil, StatusBadge } from '@/components/alia/status-badge';
import { EmptyState } from '@/components/alia/steps';
import { RequestError } from '@/components/request-error';
import { usePageCrumb } from '@/components/shell/crumbs';
import { useSignOut } from '@/components/shell/use-sign-out';
import { SensorRows } from '@/components/views/device-view';
import { previewCompanionPolicy } from '@/components/views/settings-shadow';
import { AlertDialog, AlertDialogClose, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogPopup, AlertDialogTitle } from '@/components/ui/alert-dialog';
import { Avatar, AvatarFallback } from '@/components/ui/avatar';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Dialog, DialogClose, DialogDescription, DialogFooter, DialogHeader, DialogPanel, DialogPopup, DialogTitle } from '@/components/ui/dialog';
import { Field, FieldDescription, FieldError, FieldLabel } from '@/components/ui/field';
import { Form } from '@/components/ui/form';
import { FramePanel } from '@/components/ui/frame';
import { Group, GroupText } from '@/components/ui/group';
import { Input } from '@/components/ui/input';
import { NumberField, NumberFieldDecrement, NumberFieldGroup, NumberFieldIncrement, NumberFieldInput } from '@/components/ui/number-field';
import { Skeleton } from '@/components/ui/skeleton';
import { Switch } from '@/components/ui/switch';
import { toastManager } from '@/components/ui/toast';
import { ApiError, describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { deleteUser, getBoundDevice, getBoundDeviceStatus, getCompanionPolicy, getMe, getSensor, listSensors, listUsers, registerSensor, unbindDevice, unregisterSensor, updateCompanionPolicy, updateMe, updateUser, getMemoryPrivacy, updateMemoryPrivacy } from '@/lib/api/generated';
import type { CompanionPolicy, PolicySnapshot, SensorSummary, UserResponse, MemoryPrivacyUpdateRequest } from '@/lib/api/generated/types.gen';
import { ROLE_LABELS, sessionStore, useSession } from '@/lib/auth/session';
import { indexBy } from '@/lib/collections';
import { accessLost, useRevalidateAll } from '@/lib/console/actions';
import { useApiOffline } from '@/lib/console/network';
import { useDevice } from '@/lib/console/presence';
import { formatClock, formatDate, formatWhen, useNow } from '@/lib/console/time';
import { useData, useMutation } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';
import { MEMORY_MODE_LABELS } from '@/lib/preview/labels';
import { previewActions, usePreview } from '@/lib/preview/store';

/* Shared rows -------------------------------------------------------------- */

function SettingRow({ title, description, modified, children }: { title: React.ReactNode, description?: React.ReactNode, modified?: string | null, children?: React.ReactNode }) {
  return (
    <li className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2.5 px-4 py-3.5">
      <div className="flex min-w-0 grow basis-40 flex-col gap-0.5 wrap-anywhere">
        <span className="flex flex-wrap items-center gap-2 font-medium text-sm">
          {title}
          {modified && (
            <span className="inline-flex items-center gap-1 font-normal text-warning-foreground text-xs">
              <span aria-hidden className="size-1.5 rounded-full bg-warning" />
              已修改（原值：{modified}）
            </span>
          )}
        </span>
        {description ? <span className="text-muted-foreground text-sm">{description}</span> : null}
      </div>
      {children ? <div className="max-w-full shrink-0">{children}</div> : null}
    </li>
  );
}

function InfoRow({ label, children }: React.PropsWithChildren<{ label: string }>) {
  return (
    <li className="flex items-center justify-between gap-4 px-4 py-3 text-sm">
      <span className="shrink-0 text-muted-foreground">{label}</span>
      <span className="min-w-0 text-end wrap-anywhere">{children}</span>
    </li>
  );
}

const STATUS_TONES = { active: { tone: 'verified', label: '正常' }, disabled: { tone: 'failed', label: '已停用' }, deleted: { tone: 'neutral', label: '已删除' } } as const;

function UserStatusBadge({ status }: { status: string }) {
  const known = STATUS_TONES[status as keyof typeof STATUS_TONES] as (typeof STATUS_TONES)[keyof typeof STATUS_TONES] | undefined;
  return <StatusBadge tone={known?.tone ?? 'neutral'}>{known?.label ?? status}</StatusBadge>;
}

/* 个人账号 ----------------------------------------------------------------- */

/** Reads `exp` from a JWT access token; mock tokens and opaque tokens return null. */
function tokenExpiry(token: string | undefined): number | null {
  const start = token ? token.indexOf('.') + 1 : 0;
  const end = token ? token.indexOf('.', start) : -1;
  if (!token || start === 0 || end === -1) return null;
  const payload = token.slice(start, end);
  try {
    const { exp } = JSON.parse(atob(payload.replaceAll('-', '+').replaceAll('_', '/'))) as { exp?: unknown };
    return typeof exp === 'number' ? exp * 1000 : null;
  } catch {
    return null;
  }
}

function EditNameDialog({ user, open, onOpenChange, onSaved }: { user: UserResponse, open: boolean, onOpenChange: (open: boolean) => void, onSaved: () => void }) {
  const { trigger, isMutating } = useMutation(updateMe);
  const [error, setError] = useState<Record<string, string>>({});
  async function submit(values: Record<string, unknown>) {
    try {
      const updated = await trigger({ body: { name: String(values.name).trim() } });
      const session = sessionStore.get();
      if (session?.user.id === updated.id) sessionStore.set({ ...session, user: { ...session.user, name: updated.name } });
      onSaved();
      onOpenChange(false);
      toastManager.add({ type: 'success', title: '名称已更新' });
    } catch (error_) {
      setError({ name: error_ instanceof ApiError && error_.status === 400 ? '名称需为 1 到 120 个字符。' : describeApiError(error_, aliaApiUrl) });
    }
  }
  return (
    <Dialog onOpenChange={onOpenChange} open={open}>
      <DialogPopup className="max-w-md">
        <Form className="flex min-h-0 flex-col" errors={error} onFormSubmit={(values) => { void submit(values); }}>
          <DialogHeader><DialogTitle className="font-medium text-base">编辑个人资料</DialogTitle></DialogHeader>
          <DialogPanel>
            <Field name="name">
              <FieldLabel>名称</FieldLabel>
              <Input defaultValue={user.name} maxLength={120} required />
              <FieldError />
            </Field>
          </DialogPanel>
          <DialogFooter>
            <DialogClose render={<Button variant="outline" />}>取消</DialogClose>
            <Button loading={isMutating} type="submit">保存</Button>
          </DialogFooter>
        </Form>
      </DialogPopup>
    </Dialog>
  );
}

export function AccountSettings() {
  const now = useNow();
  const me = useData(getMe, {});
  const session = useSession();
  const signOut = useSignOut();
  const [editing, setEditing] = useState(false);
  usePageCrumb('个人账号');
  const expiry = tokenExpiry(session?.accessToken);

  return (
    <>
      <PageHeader description="管理个人资料与登录状态。管理员可以查看本实例中的对话，你的记忆记录与陪伴偏好仅自己可见。" title="个人账号" />
      <FrameSection action={me.data && <Button onClick={() => setEditing(true)} variant="ghost">编辑</Button>} title="个人资料">
        <FramePanel className="p-0">
          {me.error !== undefined && !me.data && (
            <div className="p-4"><RequestError error={me.error} onRetry={() => { void me.mutate(); }} retrying={me.isValidating} title="无法加载账号信息" /></div>
          )}
          {!me.data && me.error === undefined && <Skeleton className="m-4 h-48" />}
          {me.data && (
            <ul className="flex flex-col divide-y">
              <InfoRow label="名称">{me.data.name}</InfoRow>
              <InfoRow label="邮箱">{me.data.email}</InfoRow>
              <InfoRow label="角色"><Badge className="text-muted-foreground" variant="outline">{ROLE_LABELS.get(me.data.role) ?? me.data.role}</Badge></InfoRow>
              <InfoRow label="状态"><UserStatusBadge status={me.data.status} /></InfoRow>
              <InfoRow label="注册于">{formatDate(me.data.created_at)}</InfoRow>
              <InfoRow label="上次登录">{me.data.last_login_at ? formatWhen(me.data.last_login_at, now) : '—'}</InfoRow>
            </ul>
          )}
        </FramePanel>
      </FrameSection>
      <FrameSection
        action={<StatusBadge tone="streaming">活跃</StatusBadge>}
        description="活跃期间会话凭证将自动续期"
        footer={(
          <>
            <span>退出后当前浏览器会话将立即失效。</span>
            <Button onClick={() => { void signOut(); }} size="sm" variant="outline">退出登录</Button>
          </>
        )}
        title="当前会话"
      >
        <FramePanel className="p-0">
          <ul className="flex flex-col divide-y">
            <InfoRow label="下次续期">{expiry ? (expiry > now ? `${formatClock(expiry)} 前` : '下次请求时') : '使用时自动续期'}</InfoRow>
          </ul>
        </FramePanel>
      </FrameSection>
      {me.data && <EditNameDialog key={String(editing)} onOpenChange={setEditing} onSaved={() => { void me.mutate(); }} open={editing} user={me.data} />}
    </>
  );
}

/* 主动陪伴 ----------------------------------------------------------------- */

const MODE_NAMES: Record<CompanionPolicy['mode'], string> = { disabled: '关闭', shadow: '仅预演', enabled: '启用' };

const MODE_DESCRIPTIONS: Record<CompanionPolicy['mode'], string> = {
  disabled: '关闭：Alia 不会主动开口。',
  shadow: '仅预演：模拟评估主动搭话时机，不实际发声。',
  enabled: '启用：满足全部条件时，Alia 会主动开口。'
};

function policyDiff(a: CompanionPolicy, b: CompanionPolicy): Array<keyof CompanionPolicy> {
  return (Object.keys(a) as Array<keyof CompanionPolicy>).filter(key => a[key] !== b[key]);
}

const POLICY_LABELS: Record<keyof CompanionPolicy, string> = {
  mode: '模式', quiet: '免打扰', paused: '暂停发起新话题', daily_budget: '每日上限',
  cooldown_seconds: '最短间隔', candidate_ttl_seconds: '触发有效时长', require_response_before_next: '未回应前不重复搭话'
};

function policyValue(policy: CompanionPolicy, key: keyof CompanionPolicy): string {
  switch (key) {
    case 'mode': return MODE_NAMES[policy.mode];
    case 'daily_budget': return `${policy[key]} 次/天`;
    case 'cooldown_seconds': return policy[key] % 60 === 0 ? `${policy[key] / 60} 分钟` : `${policy[key]} 秒`;
    case 'candidate_ttl_seconds': return `${policy[key]} 秒`;
    default: return policy[key] ? '开' : '关';
  }
}

function UnitNumber({ value, onChange, unit, min, max, step = 1, stepper, label, disabled }: { value: number, onChange: (value: number) => void, unit: string, min: number, max: number, step?: number, stepper?: boolean, label: string, disabled: boolean }) {
  return (
    <NumberField disabled={disabled} format={{ maximumFractionDigits: step < 1 ? 3 : 0, useGrouping: false }} max={max} min={min} onValueChange={next => onChange(next ?? min)} size="sm" smallStep={step} step={step} value={value}>
      <Group>
        <NumberFieldGroup className={stepper ? 'w-30' : 'w-22'}>
          {stepper && <NumberFieldDecrement aria-label={`减少${label}`} />}
          <NumberFieldInput aria-label={label} />
          {stepper && <NumberFieldIncrement aria-label={`增加${label}`} />}
        </NumberFieldGroup>
        <GroupText>{unit}</GroupText>
      </Group>
    </NumberField>
  );
}

export function CompanionSettings() {
  const now = useNow();
  const preview = usePreview();
  const [readAt, setReadAt] = useState<number | null>(null);
  const policy = useData(getCompanionPolicy, {}, { onSuccess: () => setReadAt(Date.now()) });
  const update = useMutation(updateCompanionPolicy);
  const readPolicy = useMutation(getCompanionPolicy);
  // null while nothing is edited, so a fresh read simply shows through.
  const [edits, setEdits] = useState<{ base: PolicySnapshot, draft: CompanionPolicy } | null>(null);
  const [conflict, setConflict] = useState<PolicySnapshot | null>(null);
  const [simulation, setSimulation] = useState<{ policy: CompanionPolicy, at: string }>();
  const saving = update.isMutating || readPolicy.isMutating;
  usePageCrumb('主动陪伴');

  if (policy.error !== undefined && !policy.data) {
    return (
      <>
        <PageHeader title="主动陪伴" />
        <RequestError error={policy.error} onRetry={() => { void policy.mutate(); }} retrying={policy.isValidating} title="无法读取主动陪伴设置" />
      </>
    );
  }

  const base = edits?.base ?? policy.data;
  const saved = base?.policy;
  const draft = edits?.draft ?? saved;
  const changed = saved && draft ? policyDiff(draft, saved) : [];
  const set = <K extends keyof CompanionPolicy>(key: K) => (value: CompanionPolicy[K]) => setEdits(previous => {
    const original = previous?.base ?? policy.data;
    if (!original) return null;
    const next = { ...(previous?.draft ?? original.policy), [key]: value };
    return policyDiff(original.policy, next).length ? { base: original, draft: next } : null;
  });
  const original = (key: keyof CompanionPolicy, text: string) => (changed.includes(key) ? text : null);

  async function save(merge?: PolicySnapshot) {
    if (saving || !edits || !policy.data) return;
    if (!merge && policy.data.revision !== edits.base.revision) {
      setConflict(policy.data);
      return;
    }
    const nextPolicy = { ...(merge?.policy ?? edits.draft) };
    for (let i = 0, len = changed.length; i < len; i++) { const key = changed[i]; Object.assign(nextPolicy, { [key]: edits.draft[key] }); }
    try {
      const next = await update.trigger({ body: { expected_revision: (merge ?? edits.base).revision, policy: nextPolicy } });
      await policy.mutate(next, { revalidate: false });
      setConflict(null);
      setEdits(null);
      toastManager.add({ type: 'success', title: `已保存为配置版本 v${next.revision}`, description: '从现在起按新设置判断是否主动开口。' });
    } catch (error) {
      if (error instanceof ApiError && (error.status === 409 || error.status === 503 || error.status === 0)) {
        try {
          const latest = await readPolicy.trigger({});
          await policy.mutate(latest, { revalidate: false });
          if (policyDiff(latest.policy, nextPolicy).length === 0) {
            setConflict(null);
            setEdits(null);
            toastManager.add({ type: 'success', title: `已确认配置 v${latest.revision} 与你的设置一致` });
            return;
          }
          if (latest.revision === (merge ?? edits.base).revision) {
            toastManager.add({ type: 'error', title: '服务尚未确认保存', description: '你的修改仍在页面上，请稍后重试。' });
            return;
          }
          setConflict(latest);
          return;
        } catch (readError) {
          toastManager.add({ type: 'error', title: '无法读取最新版本', description: describeApiError(readError, aliaApiUrl) });
          return;
        }
      }
      toastManager.add({ type: 'error', title: '设置没有保存', description: describeApiError(error, aliaApiUrl) });
    }
  }

  const compared = conflict && saved
    ? (Object.keys(POLICY_LABELS) as Array<keyof CompanionPolicy>)
      .filter(key => conflict.policy[key] !== saved[key] || changed.includes(key))
    : [];

  return (
    <>
      <PageHeader className="md:mb-1" description={<span className="leading-5.5">配置主动搭话的触发频率与限制条件。启用后，仅在设备收音就绪、未达每日上限且满足冷却条件时触发。</span>} title="主动陪伴" />
      {conflict && edits && (
        <Dialog onOpenChange={open => { if (!open && !saving) setConflict(null); }} open>
          <DialogPopup className="max-w-[35rem]" showCloseButton={false}>
            <DialogHeader>
              <DialogTitle>设置版本冲突</DialogTitle>
              <DialogDescription>你基于 v{edits.base.revision} 所做的修改尚未保存，线上配置已被更新至 v{conflict.revision}。</DialogDescription>
            </DialogHeader>
            <DialogPanel className="space-y-3">
              <div className="overflow-x-auto rounded-xl border">
                <table className="w-full text-start text-sm">
                  <thead className="bg-muted text-muted-foreground text-xs"><tr>
                    <th className="px-3 py-2 text-start font-normal">设置项</th>
                    <th className="px-3 py-2 text-start font-normal">线上当前版本（v{conflict.revision}）</th>
                    <th className="px-3 py-2 text-start font-normal">你的修改</th>
                  </tr></thead>
                  <tbody>{compared.map(key => (
                    <tr className="border-t" key={key}>
                      <td className="px-3 py-2.5">{POLICY_LABELS[key]}</td>
                      <td className={conflict.policy[key] === edits.base.policy[key] ? 'px-3 py-2.5' : 'px-3 py-2.5 text-warning-foreground'}>{policyValue(conflict.policy, key)}</td>
                      <td className={changed.includes(key) ? 'px-3 py-2.5 text-warning-foreground' : 'px-3 py-2.5 text-muted-foreground'}>{changed.includes(key) ? policyValue(edits.draft, key) : '未修改'}</td>
                    </tr>
                  ))}</tbody>
                </table>
              </div>
              <p className="text-muted-foreground text-sm">合并保存将保留线上 v{conflict.revision} 的其他设置，并应用本次修改的{changed.map(key => POLICY_LABELS[key]).join('、')}。</p>
            </DialogPanel>
            <DialogFooter>
              <Button disabled={saving} onClick={() => { setEdits(null); setConflict(null); }} variant="outline">放弃本次修改</Button>
              <PulseButton loading={saving} onClick={() => { void save(conflict); }}>合并并保存</PulseButton>
            </DialogFooter>
          </DialogPopup>
        </Dialog>
      )}
      <FrameSection
        compact
        action={saved && <StatusBadge tone={saved.mode === 'shadow' ? 'shadow' : (saved.mode === 'enabled' ? 'verified' : 'neutral')}>{saved.mode === 'shadow' ? '仅预演' : (saved.mode === 'enabled' ? '已启用' : '已关闭')}</StatusBadge>}
        footerClassName="flex-wrap gap-y-2 px-4 py-1.5"
        description={base ? `配置版本 v${base.revision}${readAt ? ` · ${formatWhen(readAt, now)} 读取` : ''}` : '正在读取'}
        footer={changed.length > 0 && (
          <>
            <span className="flex items-start gap-2.5">
              <Sigil className="mt-1.5 text-warning" shape="ring" />
              <span className="flex flex-col">
                <span className="font-medium text-foreground">当前有 {changed.length} 项未保存的修改</span>
                <span>保存时将自动校验配置版本，防止覆盖其他会话的修改</span>
              </span>
            </span>
            <span className="flex shrink-0 gap-2">
              <Button className="text-foreground" disabled={saving} onClick={() => setEdits(null)} size="sm" variant="ghost">放弃</Button>
              <PulseButton disabled={Boolean(conflict)} loading={saving} onClick={() => { void save(); }} size="sm">保存设置</PulseButton>
            </span>
          </>
        )}
        title="设置"
      >
        <FramePanel className="p-0">
          {!draft && <Skeleton className="m-4 h-72" />}
          {draft && saved && (
            <ul className="flex flex-col divide-y">
              <SettingRow description={MODE_DESCRIPTIONS[draft.mode]} modified={original('mode', MODE_NAMES[saved.mode])} title="模式">
                <Choice
                  aria-label="模式"
                  disabled={saving}
                  onValueChange={set('mode')}
                  options={[{ value: 'disabled', label: '关闭' }, { value: 'shadow', label: '仅预演' }, { value: 'enabled', label: '启用' }]}
                  value={draft.mode}
                />
              </SettingRow>
              <SettingRow description="启用后暂停所有主动搭话，不影响用户主动发起对话。" modified={original('quiet', saved.quiet ? '开' : '关')} title="免打扰">
                <Switch aria-label="免打扰" checked={draft.quiet} disabled={saving} onCheckedChange={set('quiet')} />
              </SettingRow>
              <SettingRow description="临时挂起新的主动搭话，不影响当前正在进行的对话。" modified={original('paused', saved.paused ? '开' : '关')} title="暂停发起新话题">
                <Switch aria-label="暂停发起新话题" checked={draft.paused} disabled={saving} onCheckedChange={set('paused')} />
              </SettingRow>
              <SettingRow description="按 UTC 自然日统计，未收到回执的搭话也计入次数。" modified={original('daily_budget', `${saved.daily_budget} 次/天`)} title="每日上限">
                <UnitNumber disabled={saving} label="每日上限" max={24} min={0} onChange={set('daily_budget')} stepper unit="次/天" value={draft.daily_budget} />
              </SettingRow>
              <SettingRow description="两次主动搭话至少相隔 30 秒，最多可设为 24 小时。" modified={original('cooldown_seconds', policyValue(saved, 'cooldown_seconds'))} title="最短间隔">
                <UnitNumber disabled={saving} label="最短间隔" max={1440} min={0.5} onChange={value => set('cooldown_seconds')(Math.round(value * 60))} step={0.5} unit="分钟" value={draft.cooldown_seconds / 60} />
              </SettingRow>
              <SettingRow description="超时未发出则自动跳过，不延迟补发。" modified={original('candidate_ttl_seconds', `${saved.candidate_ttl_seconds} 秒`)} title="触发有效时长">
                <UnitNumber disabled={saving} label="触发有效时长" max={300} min={1} onChange={set('candidate_ttl_seconds')} unit="秒" value={draft.candidate_ttl_seconds} />
              </SettingRow>
              <SettingRow description="上一次主动搭话未获回应前，不再发起下一次。" modified={original('require_response_before_next', saved.require_response_before_next ? '开' : '关')} title="未回应前不重复搭话">
                <Switch aria-label="未回应前不重复搭话" checked={draft.require_response_before_next} disabled={saving} onCheckedChange={set('require_response_before_next')} />
              </SettingRow>
            </ul>
          )}
        </FramePanel>
      </FrameSection>

      {preview && saved && draft && (
        <FrameSection
          action={(
            <Button
              onClick={() => {
                setSimulation({ policy: draft, at: new Date().toISOString() });
              }}
              variant="ghost"
            >
              重新模拟
            </Button>
          )}
          className="md:mt-1"
          description={(
            <span role="status">
              {policyDiff(simulation?.policy ?? saved, draft).length
                ? '设置已变化，请重新模拟以更新结果。'
                : (simulation ? `${formatClock(simulation.at)} 已按当前设置模拟。` : '当前结果基于已保存的设置。')}
              模拟不会保存设置、发声或消耗额度。
            </span>
          )}
          title="模拟记录"
        >
          <FramePanel className="p-0">
            <RowList className="md:[&>li>*]:py-[10.5px]">
              {previewCompanionPolicy(preview.companion.shadow, simulation?.policy ?? saved).map(record => (
                <ListRow
                  stackOnNarrow
                  description={record.detail}
                  key={record.id}
                  title={record.title}
                  trailing={record.wouldTrigger ? <StatusBadge tone="shadow">可触发</StatusBadge> : <Badge className="text-muted-foreground" variant="outline">已跳过</Badge>}
                />
              ))}
            </RowList>
          </FramePanel>
        </FrameSection>
      )}
    </>
  );
}

/* 记忆 设置 ---------------------------------------------------------------- */

const captureModes = { auto: 'llm_selected', manual: 'explicit_tool_only', off: 'none' } as const;

export function MemorySettings() {
  const now = useNow();
  const preview = usePreview();
  const session = useSession();
  const policy = useData(getMemoryPrivacy, mockEnabled ? null : {});
  const update = useMutation(updateMemoryPrivacy);
  const [saving, setSaving] = useState(false);
  usePageCrumb('记忆');

  const mode = preview?.memorySettings.mode ?? (policy.data?.capture_mode === 'llm_selected' ? 'auto' : (policy.data?.capture_mode === 'explicit_tool_only' ? 'manual' : 'off'));
  const pausedUntil = preview?.memorySettings.pausedUntil ?? policy.data?.paused_until ?? null;
  const readonly = !mockEnabled && (session?.user.role !== 'admin' || !policy.data?.enabled);
  const description = mockEnabled ? '管理个人记忆的提炼方式与暂停规则。' : '此规则适用于整个实例。管理员可以更改，所有成员均可查看。';

  async function savePrivacy(body: MemoryPrivacyUpdateRequest, savePreview: () => Promise<void>) {
    if (saving || readonly) return;
    setSaving(true);
    try {
      if (preview) return await savePreview();
      const result = await update.trigger({ body });
      await policy.mutate(result, { revalidate: false });
    } catch (error) {
      toastManager.add({ type: 'error', title: '记忆设置没有保存', description: describeApiError(error, aliaApiUrl) });
    } finally {
      setSaving(false);
    }
  }

  if (!preview && !policy.data) {
    return (
      <>
        <PageHeader description={description} title="记忆" />
        {policy.error ? <RequestError error={policy.error} onRetry={() => { void policy.mutate(); }} retrying={policy.isValidating} title="无法读取记忆规则" /> : <Skeleton className="h-36" />}
      </>
    );
  }
  const paused = pausedUntil !== null && Date.parse(pausedUntil) > now;
  return (
    <>
      <PageHeader description={description} title="记忆" />
      {policy.data?.enabled === false && <p className="text-muted-foreground text-sm">此实例已关闭记忆功能。</p>}
      <FrameSection description="涉及隐私的敏感信息默认不记录，仅在你明确要求时保存" title="记录规则">
        <FramePanel className="p-0">
          <ul className="flex flex-col divide-y">
            <li className="flex flex-col gap-3 px-4 py-3.5">
              <div className="flex flex-col gap-0.5">
                <span className="font-medium text-sm">记录方式</span>
                <span className="text-muted-foreground text-sm">
                  {mode === 'auto' && '自动提炼对话中的长期偏好与背景信息。'}
                  {mode === 'manual' && '只在你明确说「记住」时才记录。'}
                  {mode === 'off' && '不再记录新的记忆，已有记录保持不变。'}
                </span>
              </div>
              <Choice
                aria-label="记录方式"
                className="max-sm:w-full max-sm:[&>button]:grow max-sm:[&>button]:px-2 max-sm:[&>button]:text-sm"
                disabled={readonly || saving}
                onValueChange={value => { void savePrivacy({ capture_mode: captureModes[value] }, () => previewActions.setMemoryMode(value)); }}
                options={[{ value: 'off', label: MEMORY_MODE_LABELS.off }, { value: 'manual', label: MEMORY_MODE_LABELS.manual }, { value: 'auto', label: MEMORY_MODE_LABELS.auto }]}
                value={mode}
              />
            </li>
            <SettingRow
              description={paused ? `暂停到 ${formatWhen(pausedUntil, now)}` : (preview ? '暂停期间停止提炼新记忆，已有记录仍正常参与对话引用。' : '暂停期间，Alia 不会在对话中读取或提炼记忆。')}
              title={preview ? '暂停新增' : '暂停使用记忆'}
            >
              <Button
                disabled={readonly || saving}
                onClick={() => { void savePrivacy(paused ? { clear_pause: true } : { pause_days: 7 }, () => previewActions.pauseMemory(paused ? null : 7)); }}
                size="sm"
                variant="outline"
              >{paused ? '恢复记录' : '暂停 7 天'}</Button>
            </SettingRow>
          </ul>
        </FramePanel>
      </FrameSection>
      <div className="flex items-center justify-between gap-4 px-1 text-muted-foreground text-sm">
        <span>如需查看、编辑或删除单条记录，请前往「记忆」页。</span>
        <Button className="text-foreground" render={<Link href="/memory" />} variant="ghost">打开记忆</Button>
      </div>
    </>
  );
}

/* 设备 设置 ---------------------------------------------------------------- */

function AddSensorDialog({ open, onOpenChange }: { open: boolean, onOpenChange: (open: boolean) => void }) {
  const { trigger, isMutating } = useMutation(registerSensor);
  const revalidate = useRevalidateAll();
  const [errors, setErrors] = useState<Record<string, string>>({});
  async function submit(values: Record<string, unknown>) {
    try {
      await trigger({
        body: {
          sensor_id: String(values.sensor_id).trim(),
          display_name: String(values.display_name).trim(),
          source: String(values.source).trim(),
          unit: typeof values.unit === 'string' && values.unit.trim() ? values.unit.trim() : undefined
        }
      });
      void revalidate();
      onOpenChange(false);
      toastManager.add({ type: 'success', title: '已添加传感器', description: '收到第一条读数后会显示数值。' });
    } catch (error) {
      setErrors({ sensor_id: describeApiError(error, aliaApiUrl) });
    }
  }
  return (
    <Dialog onOpenChange={onOpenChange} open={open}>
      <DialogPopup className="max-w-md">
        <Form className="flex min-h-0 flex-col" errors={errors} onFormSubmit={(values) => { void submit(values); }}>
          <DialogHeader>
            <DialogTitle className="font-medium text-base">添加传感器</DialogTitle>
            <DialogDescription>传感器读数只用于环境感知，不会直接触发物理动作。</DialogDescription>
          </DialogHeader>
          <DialogPanel className="flex flex-col gap-4">
            <Field name="display_name">
              <FieldLabel>名称</FieldLabel>
              <Input placeholder="书房温度" required />
            </Field>
            <Field name="sensor_id">
              <FieldLabel>传感器 ID</FieldLabel>
              <Input className="font-mono" placeholder="room:temperature" required />
              <FieldDescription>设备上报读数时使用的标识。</FieldDescription>
              <FieldError />
            </Field>
            <Field name="source">
              <FieldLabel>数据源</FieldLabel>
              <Input placeholder="pi-5" required />
            </Field>
            <Field name="unit">
              <FieldLabel>单位（选填）</FieldLabel>
              <Input placeholder="°C" />
            </Field>
          </DialogPanel>
          <DialogFooter>
            <DialogClose render={<Button variant="outline" />}>取消</DialogClose>
            <Button loading={isMutating} type="submit">添加</Button>
          </DialogFooter>
        </Form>
      </DialogPopup>
    </Dialog>
  );
}

function SensorDiagnostic({ sensor, onRemove }: { sensor: SensorSummary, onRemove?: (sensor: SensorSummary) => void }) {
  const definition = useData(getSensor, { path: { sensor_id: sensor.sensor_id } });
  return (
    <li className="flex items-center justify-between gap-3 py-2">
      <div className="min-w-0">
        <p className="text-foreground">{sensor.display_name}</p>
        <p className="break-all font-mono text-xs">{sensor.sensor_id}{definition.data && ` · ${definition.data.source}`}</p>
      </div>
      {onRemove && <Button aria-label={`移除${sensor.display_name}`} onClick={() => onRemove(sensor)} size="xs" variant="ghost">移除</Button>}
    </li>
  );
}

export function DeviceSettings() {
  const now = useNow();
  const offline = useApiOffline();
  const device = useDevice();
  const session = useSession();
  const sensors = useData(listSensors, {}, { refreshInterval: 10000 });
  const bound = useData(getBoundDevice, {});
  const status = useData(getBoundDeviceStatus, {});
  const unbind = useMutation(unbindDevice);
  const remove = useMutation(unregisterSensor);
  const revalidate = useRevalidateAll();
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<SensorSummary | null>(null);
  const [confirmUnbind, setConfirmUnbind] = useState(false);
  const isAdmin = session?.user.role === 'admin';
  const readings = accessLost(sensors.error) ? undefined : sensors.data;
  const canUnbind = !offline && (
    (bound.error === undefined && Boolean(bound.data?.device_id && bound.data.bind_required === false))
    || (status.error === undefined && status.data?.online === true)
  );
  usePageCrumb(device.name);

  async function removeSensor() {
    if (!removing) return;
    try {
      await remove.trigger({ path: { sensor_id: removing.sensor_id } });
      await sensors.mutate();
      setRemoving(null);
      toastManager.add({ type: 'success', title: '已移除传感器' });
    } catch (error) {
      toastManager.add({ type: 'error', title: '移除失败', description: describeApiError(error, aliaApiUrl) });
    }
  }

  async function confirmUnbinding() {
    if (!canUnbind || unbind.isMutating) return;
    try {
      const receipt: unknown = await unbind.trigger({ body: {} });
      if (!receipt || typeof receipt !== 'object' || !('success' in receipt) || receipt.success !== true) {
        const reason = receipt && typeof receipt === 'object' && 'message' in receipt && typeof receipt.message === 'string' ? receipt.message : '设备未确认解绑。';
        toastManager.add({ type: 'error', title: '解除绑定失败', description: reason });
        return;
      }
      await revalidate();
      setConfirmUnbind(false);
      toastManager.add({ type: 'success', title: '已解除设备绑定' });
    } catch (error) {
      toastManager.add({ type: 'error', title: '解除绑定失败', description: describeApiError(error, aliaApiUrl) });
    }
  }

  return (
    <>
      <PageHeader
        actions={<Button render={<Link href={mockEnabled ? '/devices/pi-5' : '/devices'} />} variant="outline">查看实时状态</Button>}
        description="管理该设备的传感器接入与配对绑定。实时遥测与动作记录请前往「设备」页查看。"
        title={device.name}
      />
      <FrameSection
        action={isAdmin && <Button onClick={() => setAdding(true)} variant="ghost">添加传感器</Button>}
        description="仅用于环境感知，传感器读数不会直接触发物理动作。"
        footer={readings && readings.length > 0 && (
          <Disclosure className="w-full" hint="传感器 ID 与数据源" label="诊断详情">
            <ul className="divide-y">{readings.map(sensor => <SensorDiagnostic key={sensor.sensor_id} onRemove={isAdmin ? setRemoving : undefined} sensor={sensor} />)}</ul>
          </Disclosure>
        )}
        title="传感器"
      >
        <FramePanel className="p-0">
          {sensors.error !== undefined && (
            <div className="p-4"><RequestError error={sensors.error} onRetry={() => { void sensors.mutate(); }} retrying={sensors.isValidating} title={readings ? '传感器未更新，以下是上次读数' : '无法读取传感器'} /></div>
          )}
          {!readings && sensors.error === undefined && <Skeleton className="m-4 h-32" />}
          {readings?.length === 0 && <EmptyState compact title="还没有传感器" />}
          {readings && <SensorRows now={now} sensors={readings} stale={offline || sensors.error !== undefined} />}
        </FramePanel>
      </FrameSection>
      <p className="px-1 text-muted-foreground text-sm">仅管理员可添加或移除传感器。</p>
      <FrameSection description="解绑后将断开该设备的语音与硬件控制连接，重新配对后方可恢复。" title="解除绑定">
        <FramePanel className="flex items-center justify-between gap-4 p-4">
          <span className="text-muted-foreground text-sm">{offline ? '设备连接状态未知，恢复联网后再试。' : '仅管理员或设备绑定人可执行此操作。'}</span>
          <Button disabled={!canUnbind} onClick={() => setConfirmUnbind(true)} variant="destructive-outline">解除绑定</Button>
        </FramePanel>
      </FrameSection>
      <AlertDialog onOpenChange={open => { if (!open && !remove.isMutating) setRemoving(null); }} open={Boolean(removing)}>
        <AlertDialogPopup>
          <AlertDialogHeader>
            <AlertDialogTitle>移除「{removing?.display_name}」？</AlertDialogTitle>
            <AlertDialogDescription>该传感器将从设备列表中移除。重新接入时需要再次添加。</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose disabled={remove.isMutating} render={<Button variant="outline" />}>取消</AlertDialogClose>
            <Button loading={remove.isMutating} onClick={() => { void removeSensor(); }} variant="destructive">移除传感器</Button>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>
      <AlertDialog onOpenChange={open => { if (!unbind.isMutating) setConfirmUnbind(open); }} open={confirmUnbind}>
        <AlertDialogPopup>
          <AlertDialogHeader>
            <AlertDialogTitle>解除「{device.name}」的绑定？</AlertDialogTitle>
            <AlertDialogDescription>{offline ? '设备连接状态未知，恢复联网后再试。' : '设备的语音与硬件控制连接将断开。重新配对后才能恢复。'}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose disabled={unbind.isMutating} render={<Button variant="outline" />}>取消</AlertDialogClose>
            <Button disabled={!canUnbind} loading={unbind.isMutating} onClick={() => { void confirmUnbinding(); }} variant="destructive">确认解除绑定</Button>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>
      <AddSensorDialog key={String(adding)} onOpenChange={setAdding} open={adding} />
    </>
  );
}

/* 成员与访问 --------------------------------------------------------------- */

function MemberEditor({ member, self, onDone }: { member: UserResponse, self: boolean, onDone: () => void }) {
  const now = useNow();
  const revalidate = useRevalidateAll();
  const update = useMutation(updateUser);
  const remove = useMutation(deleteUser);
  const [role, setRole] = useState(member.role);
  const [disabled, setDisabled] = useState(member.status === 'disabled');
  const [confirmDelete, setConfirmDelete] = useState(false);
  const editorRef = useRef<HTMLDivElement>(null);
  const busy = update.isMutating || remove.isMutating;
  const dirty = role !== member.role || disabled !== (member.status === 'disabled');
  useEffect(() => {
    editorRef.current?.focus();
  }, []);

  async function save() {
    try {
      await update.trigger({ path: { id: member.id }, body: { role, status: disabled ? 'disabled' : 'active' } });
      toastManager.add({ type: 'success', title: `已更新「${member.name}」`, description: disabled ? '对方将无法继续操作。' : undefined });
      void revalidate();
    } catch (error) {
      toastManager.add({ type: 'error', title: '没有保存成功', description: describeApiError(error, aliaApiUrl) });
    }
  }

  async function destroy() {
    try {
      await remove.trigger({ path: { id: member.id } });
      setConfirmDelete(false);
      toastManager.add({ type: 'success', title: `已删除「${member.name}」的账号` });
      onDone();
      void revalidate();
    } catch (error) {
      toastManager.add({ type: 'error', title: '没有删除成功', description: describeApiError(error, aliaApiUrl) });
    }
  }

  return (
    <FrameSection
      action={<UserStatusBadge status={member.status} />}
      aria-label={`管理${member.name}`}
      className="scroll-mt-16 wrap-anywhere outline-none focus-visible:ring-2 focus-visible:ring-ring [&>footer]:flex-wrap [&>footer]:gap-y-2"
      description={`${member.email} · 上次登录：${member.last_login_at ? formatWhen(member.last_login_at, now) : '从未登录'}`}
      footer={(
        <>
          <span>{self ? '无法在这里更改自己的角色或停用、删除自己的账号。' : '删除后该账号将无法登录，且无法在这里恢复。'}</span>
          <span className="flex shrink-0 gap-2">
            <Button disabled={self || busy} onClick={() => setConfirmDelete(true)} size="sm" variant="destructive-outline">删除账号</Button>
            <Button disabled={self || !dirty || busy} loading={update.isMutating} onClick={() => { void save(); }} size="sm">保存</Button>
          </span>
        </>
      )}
      id="member-editor"
      ref={editorRef}
      role="region"
      tabIndex={-1}
      title={member.name}
    >
      <FramePanel className="p-0">
        <ul className="flex flex-col divide-y">
          <SettingRow description="维护者可发布人格版本，管理员还可以管理成员账号与角色。" title="角色">
            <Choice
              aria-label="角色"
              disabled={self || busy}
              onValueChange={setRole}
              options={[
                { value: 'admin', label: '管理员' },
                { value: 'maintainer', label: '维护者' },
                { value: 'user', label: '成员' }
              ]}
              value={role}
            />
          </SettingRow>
          <SettingRow description="停用后对方将无法继续操作，重新启用后恢复访问。" title="停用账号">
            <Switch aria-label="停用账号" checked={disabled} disabled={self || busy} onCheckedChange={setDisabled} />
          </SettingRow>
          <SettingRow description="管理员可以查看实例中的对话。每位成员的记忆记录与陪伴偏好仅本人可见。" title="隐私边界" />
        </ul>
      </FramePanel>
      <AlertDialog onOpenChange={open => { if (!busy) setConfirmDelete(open); }} open={confirmDelete}>
        <AlertDialogPopup>
          <AlertDialogHeader>
            <AlertDialogTitle>删除「{member.name}」的账号？</AlertDialogTitle>
            <AlertDialogDescription>删除后无法恢复，对方将无法再登录。</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogClose disabled={busy} render={<Button variant="ghost" />}>取消</AlertDialogClose>
            <Button loading={remove.isMutating} onClick={() => { void destroy(); }} variant="destructive">删除账号</Button>
          </AlertDialogFooter>
        </AlertDialogPopup>
      </AlertDialog>
    </FrameSection>
  );
}

export function MembersSettings() {
  const session = useSession();
  const isAdmin = session?.user.role === 'admin';
  const users = useData(listUsers, isAdmin ? {} : null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  usePageCrumb('成员与访问');
  if (!isAdmin) return <EmptyState compact title="仅管理员可查看和管理成员" />;

  const members = (users.data ?? []).filter(user => user.status !== 'deleted');
  const selected = selectedId ? indexBy(members, user => user.id).get(selectedId) : undefined;
  const disabledCount = members.filter(user => user.status === 'disabled').length;

  return (
    <>
      <PageHeader description="管理可登录此实例的成员账号与角色权限（仅管理员可见）。" title="成员与访问" />
      {users.error !== undefined && !users.data && (
        <RequestError error={users.error} onRetry={() => { void users.mutate(); }} retrying={users.isValidating} title="无法读取成员" />
      )}
      <FrameSection
        action={users.data && <Badge className="text-muted-foreground" variant="outline">共 {members.length} 人</Badge>}
        description="当前实例的注册账号"
        footer={users.data && <span>共 {members.length} 名成员{disabledCount > 0 ? `（${disabledCount} 名已停用）` : ''}。已停用账号仍保留在列表中，可随时重新启用。</span>}
        title="成员"
      >
        <FramePanel className="p-0">
          {!users.data && users.error === undefined && <Skeleton className="m-4 h-40" />}
          <ul className="flex flex-col divide-y">
            {members.map(member => (
              <li className={member.id === selectedId ? 'bg-accent' : undefined} key={member.id}>
                <div className="flex items-center gap-3 px-4 py-3">
                  <Avatar className="shrink-0 border bg-card"><AvatarFallback className="bg-card text-muted-foreground">{[...member.name][0]}</AvatarFallback></Avatar>
                  <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1.5">
                    <div className="flex min-w-0 grow basis-36 flex-col">
                      <span className="truncate font-medium text-sm">{member.name}</span>
                      <span className="truncate text-muted-foreground text-xs">{member.email}</span>
                    </div>
                    <span className="flex flex-wrap items-center gap-2">
                      <Badge className="text-muted-foreground" variant="outline">{ROLE_LABELS.get(member.role) ?? member.role}</Badge>
                      <UserStatusBadge status={member.status} />
                    </span>
                  </div>
                  <Button aria-controls={member.id === selectedId ? 'member-editor' : undefined} aria-expanded={member.id === selectedId} aria-label={`管理${member.name}`} onClick={() => setSelectedId(previous => (previous === member.id ? null : member.id))} size="sm" variant="ghost">管理</Button>
                </div>
              </li>
            ))}
          </ul>
        </FramePanel>
      </FrameSection>
      {selected && <MemberEditor key={`${selected.id}:${selected.updated_at}`} member={selected} onDone={() => setSelectedId(null)} self={selected.id === session.user.id} />}
    </>
  );
}
