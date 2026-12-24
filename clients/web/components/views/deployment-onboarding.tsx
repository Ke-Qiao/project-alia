'use client';

import { useEffect, useState } from 'react';

import { FrameSection } from '@/components/alia/frame-section';
import { Button } from '@/components/ui/button';
import { FramePanel } from '@/components/ui/frame';
import { Input } from '@/components/ui/input';
import { toastManager } from '@/components/ui/toast';
import { ApiError, describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { applyAutoflow, previewAutoflow, verifyAutoflow } from '@/lib/api/generated';
import type { AutoFlowChange, AutoFlowPreview, DeploymentConfig, DeploymentStatus, LlmProviderProfileSection, ProbeOffer } from '@/lib/api/generated';
import { useMutation } from '@/lib/data';

const services = {
  openai: { label: 'OpenAI', base: 'https://api.openai.com/v1' },
  gemini: { label: 'Gemini', base: 'https://generativelanguage.googleapis.com/v1beta' },
  anthropic: { label: 'Anthropic', base: 'https://api.anthropic.com/v1' },
  custom: { label: '自托管服务', base: '' },
  embedding: { label: '向量服务（OpenAI 协议）', base: '' },
  tts: { label: '语音合成服务（TTS）', base: '' }
};
type Service = keyof typeof services;
const modalities = new Set(['image', 'audio', 'video', 'video_audio', 'pdf', 'office', 'device_audio', 'mixed']);
const rUnsafeId = /[^\w.-]/g;
const variable = /^ALIA_MODEL_[A-Z0-9_]+$/;
const coverage: Record<string, string> = {
  text: '文字', image: '图片', audio: '原声', video: '无声视频', video_audio: '有声视频',
  pdf: 'PDF', office: '办公文档', device_audio: '设备录音', mixed: '图文与原声混排'
};
const selectClass = 'h-9 min-w-0 max-w-full rounded-lg border bg-background px-3';
const labels = { enable: '添加并启用', save: '仅保存', prefer: '设为首选', disable: '停用' };
type Action = keyof typeof labels;
type Connection = LlmProviderProfileSection;
interface Selection {
  model: string,
  revision: string,
  gateway: string,
  combinations: string[],
  confirmed: boolean
}
interface Review {
  change: AutoFlowChange,
  preview: AutoFlowPreview
}

function available(current: DeploymentConfig, id: string, now: number) {
  const connection = current.providers[id];
  const options = new Map<string, Selection>();
  if (!id || !Object.hasOwn(current.providers, id)) return options;
  const openAiPath = connection.type === 'openai' && connection.api_family === 'responses' ? 'openai/v1/responses' : 'openai/v1/chat/completions';
  const protocol = connection.type === 'gemini'
    ? 'gemini/v1beta/generateContent'
    : (connection.type === 'anthropic'
      ? 'anthropic/v1/messages@' + (connection.version ?? '2023-06-01')
      : openAiPath);
  // The server rechecks scope, validity and the compiled adapter at preview,
  // publication and admission. Listing a model here never proves a capability.
  const scoped = current.evidence?.filter(item => item.provider === id && item.endpoint === connection.base_url
    && item.credential_env === connection.credential_env && item.protocol === protocol && item.mode === 'turn'
    && item.expires_at > now && !Object.entries(current.profiles).some(([profileId, profile]) => {
    const policy = current.autoflow?.policies?.[profileId];
    return profile.provider === id && profile.model === item.model
      && (policy?.revision || profile.model) === item.revision
      && (policy?.gateway_revision || connection.base_url) === item.gateway_revision;
  }));
  if (scoped) {
    const blocked = scoped.filter(row => row.state === 'unsupported' && row.source !== 'declaration');
    for (let i = 0, len = scoped.length; i < len; i++) {
      const item = scoped[i];
      if (item.state === 'unsupported' || blocked.some(row => row.model === item.model && row.revision === item.revision
        && row.gateway_revision === item.gateway_revision && (row.combination === item.combination || row.combination === 'text'))) continue;
      const key = JSON.stringify([item.model, item.revision, item.gateway_revision]);
      const option = options.get(key) ?? { model: item.model, revision: item.revision, gateway: item.gateway_revision, combinations: [], confirmed: false };
      if (!option.combinations.includes(item.combination)) option.combinations.push(item.combination);
      if (item.combination === 'text' && item.state === 'confirmed' && item.source !== 'declaration') option.confirmed = true;
      options.set(key, option);
    }
  }
  return options;
}

function uniqueId(name: string, used: object) {
  const base = name.replaceAll(rUnsafeId, '-').slice(0, 110);
  let id = base;
  let suffix = 1;
  while (id in used) id = base + '-' + suffix++;
  return id;
}

function Delta({ review, busy, apply, verify, cancel }: {
  review: Review,
  busy: boolean,
  apply: () => void,
  verify: (id: string, offer: ProbeOffer) => void,
  cancel: () => void
}) {
  const { change, preview } = review;
  return (
    <FramePanel className="grid gap-3 p-4 text-sm wrap-anywhere" data-testid="autoflow-preview">
      <h3 className="font-medium">确认更改 · {change.ids.join('、')}</h3>
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2 [&_dt]:text-muted-foreground">
        <dt>新增覆盖</dt><dd>{preview.added.map(name => coverage[name] ?? name).join('、') || '无'}</dd>
        <dt>日常选择</dt><dd>{preview.before || '暂无'} → {preview.after || '暂无'}</dd>
        <dt>使用限制</dt><dd>{preview.limited.join('、') || '无新增限制'}</dd>
        <dt>新外发目标</dt><dd>{preview.destinations.join('、') || '无'}</dd>
        <dt>费用影响</dt><dd>{preview.cost}</dd>
        {!!preview.references.length && <><dt>仍在使用</dt><dd>{preview.references.join('、')}</dd></>}
      </dl>
      {Object.entries(preview.offers).map(([id, offer]) => (
        <div className="grid gap-2 rounded-lg border p-3" key={id}>
          <p>{id} · 还需验证 {coverage[offer.combination] ?? offer.combination}。只向 {offer.destination} 发送{offer.sample}，最多调用 {offer.max_calls} 次。{offer.cost}</p>
          <p className="text-muted-foreground">不会使用聊天内容或你的文件。验证后请核对最新预览再确认启用。</p>
          <Button className="justify-self-start" disabled={busy} onClick={() => verify(id, offer)} size="sm">验证并启用</Button>
        </div>
      ))}
      {preview.can_apply && !!preview.destinations.length && <p>确认后，允许将符合条件的请求发送到上方列出的新目标。</p>}
      <div className="flex flex-wrap gap-2">
        {preview.can_apply && <Button data-testid="autoflow-apply" disabled={busy} onClick={apply}>{labels[change.action]}</Button>}
        <Button disabled={busy} onClick={cancel} variant="outline">取消</Button>
      </div>
    </FramePanel>
  );
}

export function DeploymentOnboarding({ current, locked, refresh }: {
  current: DeploymentConfig,
  locked: boolean,
  refresh: (result?: DeploymentStatus) => Promise<void>
}) {
  const preview = useMutation(previewAutoflow);
  const apply = useMutation(applyAutoflow);
  const verify = useMutation(verifyAutoflow);
  const [review, setReview] = useState<Review | null>(null);
  const [error, setError] = useState('');
  const connections = Object.keys(current.providers);
  const [connection, setConnection] = useState(connections.length ? 'reuse:' + connections[0] : 'openai');
  const [chosen, setChosen] = useState<string[] | null>(null);
  const [model, setModel] = useState('');
  const [address, setAddress] = useState('');
  const [reference, setReference] = useState('');
  const [protocol, setProtocol] = useState('openai');
  const [dimensions, setDimensions] = useState('');
  const busy = locked || preview.isMutating || apply.isMutating || verify.isMutating;
  const existing = connection.startsWith('reuse:') ? connection.slice(6) : '';
  const service = existing ? undefined : services[connection as Service];
  const tts = connection === 'tts';
  const vector = connection === 'embedding';
  const [now, setNow] = useState(() => Date.now() / 1000);
  useEffect(() => {
    if (!current.evidence?.length) return;
    const timer = setInterval(() => setNow(Date.now() / 1000), 1000);
    return () => clearInterval(timer);
  }, [current.evidence]);
  const options = available(current, existing, now);
  const selected = chosen ?? (options.size === 1 ? [...options.keys()] : []);
  const endpoint = service?.base || address.trim();
  const enabled = current.autoflow?.enabled?.length ? current.autoflow.enabled : [current.conversation].filter(Boolean);

  async function run(action: () => Promise<void>) {
    setError('');
    try {
      await action();
    } catch (error_) {
      if (error_ instanceof ApiError && error_.status === 409) {
        setReview(null);
        await refresh();
        setError('部署、接线、权限或能力已变化。请重新预览后确认。');
      } else {
        setError(describeApiError(error_, aliaApiUrl));
      }
    }
  }

  function inspect(action: Action, ids: string[], deployment: DeploymentConfig = current) {
    const change: AutoFlowChange = { expected_version: current.version, deployment, action, ids };
    void run(async () => {
      const result = await preview.trigger({ body: change });
      setReview({ change, preview: result });
    });
  }

  function add(action: Action) {
    const deployment = structuredClone(current);
    const used = () => ({ ...deployment.profiles, ...deployment.autoflow?.synthesis });
    if (tts) {
      const id = uniqueId('tts', used());
      deployment.autoflow = { ...deployment.autoflow, synthesis: { ...deployment.autoflow?.synthesis, [id]: endpoint } };
      inspect('save', [id], deployment);
      return;
    }
    const provider = existing || uniqueId(connection, deployment.providers);
    if (!existing) {
      if (reference && !variable.test(reference)) {
        setError('只填写以 ALIA_MODEL_ 开头的服务器凭据变量名。请勿粘贴密钥。');
        return;
      }
      const type = connection === 'custom' ? protocol : connection;
      const target = { base_url: endpoint, credential_env: reference };
      const next: Connection = type === 'gemini' || type === 'anthropic'
        ? { ...target, type }
        : { ...target, type: 'openai', api_family: type === 'responses' ? 'responses' : 'chat_completions' };
      deployment.providers[provider] = next;
    }
    const selections = selected.flatMap(id => options.get(id) ?? []);
    if (model.trim()) selections.push({ model: model.trim(), revision: '', gateway: '', combinations: [], confirmed: false });
    const ids = selections.map(item => {
      const id = uniqueId(provider + '-' + item.model, used());
      const inputs = item.combinations.filter(name => modalities.has(name));
      const combinations = ['text'];
      if (inputs.length) combinations.push('multimodal');
      if (inputs.includes('office')) combinations.push('office_documents');
      deployment.profiles[id] = vector
        ? { provider, model: item.model, kind: 'embedding', dimensions: Number(dimensions), combinations: [] }
        : { provider, model: item.model, combinations };
      const gateway = item.gateway === deployment.providers[provider].base_url ? '' : item.gateway;
      const revision = item.revision === item.model ? '' : item.revision;
      if (revision || gateway || inputs.length) {
        deployment.autoflow = { ...deployment.autoflow, policies: { ...deployment.autoflow?.policies, [id]: { revision, gateway_revision: gateway, inputs } } };
      }
      return id;
    });
    if (ids.length) inspect(action, ids, deployment);
  }

  const valid = (existing || endpoint) && (tts || model.trim() || selected.length > 0) && (!vector || !!dimensions);
  const reset = () => {
    setReview(null);
    setError('');
  };
  return (
    <>
      <FrameSection description="先预览，再确认。只保存的模型不会接收对话。" title="接入模型">
        {!review && (
          <FramePanel className="grid gap-4 p-4 text-sm">
            <fieldset className="grid min-w-0 gap-3" disabled={busy}>
              <label className="grid gap-1.5">
                <span>服务</span>
                <select
                  aria-label="服务"
                  className={selectClass}
                  onChange={event => {
                    setConnection(event.target.value);
                    setChosen(null);
                    setModel('');
                    setAddress('');
                    setReference('');
                    reset();
                  }}
                  value={connection}
                >
                  {connections.map(id => <option key={id} value={'reuse:' + id}>{id} · {current.providers[id].base_url}</option>)}
                  {Object.entries(services).map(([id, entry]) => <option key={id} value={id}>{entry.label}</option>)}
                </select>
              </label>
              {service && !service.base && <label className="grid gap-1.5">服务地址<Input maxLength={2048} onChange={event => setAddress(event.target.value)} placeholder="https://…" value={address} /></label>}
              {connection === 'custom' && (
                <label className="grid gap-1.5">
                  <span>协议</span>
                  <select className={selectClass} onChange={event => setProtocol(event.target.value)} value={protocol}>
                    <option value="openai">OpenAI Chat Completions</option>
                    <option value="responses">OpenAI Responses</option>
                    <option value="gemini">Gemini</option>
                    <option value="anthropic">Anthropic</option>
                  </select>
                </label>
              )}
              {!existing && !tts && (
                <label className="grid gap-1.5">
                  服务器凭据变量名
                  <Input autoComplete="off" maxLength={128} onChange={event => setReference(event.target.value.trim())} placeholder="ALIA_MODEL_…" value={reference} />
                  <span className="text-muted-foreground text-xs">请勿输入密钥。仅本机回环地址可留空。</span>
                </label>
              )}
              {Array.from(options, ([key, item]) => (
                <label className="flex gap-2 wrap-anywhere" key={key}>
                  <input aria-label={item.model} checked={selected.includes(key)} onChange={event => setChosen(event.target.checked ? [...selected, key] : selected.filter(id => id !== key))} type="checkbox" />
                  {item.model}{item.model !== item.revision && ' · ' + item.revision}{!item.confirmed && ' · 文字能力待验证'}
                </label>
              ))}
              {!tts && <label className="grid gap-1.5">{options.size ? '其他模型 ID（可选）' : '模型 ID'}<Input maxLength={256} onChange={event => setModel(event.target.value)} value={model} /></label>}
              {vector && <label className="grid gap-1.5">向量维度<Input max={16000} min={1} onChange={event => setDimensions(event.target.value)} type="number" value={dimensions} /></label>}
              <div className="flex flex-wrap gap-2">
                {!tts && !vector && <Button data-testid="autoflow-add" disabled={!valid || busy} onClick={() => add('enable')}>预览启用</Button>}
                <Button data-testid="autoflow-save" disabled={!valid || busy} onClick={() => add('save')} variant="outline">预览仅保存</Button>
              </div>
            </fieldset>
          </FramePanel>
        )}
        {review && (
          <Delta
            apply={() => {
              void run(async () => {
                const result = await apply.trigger({ body: { ...review.change, digest: review.preview.digest, approved_destinations: review.preview.destinations } });
                await refresh(result);
                reset();
                toastManager.add({ type: 'success', title: review.change.action === 'save' ? '已保存，当前对话不变' : '部署已更新' });
              });
            }}
            busy={busy}
            cancel={reset}
            review={review}
            verify={(id, offer) => {
              void run(async () => {
                const result = await verify.trigger({ body: { change: { ...review.change, digest: review.preview.digest }, id, combination: offer.combination, approval: offer.approval } });
                setReview(previous => previous && { ...previous, preview: result });
              });
            }}
          />
        )}
        {error && <FramePanel className="p-4 text-sm wrap-anywhere text-destructive-foreground" role="alert">{error}</FramePanel>}
      </FrameSection>
      <FrameSection title="已接入">
        <FramePanel className="divide-y text-sm">
          {!current.conversation && <p className="p-4">暂时无法对话。请接入并启用一个支持文字对话的模型。</p>}
          {Object.entries(current.profiles).map(([id, profile]) => {
            const active = enabled.includes(id);
            const preferred = current.autoflow?.preferred === id;
            return (
              <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-3" key={id}>
                <div className="min-w-0 wrap-anywhere">
                  <p>{profile.model} · {profile.provider}</p>
                  <p className="text-muted-foreground text-xs">{id} · {preferred ? '首选' : (active ? '已启用' : '未用于对话')}</p>
                </div>
                {profile.kind !== 'embedding' && (
                  <div className="flex flex-wrap gap-2">
                    {active && current.autoflow?.policies?.[id]?.require_evidence && (
                      <Button disabled={busy || !!review} onClick={() => inspect('enable', [id])} size="sm" variant="ghost">检查能力</Button>
                    )}
                    {active && !preferred && <Button disabled={busy || !!review} onClick={() => inspect('prefer', [id])} size="sm" variant="outline">设为首选</Button>}
                    <Button data-testid={(active ? 'disable-' : 'enable-') + id} disabled={busy || !!review} onClick={() => inspect(active ? 'disable' : 'enable', [id])} size="sm" variant="outline">{active ? '停用' : '启用'}</Button>
                  </div>
                )}
              </div>
            );
          })}
          {Object.entries(current.autoflow?.synthesis ?? {}).map(([id, url]) => <p className="p-4 wrap-anywhere" key={id}>{id} · {url} · 仅登记，未开启朗读</p>)}
        </FramePanel>
      </FrameSection>
    </>
  );
}
