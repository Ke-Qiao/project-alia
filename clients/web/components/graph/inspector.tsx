import { ArrowDownRightIcon, ArrowUpRightIcon, PlusIcon, SearchIcon, UngroupIcon } from 'lucide-react';
import { useState } from 'react';

import { Button } from '@/components/ui/button';
import type { GraphWorkspace, NodeSpec } from '@/lib/api/generated';
import { firstWhere, indexBy } from '@/lib/collections';
import { boundary, edgeText, membersOf, portDetail, ungroup } from '@/lib/console/graph-editor';
import type { Draft } from '@/lib/console/graph-editor';

import styles from './graph.module.css';

export function Library({ catalog, add }: { catalog: NodeSpec[], add: (spec: NodeSpec) => void }) {
  const [term, setTerm] = useState('');
  const filtered = catalog.filter(node => [node.label, node.kind, ...node.ports.map(port => port.data_type)]
    .some(value => value.toLowerCase().includes(term.toLowerCase().trim())));
  return (
    <aside aria-label="节点库" className={styles.library}>
      <h2>节点库 <small>{catalog.length}</small></h2>
      <label className={styles.search}>
        <SearchIcon size={15} />
        <input aria-label="搜索节点" onChange={event => setTerm(event.target.value)} placeholder="搜索节点" type="search" value={term} />
      </label>
      <div className={styles.catalog}>
        {filtered.map(spec => (
          <button aria-label={`添加${spec.label}`} data-add={spec.kind} key={spec.kind} onClick={() => add(spec)} title={spec.kind} type="button">
            {spec.label}<PlusIcon size={14} />
          </button>
        ))}
        {!filtered.length && <small>未找到节点</small>}
      </div>
    </aside>
  );
}

interface InspectorProps {
  draft: Draft,
  workspace: GraphWorkspace,
  selected: string[],
  edit: (draft: Draft) => void,
  select: (ids: string[]) => void,
  inside?: string,
  enter: (id?: string) => void,
  propose: (target: string) => void,
  busy: boolean
}

const scopeLabels: Partial<Record<string, string>> = { tools: '工具', skills: '技能', memory: '记忆检索' };

export function Inspector({ draft, workspace, selected, edit, select, inside, enter, propose, busy }: InspectorProps) {
  const { graph, layout } = draft;
  const { nodes } = graph;
  const current = selected.length === 1 ? firstWhere(nodes, node => node.id === selected[0]) : undefined;
  const specs = indexBy(workspace.catalog, item => item.kind);
  const spec = current && specs.get(current.kind);
  const conversions = workspace.templates.composite.nodes.filter(n => !workspace.templates.native.nodes.some(other => other.kind === n.kind));
  const composite = nodes.some(node => conversions.some(n => n.kind === node.kind));
  const scope = firstWhere(nodes, node => Boolean(specs.get(node.kind)?.scope_options.length))?.scope ?? [];
  const patch = (change: Partial<typeof graph>) => edit({ layout, graph: { ...graph, ...change } });
  const update = (change: Partial<typeof nodes[number]>) => patch({
    nodes: nodes.map(node => (node === current ? { ...node, ...change } : node)),
    confirmed: false
  });
  const cut = boundary(graph, selected);
  return (
    <aside aria-label="检查器" className={styles.inspector}>
      <section>
        <h2>{selected.length ? (spec?.label ?? `已选 ${selected.length} 个节点`) : '图参数'}</h2>
        {current && <small className="font-mono">{current.id}</small>}
        {current && spec?.accepts_profile && (
          <label><span>模型部署</span>
            <select data-profile={current.id} onChange={event => update({ profile: event.target.value || null })} value={current.profile ?? ''}>
              <option value="">跟随对话部署</option>
              {workspace.profiles.map(id => <option key={id} value={id}>{id}</option>)}
            </select>
          </label>
        )}
        {current && !spec?.accepts_profile && current.profile && <p>部署 · {current.profile}</p>}
        {current && spec && spec.scope_options.length > 0 && (
          <fieldset>
            <legend>可申请范围</legend>
            {spec.scope_options.map(item => (
              <label className={styles.check} key={item}>
                <input
                  checked={current.scope.includes(item)}
                  onChange={event => update({
                    scope: event.target.checked ? [...current.scope, item] : current.scope.filter(value => value !== item)
                  })}
                  type="checkbox"
                />
                {scopeLabels[item] ?? item}
              </label>
            ))}
            <small>留空即不申请。宿主仍需核对当轮授权与审批。</small>
          </fieldset>
        )}
        <label className={styles.inline}><span>请求预算</span>
          <input data-testid="graph-budget" min={0} onChange={event => patch({ budget: Number(event.target.value) })} step={1} type="number" value={graph.budget} />
        </label>
        {composite && <label className={styles.check}>
          <input checked={graph.confirmed} data-testid="graph-confirmed" onChange={event => patch({ confirmed: event.target.checked })} type="checkbox" />
          <span>我同意将原件发送至所选部署做描述或转写，再发送派生文字做归纳。转换会丢失音色、画面细节和时序信息。</span>
        </label>}
        <div className={styles.pair}>
          {(['entry', 'result'] as const).map(field => (
            <label key={field}>{field === 'entry' ? '入口' : '结果'}
              <select data-testid={`graph-${field}`} onChange={event => patch({ [field]: event.target.value })} value={graph[field]}>
                <option value="">未选</option>
                {nodes.map(node => <option key={node.id} value={node.id}>{node.id}</option>)}
              </select>
            </label>
          ))}
        </div>
        {current && <label><span>注释</span>
          <input
            maxLength={96}
            onChange={event => edit({
              graph, layout: { ...layout, notes: { ...layout.notes, [current.id]: event.target.value } }
            })}
            placeholder="请勿填写正文或凭据"
            type="text"
            value={layout.notes[current.id] ?? ''}
          />
        </label>}
        <small>可申请 · {scope.length ? scope.map(s => scopeLabels[s] ?? s).join('、') : '无'}</small>
        <div className={styles.pair}>
          <Button data-testid="replace-native" disabled={busy || !selected.length} onClick={() => propose('native')} size="sm" variant="outline">换为原生</Button>
          <Button data-testid="replace-composite" disabled={busy || !selected.length} onClick={() => propose('composite')} size="sm" variant="outline">拆为复合</Button>
        </div>
      </section>
      {graph.groups.length > 0 && <section>
        <h3>子图</h3>
        {graph.groups.map(group => {
          const folded = layout.collapsed.includes(group.id);
          const members = membersOf(graph, group.members);
          return (
            <div key={group.id}>
              <button className={styles.subgraph} onClick={() => { if (inside && inside !== group.id) enter(); select(members); }} type="button">{group.id} · 选中 {members.length} 项</button>
              <div className="flex flex-wrap items-center gap-1">
                <Button onClick={() => enter(inside === group.id ? undefined : group.id)} size="xs" variant="outline">{inside === group.id ? '退出' : '进入'}</Button>
                <Button
                  disabled={Boolean(inside)}
                  onClick={() => edit({
                    graph, layout: { ...layout, collapsed: folded ? layout.collapsed.filter(id => id !== group.id) : [...layout.collapsed, group.id] }
                  })}
                  size="xs"
                  variant="ghost"
                >{folded ? '展开' : '折叠'}</Button>
                <Button
                  aria-label={`解散子图 ${group.id}`}
                  onClick={() => {
                    if (inside === group.id) enter();
                    edit(ungroup(draft, group.id));
                  }}
                  size="icon-xs"
                  title="解组"
                  variant="ghost"
                ><UngroupIcon /></Button>
              </div>
            </div>
          );
        })}
      </section>}
      {spec && <section>
        <h3>端口与限制</h3>
        {spec.ports.map(port => (
          <div className={styles.portDetail} data-kind={port.kind} key={`${port.direction}.${port.id}`}>
            <b>{port.direction === 'in' ? <ArrowDownRightIcon size={14} /> : <ArrowUpRightIcon size={14} />}{port.id}</b>
            <small>{portDetail(port)}</small>
            <p>{port.limits}</p>
          </div>
        ))}
      </section>}
      {cut.length > 0 && <section>
        <h3>边界连线 · {cut.length}</h3>
        {cut.map(edge => <small className="font-mono" key={edge.id}>{edgeText(edge)}</small>)}
      </section>}
    </aside>
  );
}
