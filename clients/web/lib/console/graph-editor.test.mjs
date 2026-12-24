import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  arrange, blank, boundary, connect, diagnosticNode, diff, groupSelection, membersOf, move, nextId, portDetail, removeNodes, revise, start, ungroup, withGraph
} from './graph-editor.ts';

function example() {
  return {
    graph: {
      nodes: ['inlet', 'first', 'second', 'outlet'].map(id => ({ id, kind: id, scope: [] })),
      entry: 'inlet', result: 'outlet', budget: 3, confirmed: true,
      edges: [
        { id: 'a', from: 'inlet', out: 'a', to: 'first', input: 'a' },
        { id: 'b', from: 'first', out: 'b', to: 'second', input: 'b' },
        { id: 'c', from: 'second', out: 'c', to: 'outlet', input: 'c' }
      ],
      groups: [{ id: 'region', members: ['first', 'second'] }]
    },
    layout: {
      positions: { first: { x: 12, y: 91 }, inlet: { x: -10, y: -5 } },
      notes: { first: 'converter', outlet: 'result' }, collapsed: ['region'], zoom: 1.25
    }
  };
}

test('replacement is one undoable edit with the original boundary references and the full layout', () => {
  const initial = example();
  const original = structuredClone(initial);
  const history = start({ ...initial, revision: 8, active: {}, history: [] });
  assert.deepEqual(history.current, initial, 'a save must not echo workspace or preview metadata');
  const { graph } = initial;
  const cut = boundary(graph, graph.groups[0].members);
  assert.deepEqual(cut.map(edge => edge.id), ['a', 'c']);
  const proposal = withGraph(initial, {
    ...graph, groups: [], confirmed: false,
    nodes: [graph.nodes[0], { id: 'replacement', kind: 'joined', scope: [] }, graph.nodes[3]],
    edges: [{ ...cut[0], to: 'replacement' }, { ...cut[1], from: 'replacement' }]
  });
  assert.deepEqual(initial, original, 'examining or cancelling a proposal must not mutate the source draft');
  const modified = revise(history, proposal);
  assert.deepEqual(modified.current.layout, {
    positions: { inlet: { x: -10, y: -5 } }, notes: { outlet: 'result' }, collapsed: [], zoom: 1.25
  });
  const restored = revise(modified, 'undo');
  assert.deepEqual(restored.current, original);
  assert.deepEqual(revise(restored, 'redo').current, proposal);
  const branch = revise(restored, removeNodes(initial, ['first']));
  assert.equal(revise(branch, 'redo'), branch);
});

test('port picking works in either direction and reconnecting changes only the chosen edge', () => {
  const draft = example();
  const source = { node: 'inlet', port: { direction: 'out', id: 'out' } };
  const destination = { node: 'outlet', port: { direction: 'in', id: 'in' } };
  assert.equal(connect(draft, source, source), draft);
  const linked = connect(draft, destination, source);
  assert.deepEqual(linked, connect(draft, source, destination));
  assert.deepEqual(linked.graph.edges.at(-1), { id: 'edge', from: 'inlet', out: 'out', to: 'outlet', input: 'in' });
  const changed = connect(draft, destination, source, 'b');
  assert.deepEqual(changed.graph.edges, [draft.graph.edges[0], { ...linked.graph.edges.at(-1), id: 'b' }, draft.graph.edges[2]]);
  assert.equal(changed.layout, draft.layout);
  assert.equal(nextId(linked.graph, 'edge'), 'edge_2');
  assert.equal(nextId(linked.graph, 'region'), 'region_2');
  assert.equal(nextId(linked.graph, 'first'), 'first_2');
  assert.equal(portDetail({ ...source.port, kind: 'event', data_type: 'signal', required: true, many: false }), '输出 · 事件 · signal · 单线 · 必接');
  assert.equal(portDetail({ ...destination.port, kind: 'capability', data_type: 'request', required: false, many: true }), '输入 · 能力 · request · 多线 · 可选');
});

test('layout and group movement preserve graph identity and order, including invalid drafts', () => {
  const draft = example();
  const graph = structuredClone(draft.graph);
  const positions = arrange(graph, []);
  assert.ok(positions.get('outlet').x > positions.get('first').x);
  const moved = move(draft, positions, ['first', 'second'], { x: -99, y: 440 });
  assert.equal(moved.graph, draft.graph);
  assert.deepEqual(moved.graph, graph);
  assert.equal(moved.layout.positions.first.x, positions.get('first').x - 99);
  assert.equal(moved.layout.positions.second.y, positions.get('second').y + 440);
  assert.deepEqual(moved.layout.positions.inlet, draft.layout.positions.inlet);
  assert.deepEqual(draft, example());
  assert.deepEqual(blank(graph).layout, { positions: {}, notes: {}, collapsed: [], zoom: 1 });
  graph.edges.push({ id: 'd', from: 'outlet', to: 'inlet', out: 'x', input: 'y' });
  assert.equal(arrange(graph, []).size, graph.nodes.length);
  graph.edges[0].from = 'missing';
  assert.equal(arrange(graph, []).size, graph.nodes.length);
});

test('removal cleans all dangling endpoints and metadata, and diagnostics resolve node, edge and group paths', () => {
  const draft = example();
  const { graph } = draft;
  assert.equal(diagnosticNode(graph, { path: 'root/region/second', port: 'c' }), 'second');
  assert.equal(diagnosticNode(graph, { path: 'region' }), 'first');
  assert.equal(diagnosticNode(graph, { path: 'b' }), 'second');
  assert.equal(diagnosticNode(graph, { path: 'graph', port: 'budget' }), undefined);
  const empty = removeNodes(draft, graph.nodes.map(node => node.id));
  assert.deepEqual(empty.graph, { ...graph, nodes: [], edges: [], groups: [], entry: '', result: '' });
  assert.deepEqual(empty.layout, { collapsed: [], notes: {}, positions: {}, zoom: 1.25 });
});

test('conflict review covers deployment, scope, wiring, confirmation and layout without printing private notes', () => {
  const before = example();
  const after = example();
  assert.deepEqual(diff(before, after), []);
  after.graph.nodes[1].profile = 'another_model';
  after.graph.nodes[2].scope = ['memory'];
  after.graph.edges[2].input = 'changed';
  after.graph.confirmed = false;
  after.graph.budget = 8;
  after.layout.notes.first = 'testmarker';
  after.layout.zoom = 0.75;
  const changes = diff(before, after).join('\n');
  for (const label of ['another_model', 'memory', 'outlet.changed', '转换确认', '请求预算', '注释变更', '缩放']) {
    assert.ok(changes.includes(label), label);
  }
  assert.equal(changes.includes('testmarker'), false);
  assert.equal(changes.includes('converter'), false);
});

test('nested groups preserve boundary edges and cannot partially overlap an existing group', () => {
  const draft = example();
  const { graph } = draft;
  assert.equal(groupSelection(graph, ['inlet', 'first']), undefined);
  const next = groupSelection(graph, ['first', 'second', 'outlet']);
  assert.equal(next.edges, graph.edges);
  assert.deepEqual(membersOf(next, ['group']), ['first', 'second', 'outlet']);
  const nested = { ...draft, graph: next };
  assert.deepEqual(ungroup(nested, 'region').graph.groups, [{ id: 'group', members: ['outlet', 'first', 'second'] }]);
  assert.deepEqual(removeNodes(nested, ['first', 'second', 'outlet']).graph.groups, []);
  const inside = groupSelection(graph, ['first', 'second'], 'region');
  assert.deepEqual(membersOf(inside, ['region']), ['first', 'second']);
  inside.groups[1].members.push('region');
  assert.deepEqual(membersOf(inside, ['region']), ['first', 'second'], 'an invalid recursive draft must remain inspectable');
});

test('P5-07 branch selection and P5-08 partial restoration reveal only changed bindings', () => {
  const draft = example();
  const node = draft.graph.nodes[1];
  node.auto = true;
  node.preferred = 'B';
  node.candidates = ['A', 'B'];
  const split = structuredClone(draft);
  split.graph.nodes[1].text_only = { profile: 'A' };
  const changes = diff(draft, split);
  assert.equal(changes.length, 1);
  assert.ok(changes[0].includes('纯文字 固定 A'));
  const restored = structuredClone(split);
  restored.graph.nodes[1].text_only = { profile: null };
  const history = revise(start(split), restored);
  assert.ok(diff(split, restored)[0].includes('纯文字 自动'));
  assert.deepEqual(revise(history, 'undo').current, split);
  assert.deepEqual(restored.graph.edges, draft.graph.edges);
  assert.deepEqual(restored.layout, draft.layout);
  assert.equal(restored.graph.nodes[1].preferred, 'B');
});
