import type { Diagnostic, Edge, GraphDefinition, GraphWorkspace, Layout, Node, NodeSpec, PortSpec } from '@/lib/api/generated';

export type Draft = Pick<GraphWorkspace, 'graph' | 'layout'>;
export type Point = Layout['positions'][string];
export interface Terminal {
  node: string,
  port: PortSpec
}

export const PORT_KIND: Record<string, string> = { event: '事件', data: '数据', capability: '能力' };

export function portDetail(p: PortSpec) {
  return [p.direction === 'in' ? '输入' : '输出', PORT_KIND[p.kind], p.data_type, p.many ? '多线' : '单线', p.required ? '必接' : '可选'].join(' · ');
}

export interface History {
  current: Draft,
  past: Draft[],
  future: Draft[]
}

export function start(draft: Draft): History {
  return { current: { graph: draft.graph, layout: draft.layout }, past: [], future: [] };
}

export function revise(history: History, change: Draft | 'undo' | 'redo'): History {
  const { past, current, future } = history;
  if (change === 'undo') {
    const previous = past.at(-1);
    return previous
      ? { current: previous, past: past.slice(0, -1), future: [current, ...future] }
      : history;
  }
  if (change === 'redo') {
    return future.length
      ? { current: future[0], past: [...past, current], future: future.slice(1) }
      : history;
  }
  if (change === current) return history;
  return { current: change, past: [...past.slice(-79), current], future: [] };
}

export function blank(graph: GraphDefinition): Draft {
  return {
    graph,
    layout: { zoom: 1, positions: {}, notes: {}, collapsed: [] }
  };
}

export function nextId(graph: GraphDefinition, kind: string) {
  const used = new Set([...graph.nodes, ...graph.edges, ...graph.groups].map(item => item.id));
  let id = kind;
  for (let i = 2; used.has(id); i++) id = `${kind}_${i}`;
  return id;
}

/** Keep layout independent from graph identity. Remove only metadata for deleted entities. */
export function withGraph(draft: Draft, graph: GraphDefinition): Draft {
  const { layout } = draft;
  const valid = new Set([...graph.nodes, ...graph.groups].map(item => item.id));
  const keep = <T>(record: Record<string, T>) => Object.keys(record).reduce<Record<string, T>>((result, id) => {
    if (valid.has(id)) result[id] = record[id];
    return result;
  }, {});
  return {
    graph,
    layout: { ...layout, positions: keep(layout.positions), notes: keep(layout.notes), collapsed: layout.collapsed.filter(id => valid.has(id)) }
  };
}

export function removeNodes(draft: Draft, ids: string[]): Draft {
  const { graph } = draft;
  const removed = new Set(ids);
  // Prune emptied groups from the bottom up. Group order in the payload
  // is arbitrary and a partially wired draft can even contain cycles.
  let groups = graph.groups;
  let previous = -1;
  while (groups.length !== previous) {
    previous = groups.length;
    groups = groups.flatMap(group => {
      const members = group.members.filter(id => !removed.has(id));
      if (members.length) return [{ ...group, members }];
      removed.add(group.id);
      return [];
    });
  }
  return withGraph(draft, {
    ...graph,
    nodes: graph.nodes.filter(node => !removed.has(node.id)),
    edges: graph.edges.filter(edge => !removed.has(edge.from) && !removed.has(edge.to)),
    groups,
    entry: removed.has(graph.entry) ? '' : graph.entry,
    result: removed.has(graph.result) ? '' : graph.result
  });
}

/** Expand membership without recursing into a draft supplied by another editor. */
export function membersOf(graph: GraphDefinition, ids: string[]) {
  const groups = new Map(graph.groups.map(group => [group.id, group.members]));
  const visited = new Set(ids);
  for (const id of visited) groups.get(id)?.forEach(child => visited.add(child));
  return graph.nodes.flatMap(node => (visited.has(node.id) ? [node.id] : []));
}

/** Only sibling regions may be grouped. A partially selected existing
 * region must first be entered or explicitly ungrouped. */
export function groupSelection(graph: GraphDefinition, selected: string[], inside?: string) {
  if (selected.length < 2) return;
  const parent = graph.groups.find(g => g.id === inside);
  const nested = new Set(graph.groups.flatMap(g => g.members));
  const children = parent?.members ?? [...graph.nodes, ...graph.groups].flatMap(item => (nested.has(item.id) ? [] : [item.id]));
  const members = children.filter(child => {
    const leaves = membersOf(graph, [child]);
    return leaves.length && leaves.every(id => selected.includes(id));
  });
  if (members.length < 2 || membersOf(graph, members).length !== selected.length) return;
  const id = nextId(graph, 'group');
  const groups = graph.groups.map(g => (g === parent
    ? { ...g, members: [...g.members.filter(item => !members.includes(item)), id] }
    : g));
  return { ...graph, groups: [...groups, { id, members }] };
}

export function ungroup(draft: Draft, id: string) {
  const { graph } = draft;
  const members = graph.groups.find(g => g.id === id)?.members ?? [];
  const groups = graph.groups.flatMap(g => (g.id === id
    ? []
    : [{ ...g, members: g.members.flatMap(member => (member === id ? members : [member])) }]));
  return withGraph(draft, { ...graph, groups });
}

export function boundary(graph: GraphDefinition, ids: string[]) {
  const members = new Set(ids);
  return graph.edges.filter(edge => members.has(edge.from) !== members.has(edge.to));
}

export function connect(draft: Draft, first: Terminal, second: Terminal, reconnect?: string): Draft {
  if (first.port.direction === second.port.direction) return draft;
  const [source, destination] = first.port.direction === 'out' ? [first, second] : [second, first];
  const { graph } = draft;
  const link: Edge = {
    id: reconnect ?? nextId(graph, 'edge'),
    from: source.node, out: source.port.id, to: destination.node, input: destination.port.id
  };
  // Reconnection keeps the edge id and position in the ordered list. Extra edges
  // can be drafted, but only the server can validate cardinality and mode.
  const edges = reconnect ? graph.edges.map(edge => (edge.id === reconnect ? link : edge)) : [...graph.edges, link];
  return { ...draft, graph: { ...graph, edges } };
}

export const CARD_WIDTH = 182;
export const HEADER = 54;
export const PORT_ROW = 29;

export function nodeHeight(ports: PortSpec[]) {
  const inputs = ports.filter(p => p.direction === 'in').length;
  return HEADER + PORT_ROW * Math.max(inputs, ports.length - inputs) + 10;
}

/** Layer the diagram for display only. Invalid drafts (cycles, missing nodes)
 * must stay editable. No changes to node order, input order or the plan. */
export function arrange(graph: GraphDefinition, catalog: NodeSpec[]) {
  const columns = new Map<string, number>();
  const remaining = new Set(graph.nodes.map(node => node.id));
  for (let i = 0; remaining.size > 0; i++) {
    const roots = [...remaining].filter(id => !graph.edges.some(edge => edge.to === id && remaining.has(edge.from)));
    for (const id of roots.length ? roots : remaining) {
      columns.set(id, i);
      remaining.delete(id);
    }
  }
  const positions = new Map<string, Point>();
  const heights = new Map<number, number>();
  for (let i = 0, len = graph.nodes.length; i < len; i++) {
    const node = graph.nodes[i];
    const col = columns.get(node.id) ?? 0;
    const height = nodeHeight(catalog.find(spec => spec.kind === node.kind)?.ports ?? []);
    const y = heights.get(col) ?? 0;
    positions.set(node.id, { x: col * (CARD_WIDTH + 68), y });
    heights.set(col, y + height + 28);
  }
  for (const [id, position] of positions) {
    position.y -= ((heights.get(columns.get(id) ?? 0) ?? 0) - 28) / 2;
  }
  return positions;
}

export function move(draft: Draft, from: Map<string, Point>, selected: string[], delta: Point): Draft {
  const positions = { ...draft.layout.positions };
  for (let i = 0, len = selected.length; i < len; i++) {
    const id = selected[i];
    const orig = from.get(id);
    if (orig) positions[id] = { x: Math.round(orig.x + delta.x), y: Math.round(orig.y + delta.y) };
  }
  return { graph: draft.graph, layout: { ...draft.layout, positions } };
}

export function diagnosticNode(graph: GraphDefinition, issue: Diagnostic) {
  const parts = issue.path.split('/').reverse();
  const node = parts.find(id => graph.nodes.some(item => item.id === id));
  if (node) return node;
  const edge = graph.edges.find(item => parts.includes(item.id) || issue.port === item.id);
  return edge?.to ?? graph.groups.find(group => parts.includes(group.id))?.members[0];
}

export function edgeText(edge: Edge) {
  return `${edge.from}.${edge.out} → ${edge.to}.${edge.input}`;
}

function bindingDescription(value: NonNullable<Node['text_only']>) {
  if (value.profile) return '固定 ' + value.profile;
  return ['自动', value.preferred && '首选 ' + value.preferred, value.candidates?.join('、')].filter(Boolean).join(' · ');
}

/** A readable, field-level diff for published plans, revalidation and conflicts.
 * Only structural fields are shown. Private user content has no place here. */
export function diff(before: Draft, after: Draft) {
  const changes: string[] = [];
  const describe = ({ graph, layout }: Draft) => new Map<string, string>([
    ['入口', graph.entry], ['结果', graph.result], ['请求预算', String(graph.budget)], ['转换确认', graph.confirmed ? '是' : '否'],
    ...graph.nodes.map(node => [`节点 ${node.id}`, [
      node.kind, (node.profile || node.auto) && bindingDescription(node),
      node.text_only && '纯文字 ' + bindingDescription(node.text_only), ...node.scope
    ].filter(Boolean).join(' · ')] as const),
    ...graph.edges.map(edge => [`连线 ${edge.id}`, edgeText(edge)] as const),
    ...graph.groups.map(group => [`子图 ${group.id}`, group.members.join(' · ')] as const),
    ['缩放', String(layout.zoom)], ['折叠', layout.collapsed.join(' · ')]
  ]);
  const a = describe(before);
  const b = describe(after);
  for (const key of new Set([...a.keys(), ...b.keys()])) {
    if (a.get(key) !== b.get(key)) changes.push(`${key}\u{3000}${a.get(key) || '—'} → ${b.get(key) || '—'}`);
  }
  const compare = (key: 'positions' | 'notes', name: string) => {
    const left = before.layout[key];
    const right = after.layout[key];
    for (const id of new Set([...Object.keys(left), ...Object.keys(right)])) {
      if (JSON.stringify(left[id]) !== JSON.stringify(right[id])) changes.push(`${name}变更 · ${id}`);
    }
  };
  compare('positions', '位置');
  compare('notes', '注释');
  return changes;
}
