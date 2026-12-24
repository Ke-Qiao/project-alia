'use client';

import { useState } from 'react';

import { DeploymentOnboarding } from './deployment-onboarding';
import { FrameSection } from '@/components/alia/frame-section';
import { PageHeader } from '@/components/alia/page';
import { EmptyState } from '@/components/alia/steps';
import { RequestError } from '@/components/request-error';
import { usePageCrumb } from '@/components/shell/crumbs';
import { Button } from '@/components/ui/button';
import { FramePanel } from '@/components/ui/frame';
import { Input } from '@/components/ui/input';
import { Skeleton } from '@/components/ui/skeleton';
import { toastManager } from '@/components/ui/toast';
import { ApiError, describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { getDeployment, publishDeployment } from '@/lib/api/generated';
import type { DeploymentConfig } from '@/lib/api/generated';
import { useSession } from '@/lib/auth/session';
import { useData, useMutation } from '@/lib/data';

const assignments = [
  ['conversation', '对话'], ['memory_capture', '记忆采集'], ['maintenance', '记忆维护'],
  ['insights', '反思与习惯分析'], ['cache_review', '缓存审核']
] as const;

export function DeploymentSettings() {
  usePageCrumb('模型部署');
  const session = useSession();
  const admin = session?.user.role === 'admin';
  const status = useData(getDeployment, admin ? {} : null);
  const publish = useMutation(publishDeployment);
  const [draft, setDraft] = useState<DeploymentConfig | null>(null);
  const [error, setError] = useState('');
  if (!admin) return <EmptyState compact title="仅管理员可管理模型部署" />;
  if (status.error) return <RequestError error={status.error} onRetry={() => { void status.mutate(); }} retrying={status.isValidating} title="无法读取模型部署" />;
  if (!status.data) return <Skeleton className="h-44" />;
  const current = status.data.deployment;
  const value = draft ?? current;
  const profiles = Object.entries(value?.profiles ?? {}).filter(([, profile]) => profile.kind !== 'embedding');
  const busy = publish.isMutating;
  const conflict = draft && current?.version !== draft.version;
  async function save() {
    if (!draft || busy || conflict) return;
    setError('');
    try {
      const result = await publish.trigger({ body: {
        expected_version: draft.version,
        deployment: { ...draft, version: draft.version + 1 }
      } });
      await status.mutate(result, { revalidate: false });
      setDraft(null);
      toastManager.add({ type: 'success', title: '新部署已生效' });
    } catch (error_) {
      setError(error_ instanceof ApiError && error_.status === 409 ? '部署版本已变化。请重新载入后编辑。' : describeApiError(error_, aliaApiUrl));
      await status.mutate();
    }
  }
  return (
    <>
      <PageHeader description="发布后，新对话轮次使用新版本。正在进行的轮次会用原来的模型完成。" title="模型部署" />
      <FrameSection action={<Button disabled={busy} onClick={() => { setDraft(null); setError(''); void status.mutate(); }} size="sm" variant="ghost">重新载入</Button>} title="部署状态">
        <FramePanel className="flex flex-wrap gap-x-8 gap-y-2 p-4 text-sm">
          <span>已保存版本 <strong>{status.data.committed_version ?? '未知'}</strong></span>
          <span>生效版本 <strong>{status.data.active_version ?? '暂不可用'}</strong></span>
          {status.data.last_failure && <p className="w-full wrap-anywhere text-destructive-foreground">{status.data.last_failure}</p>}
        </FramePanel>
      </FrameSection>
      {current && (
        <DeploymentOnboarding
          current={current}
          key={current.version}
          locked={busy || !!draft}
          refresh={async result => {
            if (result) await status.mutate(result, { revalidate: false });
            else await status.mutate();
          }}
        />
      )}
      {value && profiles.length > 0 && (
        <details>
          <summary className="cursor-pointer text-sm">高级设置 · 任务分配</summary>
          <FrameSection
            description="后台任务独立配置。修改模型 ID 会影响引用它的所有任务，并可能需要重新验证。"
            footer={(
              <>
                <span aria-live="polite">{conflict ? '版本已变化，请重新载入。' : (error || (draft ? '有未发布的更改' : '已与服务器同步'))}</span>
                <Button disabled={!draft || Boolean(conflict) || busy} loading={busy} onClick={() => { void save(); }}>发布部署</Button>
              </>
            )}
            title="任务分配"
          >
            <FramePanel className="divide-y">
              {assignments.map(([key, label]) => (
                <label className="flex items-center justify-between gap-3 px-4 py-3 text-sm" key={key}>
                  {label}
                  <select className="max-w-1/2 rounded-lg border bg-background px-3 py-1.5" disabled={busy} onChange={event => setDraft({ ...value, [key]: event.target.value || null })} value={value[key] ?? ''}>
                    {key !== 'conversation' && <option value="">不启用</option>}
                    {profiles.map(([id]) => <option key={id} value={id}>{id}</option>)}
                  </select>
                </label>
              ))}
              {profiles.map(([id, profile]) => (
                <label className="flex flex-col gap-2 px-4 py-3 text-sm" key={id}>
                  <span>{id} · 模型 ID</span>
                  <Input disabled={busy} maxLength={256} onChange={event => setDraft({ ...value, profiles: { ...value.profiles, [id]: { ...profile, model: event.target.value } } })} value={profile.model} />
                  <span className="wrap-anywhere text-muted-foreground text-xs">{profile.provider} · {profile.combinations?.join(' / ')}</span>
                </label>
              ))}
            </FramePanel>
          </FrameSection>
        </details>
      )}
    </>
  );
}
