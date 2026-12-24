import { useEffect, useRef, useState } from 'react';

import { ApiError, describeApiError } from '@/lib/api-error';
import { aliaApiUrl } from '@/lib/api-url';
import { getGraphs, previewGraph, publishGraph, replaceGraph, saveGraph } from '@/lib/api/generated';
import type { GraphWorkspace, Replacement } from '@/lib/api/generated';
import { revise, start } from '@/lib/console/graph-editor';
import type { Draft } from '@/lib/console/graph-editor';
import { useMutation } from '@/lib/data';

interface Review {
  workspace: GraphWorkspace,
  rollback?: number
}

interface Suggestion {
  proposal: Replacement,
  selected: string[],
  target: string
}

function versions(workspace: GraphWorkspace) {
  return { expected_version: workspace.version, expected_revision: workspace.revision };
}

/** Keep the draft local across failures. A late PUT still advances our base
 * revision, but it must never replace an edit made while the request ran. */
export function useWorkspace(initial: GraphWorkspace) {
  const read = useMutation(getGraphs);
  const save = useMutation(saveGraph);
  const previewRequest = useMutation(previewGraph);
  const commit = useMutation(publishGraph);
  const replace = useMutation(replaceGraph);
  const [base, setBase] = useState(initial);
  const [history, setHistory] = useState(() => start(initial));
  const [saved, setSaved] = useState(history.current);
  const [busy, setBusy] = useState('');
  const [message, setMessage] = useState('已载入草稿');
  const [error, setError] = useState('');
  const [conflict, setConflict] = useState<GraphWorkspace>();
  const [review, setReview] = useState<Review>();
  const [suggestion, setSuggestion] = useState<Suggestion>();
  const generationRef = useRef(0);
  const draft = history.current;
  const dirty = draft !== saved;
  const locked = busy === '发布';
  const preview = review?.workspace;

  useEffect(() => {
    if (!dirty) return;
    const controller = new AbortController();
    window.addEventListener('beforeunload', event => event.preventDefault(), { signal: controller.signal });
    return () => controller.abort();
  }, [dirty]);

  function edit(change: Draft | 'undo' | 'redo') {
    if (locked) return;
    generationRef.current++;
    setReview(undefined);
    setSuggestion(undefined);
    setMessage('');
    setError('');
    setHistory(value => revise(value, change));
  }

  function adopt(workspace: GraphWorkspace, keepLocal: boolean) {
    const fresh = start(workspace);
    setBase(workspace);
    setSaved(fresh.current);
    if (!keepLocal) setHistory(fresh);
    setConflict(undefined);
    setReview(undefined);
    setError('');
    setMessage(keepLocal ? '已保留本地内容。保存会覆盖共享草稿。' : '已重新载入');
    generationRef.current++;
  }

  async function perform(label: string, action: (current: () => boolean) => Promise<void>) {
    if (busy || conflict) return;
    setBusy(label);
    setError('');
    setMessage('');
    const requested = generationRef.current;
    const current = () => requested === generationRef.current;
    try {
      await action(current);
    } catch (error_) {
      if (error_ instanceof ApiError && error_.status === 409) {
        setReview(undefined);
        setError('活动版本或共享草稿已变化。本地编辑已保留，请核对差异。');
        try {
          setConflict(await read.trigger({ cache: 'no-store' }));
        } catch {
          setError('版本已变化，暂时无法读取差异。请恢复连接后重试。');
        }
      } else if (current()) {
        setError(describeApiError(error_, aliaApiUrl));
        if (label === '发布') setReview(undefined);
      }
    } finally {
      setBusy('');
    }
  }

  function check(validate: boolean, rollback?: number) {
    setReview(undefined);
    return perform(validate ? '预览' : '保存', async (current) => {
      let workspace = base;
      if (dirty && rollback === undefined) {
        workspace = await save.trigger({ body: { ...versions(base), ...draft } });
        setBase(workspace);
        setSaved(draft);
      }
      if (!current()) return;
      if (!validate) {
        setMessage('草稿已保存');
        return;
      }
      const data = await previewRequest.trigger({ body: { ...versions(workspace), rollback_version: rollback } });
      if (current()) {
        setReview({ workspace: data, rollback });
        setMessage(data.preview_digest && data.plan ? '预览通过' : '请查看诊断');
      }
    });
  }

  function publish() {
    const digest = preview?.preview_digest;
    if (!digest || dirty || !preview.plan) return;
    return perform('发布', async () => {
      const data = await commit.trigger({ body: {
        ...versions(base), preview_digest: digest, rollback_version: review?.rollback
      } });
      adopt(data, false);
      setMessage(`已发布 v${data.version}`);
    });
  }

  function propose(selected: string[], target: string) {
    return perform('分析替换', async (current) => {
      // Review a copy. Confirmation is required again in the dialog before
      // any converted graph is actually installed in the editor.
      const graph = target === 'composite' ? { ...draft.graph, confirmed: true } : draft.graph;
      const data = await replace.trigger({ body: { expected_version: base.version, graph, selected, target } });
      if (current()) setSuggestion({ proposal: data, selected, target });
    });
  }

  return {
    base, dirty, busy, locked, error, conflict, review, suggestion, draft, edit, adopt, check, publish, propose,
    canUndo: history.past.length > 0, canRedo: history.future.length > 0,
    dismissReview() { setReview(undefined); setMessage(''); },
    dismissSuggestion: () => setSuggestion(undefined),
    status: busy ? `${busy}中…` : (message || (dirty ? '有未保存的改动' : '草稿已保存'))
  };
}
