'use client';

import { useState } from 'react';

import { Button } from '@/components/ui/button';
import { useGraphReplay } from '@/components/graph/use-graph-replay';
import type { GraphReplay as Replay } from '@/lib/api/generated';
import { firstWhere } from '@/lib/collections';

const phases = new Map(Object.entries({
  admitted: '准入', requested: '申请', declared: '声明', proposed: '提议', dispatched: '已派发', waiting: '等待',
  completed: '完成', read_completed: '读取完成', committed: '已写入对话', pending_approval: '待批准', approved: '已批准',
  interrupted: '中断', cancelled: '已取消', failed: '失败', timeout: '超时', rejected: '拒绝', skipped: '跳过', model: '模型请求',
  synthesis: '发起合成', delivered: '已交付', submitted: '已提交播放', reused: '复用回执', rate_limited: '超出限额',
  tool_proposal: '提出工具申请', invalid_batch: '无效批次', not_submitted: '未提交', cache: '缓存命中',
  clarification: '请求澄清', dialogue_notice: '会话通知', journal_consumed: '日记已接收转写',
  fixed: '固定部署', preferred: '用户首选', continuity: '沿用同类请求', published_order: '已发布顺序',
  cost: '费用优先', latency: '延迟优先'
}));
const term = (value: string) => phases.get(value) ?? '未知';

export function SelectionDetail({ replay, selection = replay.selection }: { replay: Replay, selection?: Replay['selection'] }) {
  if (!selection) return <small>该轮没有选模记录。</small>;
  const step = firstWhere(replay.events, e => e.phase === 'model' && e.path === replay.graph.steps[selection.node]);
  return (
    <p className="break-all" data-testid="replay-selection">
      v{replay.version} · {selection.node === 'native_text' ? '纯文字' : selection.node} · {selection.selected}
      {step?.model && step.model !== selection.selected ? ' / ' + step.model : ''}
      {' · '}{term(selection.reason)} · 重选 {selection.retries} 次
    </p>
  );
}

function Timeline({ replay }: { replay: Replay }) {
  const [index, setIndex] = useState(0);
  const { events, graph } = replay;
  if (events.length === 0) return <p>本轮缺少执行证据。</p>;
  const step = Math.min(index, events.length - 1);
  const current = events[step];
  const visited = new Set(events.slice(0, step + 1).flatMap(e => e.edges));
  return (
    <div className="grid gap-3" data-testid="replay-timeline">
      <div className="flex flex-wrap gap-x-5 gap-y-1 text-muted-foreground">
        <span>版本 {replay.version} · {graph.mode}</span>
        <span title={replay.generation}>模型代次 {replay.generation.slice(0, 8)}</span>
        <span title={graph.digest}>计划 {graph.digest.slice(0, 12)}</span>
        <span>模型请求 {replay.model_requests ?? '未知'}</span>
        <span>工具派发 {replay.dispatched ?? '未知'} · 完成 {replay.completed ?? '未知'}</span>
        <span>已提交 / 已播放（帧） {replay.submitted_frames ?? '未知'} / {replay.presented_frames ?? '未知'}</span>
      </div>
      <SelectionDetail replay={replay} />
      {replay.conversion_selections.map(selection => <SelectionDetail key={selection.node} replay={replay} selection={selection} />)}
      <div className="flex flex-wrap gap-2" aria-label="当轮接线">
        {graph.edges.map(edge => (
          <span
            className={`rounded-md border px-2 py-1 font-mono text-xs break-all ${current.edges.includes(edge.id) ? 'border-primary bg-primary text-primary-foreground' : (visited.has(edge.id) ? 'bg-muted' : 'text-muted-foreground')}`}
            key={edge.id}
          >
            {current.edges.includes(edge.id) ? '▶ ' : (visited.has(edge.id) ? '✓ ' : '· ')}
            {edge.from}.{edge.out} → {edge.to}.{edge.input}
          </span>
        ))}
      </div>
      <div className="flex items-center gap-2">
        <Button disabled={!step} onClick={() => setIndex(step - 1)} size="sm" variant="outline">上一步</Button>
        <input aria-label="回放进度" className="min-w-0 flex-1 accent-primary" max={events.length - 1} min={0} onChange={e => setIndex(e.target.valueAsNumber)} type="range" value={step} />
        <span>{step + 1} / {events.length}</span>
        <Button disabled={step === events.length - 1} onClick={() => setIndex(step + 1)} size="sm" variant="outline">下一步</Button>
      </div>
      <div aria-live="polite" className="flex flex-wrap items-center gap-x-4 gap-y-2 rounded-md bg-muted p-3">
        <strong>{current.path ?? '未知节点'} · {term(current.phase)}</strong>
        {current.reason && <span>{term(current.reason)}</span>}
        {current.deployment_id && <span>{current.deployment_id} · {current.model}</span>}
        {current.source_ordinal != null && <span>第 {current.source_ordinal + 1} 个部件</span>}
        <span>耗时 {current.elapsed_ms == null ? '未知' : `${current.elapsed_ms} ms`}</span>
        <span>输入 / 输出词元 {current.input_tokens ?? '未知'} / {current.output_tokens ?? '未知'}</span>
      </div>
      <ol className="max-h-44 overflow-auto">
        {events.map((e, i) => (
          <li key={e.sequence}>
            <button aria-current={i === step ? 'step' : undefined} className="w-full rounded p-1.5 text-left hover:bg-muted aria-current:font-semibold" onClick={() => setIndex(i)} type="button">
              {new Date(e.at).toLocaleTimeString()} · {term(e.phase)} · {e.path ?? '未知节点'}
            </button>
          </li>
        ))}
      </ol>
    </div>
  );
}

export function GraphReplayPanel({ state }: { state: ReturnType<typeof useGraphReplay> }) {
  const { turns, row, replay, setTurn } = state;
  return (
    <section aria-label="只读回放" className="grid gap-3 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <strong>我的最近轮次</strong>
        <select aria-label="选择回放轮次" className="max-w-full rounded-md border bg-background p-1.5" onChange={e => setTurn(e.target.value)} value={row?.turn_id ?? ''}>
          {turns.data?.map(item => <option key={item.turn_id} value={item.turn_id}>{new Date(item.at).toLocaleString()} · v{item.version} · {item.turn_id.slice(0, 8)}</option>)}
        </select>
        <Button onClick={() => { void turns.mutate(); void replay.mutate(); }} size="sm" variant="ghost">刷新记录</Button>
      </div>
      {turns.error || replay.error
        ? <p role="alert">无法读取这条记录。请检查访问权限或刷新记录。</p>
        : (row && replay.data
          ? <Timeline key={row.turn_id} replay={replay.data} />
          : <p>{turns.isLoading || replay.isLoading ? '正在读取记录…' : '尚无接线记录。发起一次对话后刷新。'}</p>)}
    </section>
  );
}

export function GraphReplay() {
  const state = useGraphReplay();
  return <GraphReplayPanel state={state} />;
}
