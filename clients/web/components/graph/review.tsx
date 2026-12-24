import { useState } from 'react';

import { Button } from '@/components/ui/button';
import { Dialog, DialogDescription, DialogFooter, DialogHeader, DialogPanel, DialogPopup, DialogTitle } from '@/components/ui/dialog';
import type { Diagnostic, GraphDefinition, GraphWorkspace, Replacement } from '@/lib/api/generated';
import { boundary, diff, edgeText } from '@/lib/console/graph-editor';
import type { Draft } from '@/lib/console/graph-editor';

import styles from './graph.module.css';

const status: Partial<Record<string, string>> = { preserve: '可保留', convert: '需转换', loss: '将丢失', block: '必须阻断' };

export function Issues({ issues, locate }: { issues: Diagnostic[], locate: (issue: Diagnostic) => void }) {
  return issues.map(issue => (
    <button className={styles.issue} data-testid="graph-diagnostic" key={[issue.path, issue.port, issue.code, issue.actual].join('|')} onClick={() => locate(issue)} type="button">
      <code>{issue.code} · {issue.path} / {issue.port}</code>
      <span>期望 {issue.expected}，实际 {issue.actual}。{issue.fix}</span>
    </button>
  ));
}

interface ProposalProps {
  graph: GraphDefinition,
  proposal: Replacement,
  selected: string[],
  target: string,
  apply: (next: GraphDefinition) => void,
  cancel: () => void,
  locate: (issue: Diagnostic) => void
}

export function Proposal({ graph, proposal, selected, target, apply, cancel, locate }: ProposalProps) {
  const [agreed, setAgreed] = useState(false);
  const { impacts, diagnostics, mapping, graph: next } = proposal;
  const allowed = next && !diagnostics.length && !impacts.some(row => row.status === 'block');
  const cut = next ? graph.edges.filter(edge => mapping.some(e => e.id === edge.id)) : boundary(graph, selected);
  return (
    <Dialog open onOpenChange={open => { if (!open) cancel(); }}>
      <DialogPopup className="max-w-3xl" showCloseButton={false}>
        <DialogHeader>
          <DialogTitle>{target === 'answer' ? '仅替换回答分支' : (target === 'native' ? '替换为原生多模态模型' : '展开为复合子图')}</DialogTitle>
          <DialogDescription>{selected.length} 个选中节点 · 请核对边界、外发对象和下游影响。应用后可一次撤销。</DialogDescription>
        </DialogHeader>
        <DialogPanel className="space-y-4 text-[13px]">
          <table className={styles.compare}>
            <thead><tr><th>当前连线</th><th>替换后的连线</th></tr></thead>
            <tbody>{cut.map(edge => {
              const mapped = mapping.find(item => item.id === edge.id);
              return <tr key={edge.id}><td>{edgeText(edge)}</td><td>{mapped ? edgeText(mapped) : '没有对应端口'}</td></tr>;
            })}</tbody>
          </table>
          <table className={styles.compare}>
            <thead><tr><th>影响</th><th>判定</th><th>变化与限制</th></tr></thead>
            <tbody>{impacts.map(item => (
              <tr data-status={item.status} key={item.item}>
                <td>{item.item}</td><td>{status[item.status] ?? item.status}</td><td>{item.detail}</td>
              </tr>
            ))}</tbody>
          </table>
          <Issues issues={diagnostics} locate={issue => { cancel(); locate(issue); }} />
        </DialogPanel>
        <DialogFooter className="items-center">
          {allowed
            ? <label className={styles.check}>
              <input checked={agreed} data-testid="replace-confirm" onChange={event => setAgreed(event.target.checked)} type="checkbox" />
              <span>我确认以上转换、结果损失、下游影响和外发范围。</span>
            </label>
            : <strong className="text-destructive-foreground text-sm">当前选择无法安全替换</strong>}
          <Button data-testid="replace-cancel" onClick={cancel} variant="outline">取消</Button>
          <Button data-testid="replace-apply" disabled={!allowed || !agreed} onClick={() => { if (next && allowed && agreed) apply(next); }}>应用替换</Button>
        </DialogFooter>
      </DialogPopup>
    </Dialog>
  );
}

export function Changes({ before, after }: { before: Draft, after: Draft }) {
  const changes = diff(before, after);
  if (!changes.length) return <p>图与布局一致</p>;
  return <ul className={styles.changes}>{changes.map(change => <li key={change}>{change}</li>)}</ul>;
}

export function Plan({ workspace, draft, review }: { workspace: GraphWorkspace, draft: Draft, review?: GraphWorkspace }) {
  const plan = review?.plan;
  const current = plan?.mode === 'live' ? workspace.live : workspace.active;
  return (
    <div className={styles.plan}>
      <div>
        <h3>当前生效 · v{workspace.version}</h3>
        {[workspace.active, workspace.live].map(item => item && <div key={item.plan.mode}>
          <p>{item.plan.mode} · {item.plan.profile} · 预算 {item.plan.budget}</p>
          <code>{item.plan.digest}</code>
        </div>)}
      </div>
      <div>
        <h3>{plan ? '计划预览' : '本地草稿'} · {workspace.revision}</h3>
        {plan && <>
          <p>{plan.mode} · {plan.profile} · 预算 {plan.budget}</p>
          <code data-testid="graph-digest">{plan.digest}</code>
          <p>可申请 · {plan.scope.join('、') || '无'}</p>
          {Object.entries(plan.bindings ?? {}).map(([kind, binding]) => (
            <p key={kind}>{kind === 'native_text' ? '纯文字' : kind} · {binding.fixed ? '固定' : '自动'} · {binding.candidates.join('、')}
              {binding.preferred && ' · 首选 ' + binding.preferred}
            </p>
          ))}
          <details><summary>节点与执行步骤</summary>
            {Object.entries(plan.steps).map(([kind, path]) => <code key={kind}>{path} → {kind}</code>)}
          </details>
        </>}
        {current ? <Changes before={current} after={review ?? draft} /> : <p>新增 Live 入口</p>}
      </div>
    </div>
  );
}
