'use client';

import { ActivityIcon, CircleCheckIcon, HistoryIcon, SaveIcon, ScanLineIcon, WorkflowIcon } from 'lucide-react';
import Link from 'next/link';
import { useEffect, useRef, useState } from 'react';

import { EmptyState } from '@/components/alia/steps';
import { GraphReplay, GraphReplayPanel } from '@/components/graph-replay';
import { RequestError } from '@/components/request-error';
import { Button } from '@/components/ui/button';
import { Skeleton } from '@/components/ui/skeleton';
import { getGraphs } from '@/lib/api/generated';
import type { Diagnostic, GraphDefinition, GraphWorkspace, NodeSpec } from '@/lib/api/generated';
import { useSession } from '@/lib/auth/session';
import { blank, diagnosticNode, edgeText, groupSelection, membersOf, nextId, removeNodes, withGraph } from '@/lib/console/graph-editor';
import type { Draft } from '@/lib/console/graph-editor';
import { useMutation } from '@/lib/data';
import { mockEnabled } from '@/lib/mock';

import { GraphCanvas } from './canvas';
import styles from './graph.module.css';
import { Inspector, Library } from './inspector';
import { Changes, Issues, Plan, Proposal } from './review';
import { useGraphReplay } from './use-graph-replay';
import { useWorkspace } from './use-workspace';

const modes: Record<string, string> = { native: '原生多模态', composite: '复合处理', spoken: '文字回复与合成', live: 'Live 视听' };

function defaults(graph: GraphDefinition, workspace: GraphWorkspace) {
  const first = graph.nodes.find(node => workspace.catalog.find(spec => spec.kind === node.kind)?.accepts_profile);
  const region = graph.groups.find(group => first && group.members.includes(first.id));
  if (region) return membersOf(graph, region.members);
  return first ? [first.id] : graph.nodes.flatMap(node => (node.profile ? [node.id] : []));
}

function Editor({ initial }: { initial: GraphWorkspace }) {
  const session = useWorkspace(initial);
  const playback = useGraphReplay();
  const { base, draft, busy, locked, conflict, review, suggestion } = session;
  const { graph, layout } = draft;
  const [selection, setSelection] = useState(() => defaults(graph, base));
  const [inside, setInside] = useState<string>();
  const [highlight, setHighlight] = useState<string>();
  const [panel, setPanel] = useState('diagnostics');
  const [view, setView] = useState(0);
  const rootRef = useRef<HTMLElement>(null);
  const focusRef = useRef(0);
  useEffect(() => () => cancelAnimationFrame(focusRef.current), []);
  const selected = selection.filter(id => graph.nodes.some(node => node.id === id));
  const grouped = groupSelection(graph, selected, inside);
  const requiredTranscript = graph.edges.some(edge => selected.includes(edge.from) && !selected.includes(edge.to)
    && edge.input === 'transcript' && graph.nodes.some(n => n.id === edge.to && n.kind === 'journal'));
  const available = !busy && !conflict;
  const shown = review?.workspace ?? (session.dirty ? undefined : base);
  const issues = shown?.diagnostics ?? [];
  const rollback = review?.rollback;
  const publishable = available && review?.workspace.preview_digest && review.workspace.plan && !session.dirty;

  function focus(id?: string, parameter?: string) {
    cancelAnimationFrame(focusRef.current);
    const origin = document.activeElement;
    focusRef.current = requestAnimationFrame(() => {
      const page = rootRef.current;
      if (!page) return;
      // The user may have moved into the inspector since this edit. A
      // removed node instead leaves focus on the body and needs restoring.
      if (document.activeElement !== origin && document.activeElement !== document.body) return;
      const node = id && page.querySelector<HTMLElement>(`[data-node="${CSS.escape(id)}"]`);
      const field = parameter && page.querySelector<HTMLElement>(`[data-testid="graph-${CSS.escape(parameter)}"]`);
      (node || field || page.querySelector<HTMLElement>('[data-testid="graph-canvas"]'))?.focus();
    });
  }

  function load(next: Draft) {
    session.edit({ graph: next.graph, layout: next.layout });
    setSelection(defaults(next.graph, base));
    setInside(undefined);
    setView(value => value + 1);
    setHighlight(undefined);
    setPanel('diagnostics');
  }

  function open(value: string) {
    switch (value) {
      case 'blank':
        load(blank({ nodes: [], edges: [], groups: [], entry: '', result: '', confirmed: false, budget: base.templates.native.budget }));
        break;
      case 'active': load(base.active); break;
      case 'current-live': if (base.live) load(base.live); break;
      default: if (Object.hasOwn(base.templates, value)) load(blank(base.templates[value]));
    }
    focus();
  }

  function edit(next: Draft | 'undo' | 'redo') {
    setHighlight(undefined);
    if (typeof next === 'string') {
      setInside(undefined);
      setSelection([]);
      setView(value => value + 1);
      focus();
    }
    session.edit(next);
  }

  function add(spec: NodeSpec) {
    const id = nextId(graph, spec.kind);
    const node = { id, kind: spec.kind, scope: [], profile: null, auto: spec.accepts_profile };
    const sample = Object.values(base.templates).some(template => template.nodes.some(item => item.kind === spec.kind && item.id === template.entry));
    const result = base.templates.native.nodes.find(item => item.id === base.templates.native.result);
    const groups = graph.groups.map(group => (group.id === inside ? { ...group, members: [...group.members, id] } : group));
    edit({ layout, graph: {
      ...graph, groups, nodes: [...graph.nodes, node], confirmed: false,
      entry: graph.entry || (sample ? id : ''), result: graph.result || (result?.kind === spec.kind ? id : '')
    } });
    setSelection([id]);
    focus(id);
  }

  function remove() {
    if (requiredTranscript || !selected.length) return;
    edit(removeNodes(draft, selected));
    setInside(undefined);
    setSelection([]);
    focus();
  }

  function group() {
    if (grouped) edit({ layout, graph: grouped });
  }

  function enter(id?: string) {
    setInside(id);
    setSelection(id ? membersOf(graph, [id]) : []);
    focus();
  }

  function locate(issue: Diagnostic) {
    const id = diagnosticNode(graph, issue);
    const groupId = graph.groups.find(g => id && g.members.includes(id))?.id;
    setInside(groupId);
    setView(value => value + 1);
    setSelection(id ? [id] : []);
    setHighlight(id);
    focus(id, issue.port);
  }

  function shortcuts(event: React.KeyboardEvent) {
    if (locked || suggestion || event.defaultPrevented || event.target instanceof HTMLInputElement || event.target instanceof HTMLSelectElement) return;
    const key = event.key.toLowerCase();
    if ((event.ctrlKey || event.metaKey) && (key === 'z' || key === 'y')) {
      event.preventDefault();
      edit(key === 'y' || event.shiftKey ? 'redo' : 'undo');
    } else if ((key === 'delete' || key === 'backspace') && selected.length && (event.target as HTMLElement).closest('[data-testid=graph-canvas]')) {
      event.preventDefault();
      remove();
    }
  }

  return (
    <main className={styles.root} data-testid="graph-workbench" onKeyDown={shortcuts} ref={rootRef}>
      <div className={styles.title}>
        <h1><WorkflowIcon size={22} />接线工作台</h1>
        <small>生效 v{base.version} · 草稿 r{base.revision}</small>
        <span aria-live="polite" data-testid="graph-status">{session.status}</span>
        <Link className="ms-auto" href="/conversations">打开对话 ↗</Link>
      </div>
      <div className={styles.actions}>
        <select aria-label="打开图或新建" data-testid="graph-template" disabled={locked} onChange={event => open(event.target.value)} value="">
          <option disabled value="">打开图或新建</option>
          <option value="active">生效中 · {modes[base.active.plan.mode]}</option>
          {base.live && <option value="current-live">生效中 · Live 视听</option>}
          <option value="blank">空白新建</option>
          <optgroup label="从样例开始">
            {Object.keys(base.templates).map(key => <option key={key} value={key}>{modes[key] ?? key}</option>)}
          </optgroup>
        </select>
        <select
          aria-label="回退到已发布版本"
          data-testid="graph-rollback"
          disabled={!available || session.dirty || !base.history.length}
          onChange={event => {
            setPanel('diagnostics');
            void session.check(true, Number(event.target.value));
          }}
          title={session.dirty ? '先保存本地编辑' : '回退前会重新预览'}
          value={rollback ?? ''}
        >
          <option disabled value="">版本回退</option>
          {base.history.map(item => <option key={item.version} value={item.version}>v{item.version} · {modes[item.plan.mode]} · {item.plan.profile}</option>)}
        </select>
        <Button className="ms-auto" data-testid="graph-save" disabled={!available || !session.dirty} onClick={() => { void session.check(false); }} variant="outline"><SaveIcon />保存草稿</Button>
        <Button data-testid="graph-preview" disabled={!available} onClick={() => { setPanel('diagnostics'); void session.check(true); }} title="自动保存后校验，不调用模型" variant="outline"><ScanLineIcon />预览</Button>
        <Button data-testid="graph-publish" disabled={!publishable} onClick={() => { void session.publish(); }}>{rollback === undefined ? '发布' : `回退至 v${rollback} 并发布`}</Button>
      </div>
      {session.error && <p className={styles.error} role="alert">{session.error}</p>}
      {conflict && <section className={styles.conflict} data-testid="graph-conflict">
        <h2>服务器 v{conflict.version} · r{conflict.revision} 与本地编辑的差异</h2>
        <Changes before={conflict} after={draft} />
        <p>按轮部署 · {base.active.plan.profile} → {conflict.active.plan.profile}</p>
        <p>实时部署 · {base.live?.plan.profile ?? '—'} → {conflict.live?.plan.profile ?? '—'}</p>
        <div className="flex flex-wrap gap-2">
          <Button onClick={() => session.adopt(conflict, true)} size="sm">保留本地，按新版本编辑</Button>
          <Button onClick={() => { session.adopt(conflict, false); setInside(undefined); setSelection([]); setView(value => value + 1); }} size="sm" variant="outline">放弃本地并载入服务器草稿</Button>
        </div>
      </section>}
      {rollback !== undefined && <section className={styles.conflict}>
        <h2>正在预览回退至 v{rollback} 的计划。画布仍显示当前草稿，发布后将用历史图替换它。</h2>
        <Button onClick={() => session.dismissReview()} size="sm" variant="outline">取消回退</Button>
      </section>}
      <div className={styles.workspace} inert={locked}>
        <Library add={add} catalog={base.catalog} />
        <GraphCanvas
          canGroup={Boolean(grouped)}
          canRedo={session.canRedo}
          canUndo={session.canUndo}
          catalog={base.catalog}
          draft={draft}
          edit={edit}
          enter={enter}
          group={group}
          highlight={highlight}
          inside={inside}
          key={`${view}/${inside ?? ''}`}
          remove={remove}
          select={setSelection}
          selected={selected}
        />
        <Inspector
          busy={!available}
          canSimplify={Boolean(rollback === undefined && shown?.can_simplify)}
          draft={draft}
          edit={edit}
          enter={enter}
          inside={inside}
          propose={target => { void session.propose(selected, target); }}
          replay={playback.replay.data}
          requiredTranscript={requiredTranscript}
          select={setSelection}
          selected={selected}
          workspace={base}
        />
      </div>
      <div className={styles.bottom}>
        <div className={styles.tabs}>
          <Button aria-pressed={panel === 'diagnostics'} onClick={() => setPanel('diagnostics')} size="sm" variant={panel === 'diagnostics' ? 'secondary' : 'ghost'}><CircleCheckIcon />诊断与计划 · {issues.length}</Button>
          <Button aria-pressed={panel === 'replay'} data-testid="graph-replay" onClick={() => setPanel('replay')} size="sm" variant={panel === 'replay' ? 'secondary' : 'ghost'}><ActivityIcon />运行时间线</Button>
          <small className="ms-auto">拖动或依次选择两个端口接线，Esc 取消，Shift 多选</small>
        </div>
        {panel === 'replay'
          ? <GraphReplayPanel state={playback} />
          : <>
            <Issues issues={issues} locate={locate} />
            {!review && <p className={styles.help}>预览会先保存共享草稿，再检查连线和部署。预览不会调用模型。</p>}
            {review?.workspace.preview_digest && <p className={styles.help}><HistoryIcon size={14} />发布只影响新轮次。在途轮次保留原计划，撤权即时生效。</p>}
            <Plan draft={draft} review={review?.workspace} workspace={base} />
            <section aria-label="连线清单" className={styles.connections}>
              <h3>连线 · {graph.edges.length}</h3>
              {graph.edges.map(edge => (
                <div key={edge.id}>
                  <code>{edgeText(edge)}</code>
                  <Button
                    aria-label={`断开 ${edgeText(edge)}`}
                    data-disconnect={edge.id}
                    disabled={locked}
                    onClick={() => { edit({ layout, graph: { ...graph, edges: graph.edges.filter(item => item !== edge) } }); focus(edge.to); }}
                    size="xs"
                    variant="outline"
                  >断开</Button>
                </div>
              ))}
            </section>
          </>}
      </div>
      {suggestion && <Proposal
        {...suggestion}
        apply={next => load(withGraph(draft, next))}
        cancel={session.dismissSuggestion}
        graph={graph}
        locate={locate}
      />}
    </main>
  );
}

function LoadEditor() {
  const { trigger, data, error, isMutating } = useMutation(getGraphs);
  function retry() {
    void trigger({ cache: 'no-store' }).catch(() => null);
  }
  useEffect(() => {
    const controller = new AbortController();
    void trigger({ cache: 'no-store', signal: controller.signal }).catch(() => null);
    return () => controller.abort();
  }, [trigger]);
  if (error) return <RequestError error={error} onRetry={retry} retrying={isMutating} title="无法读取接线工作台" />;
  return data ? <Editor initial={data} /> : <Skeleton className="h-72" />;
}

export function GraphWorkbench() {
  const session = useSession();
  if (mockEnabled) return <EmptyState compact title="接线工作台需要连接真实服务" />;
  if (!session) return null;
  if (session.user.role !== 'admin') {
    return (
      <section className="grid min-w-0 gap-4">
        <h1 className="font-semibold text-xl">运行时间线</h1>
        <p className="text-muted-foreground text-sm">可查看你自己发起的轮次。仅管理员可编辑与发布接线。</p>
        <GraphReplay />
      </section>
    );
  }
  return <LoadEditor key={session.user.id} />;
}
