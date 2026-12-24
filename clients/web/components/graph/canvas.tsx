import {
  ArrowLeftIcon, BoxSelectIcon, CheckIcon, GroupIcon, HandIcon, MaximizeIcon,
  MinusIcon, PlusIcon, Redo2Icon, Trash2Icon, Undo2Icon, XIcon
} from 'lucide-react';
import { useEffect, useRef, useState } from 'react';

import { Button } from '@/components/ui/button';
import type { Edge, NodeSpec } from '@/lib/api/generated';
import { firstWhere } from '@/lib/collections';
import {
  arrange, boundary, CARD_WIDTH, connect, HEADER, membersOf, move, nodeHeight, portDetail, PORT_KIND, PORT_ROW
} from '@/lib/console/graph-editor';
import type { Draft, Point, Terminal } from '@/lib/console/graph-editor';

import styles from './graph.module.css';

interface Card {
  id: string,
  label: string,
  members: string[],
  origin: Point,
  inputs: Terminal[],
  outputs: Terminal[],
  height: number
}

interface Drag {
  start: Point,
  delta: Point,
  mode: 'move' | 'pan' | 'box' | 'wire',
  ids: string[],
  terminal?: Terminal
}

interface Wire {
  terminal: Terminal,
  edge?: string,
  origin?: HTMLElement
}

const zero = { x: 0, y: 0 };

function path(a: Point, b: Point) {
  const handle = Math.max(32, Math.abs(a.x - b.x) * 0.47);
  return `M ${a.x} ${a.y} C ${a.x + handle} ${a.y} ${b.x - handle} ${b.y} ${b.x} ${b.y}`;
}

function anchor(card: Card, node: string, port: string, output: boolean) {
  const row = (output ? card.outputs : card.inputs).findIndex(t => t.node === node && t.port.id === port);
  if (row < 0) return;
  return { x: card.origin.x + (output ? CARD_WIDTH : 0), y: card.origin.y + HEADER + PORT_ROW * (row + 0.5) };
}

function cardsFor({ graph, layout }: Draft, catalog: NodeSpec[], positions: Map<string, Point>, inside?: string) {
  const cards: Card[] = [];
  const group = inside && membersOf(graph, [inside]);
  const collapsed = layout.collapsed.map(id => ({ id, members: membersOf(graph, [id]) }));
  collapsed.sort((a, b) => b.members.length - a.members.length);
  const seen = new Set<string>();
  for (let i = 0, len = graph.nodes.length; i < len; i++) {
    const node = graph.nodes[i];
    if (group && !group.includes(node.id)) continue;
    const folded = !group && collapsed.find(g => g.members.includes(node.id));
    const id = folded ? folded.id : node.id;
    if (seen.has(id)) continue;
    seen.add(id);
    const members = folded ? folded.members : [id];
    const edges = folded && boundary(graph, members);
    const terminals = members.flatMap((member) => {
      const item = graph.nodes.find(n => n.id === member);
      const ports = catalog.find(n => n.kind === item?.kind)?.ports ?? [];
      const visible = ports.filter(p => !edges || edges.some(e => (p.direction === 'in'
        ? e.to === member && e.input === p.id
        : e.from === member && e.out === p.id)));
      return visible.map(port => ({ node: member, port }));
    });
    cards.push({
      id, members, label: folded ? `子图 · ${id}` : (catalog.find(spec => spec.kind === node.kind)?.label ?? node.kind),
      origin: positions.get(node.id) ?? zero, height: nodeHeight(terminals.map(t => t.port)),
      inputs: terminals.filter(t => t.port.direction === 'in'),
      outputs: terminals.filter(t => t.port.direction === 'out')
    });
  }
  return cards;
}

function frame(cards: Card[], size: Point) {
  const left = Math.min(...cards.map(c => c.origin.x));
  const right = Math.max(...cards.map(c => c.origin.x + CARD_WIDTH));
  const top = Math.min(...cards.map(c => c.origin.y));
  const bottom = Math.max(...cards.map(c => c.origin.y + c.height));
  const fit = cards.length ? Math.min((size.x - 40) / (right - left), (size.y - 42) / (bottom - top), 1) : 1;
  return {
    center: cards.length ? { x: (left + right) / 2, y: (top + bottom) / 2 } : zero,
    fit: Math.max(0.05, fit)
  };
}

interface CanvasProps {
  draft: Draft,
  catalog: NodeSpec[],
  selected: string[],
  select: (ids: string[]) => void,
  edit: (change: Draft | 'undo' | 'redo') => void,
  canUndo: boolean,
  canRedo: boolean,
  remove: () => void,
  group: () => void,
  canGroup: boolean,
  inside?: string,
  enter: (group?: string) => void,
  highlight?: string
}

export function GraphCanvas({
  draft, catalog, selected, select, edit, canUndo, canRedo, remove, group, canGroup, inside, enter, highlight = ''
}: CanvasProps) {
  const { graph, layout } = draft;
  const viewportRef = useRef<HTMLDivElement>(null);
  const ignoreClickRef = useRef(false);
  const [size, setSize] = useState(zero);
  const [pan, setPan] = useState(zero);
  const [panMode, setPanMode] = useState(false);
  const [drag, setDrag] = useState<Drag>();
  const [wire, setWire] = useState<Wire>();
  const [hint, setHint] = useState('');
  const [edgeId, setEdgeId] = useState('');
  const activeEdge = firstWhere(graph.edges, e => e.id === edgeId);
  const positions = arrange(graph, catalog);
  Object.entries(layout.positions).forEach(([id, point]) => positions.set(id, point));
  const cards = cardsFor(draft, catalog, positions, inside);
  const { center, fit } = frame(cards, size);
  const scale = layout.zoom * fit;
  const horizontal = size.x / 2 + pan.x - center.x * scale;
  const vertical = size.y / 2 + pan.y - center.y * scale;
  const byNode = new Map<string, Card>();
  for (let i = 0, len = cards.length; i < len; i++) {
    const card = cards[i];
    card.members.forEach(id => byNode.set(id, card));
    if (drag?.mode === 'move' && card.members.some(id => drag.ids.includes(id))) {
      card.origin = { x: card.origin.x + drag.delta.x / scale, y: card.origin.y + drag.delta.y / scale };
    }
  }

  useEffect(() => {
    const element = viewportRef.current;
    if (!element) return;
    const observer = new ResizeObserver(([entry]) => {
      setSize({ x: entry.contentRect.width, y: entry.contentRect.height });
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  function zoom(factor: number) {
    if (factor === 0) setPan(zero);
    const value = factor === 0 ? 1 : Math.min(8, Math.max(0.05, Number((layout.zoom * factor).toFixed(3))));
    if (value !== layout.zoom) edit({ graph, layout: { ...layout, zoom: value } });
  }

  function cancel() {
    setDrag(undefined);
    setWire(undefined);
    setHint('');
    wire?.origin?.focus();
  }

  function complete(from: Wire, to: Terminal) {
    const next = connect(draft, from.terminal, to, from.edge);
    if (next === draft) {
      setHint('请选择方向相反的端口，或按 Esc 取消');
      return;
    }
    edit(next);
    cancel();
    setHint('已接线，预览时校验类型与限制');
  }

  function choosePort(t: Terminal, button: HTMLElement) {
    if (wire) {
      if (wire.origin === button) cancel();
      else complete(wire, t);
    } else {
      setWire({ terminal: t, origin: button });
      setHint('');
      select([t.node]);
    }
  }

  function begin(event: React.PointerEvent<HTMLElement>, mode: Drag['mode'], ids: string[] = [], terminal?: Terminal) {
    if (!event.isPrimary || event.button > 1) return;
    event.stopPropagation();
    ignoreClickRef.current = false;
    const box = viewportRef.current?.getBoundingClientRect();
    if (!box) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    const start = { x: event.clientX - box.left, y: event.clientY - box.top };
    setDrag({ start, delta: zero, mode, ids, terminal });
  }

  function pointer(event: React.PointerEvent, finish: boolean) {
    const box = viewportRef.current?.getBoundingClientRect();
    if (!drag || !box || !event.isPrimary) return;
    const x = event.clientX - box.left;
    const y = event.clientY - box.top;
    const delta = { x: x - drag.start.x, y: y - drag.start.y };
    if (!finish) {
      setDrag(value => value && { ...value, delta });
      return;
    }
    setDrag(undefined);
    if (Math.hypot(delta.x, delta.y) < 4) {
      if (drag.mode === 'box') { select([]); cancel(); }
      return;
    }
    ignoreClickRef.current = true;
    switch (drag.mode) {
      case 'move':
        select(drag.ids);
        edit(move(draft, positions, drag.ids, { x: delta.x / scale, y: delta.y / scale }));
        break;
      case 'pan':
        setPan(value => ({ x: value.x + delta.x, y: value.y + delta.y }));
        break;
      case 'box': {
        const included = cards.filter((card) => {
          const left = card.origin.x * scale + horizontal;
          const top = card.origin.y * scale + vertical;
          return left < Math.max(x, drag.start.x) && left + CARD_WIDTH * scale > Math.min(x, drag.start.x)
            && top < Math.max(y, drag.start.y) && top + card.height * scale > Math.min(y, drag.start.y);
        }).flatMap(c => c.members);
        select([...new Set([...drag.ids, ...included])]);
        break;
      }
      default: {
        const hit = document.elementFromPoint(event.clientX, event.clientY)?.closest<HTMLElement>('[data-port]');
        const card = hit && byNode.get(hit.dataset.owner ?? '');
        const target = card && [...card.inputs, ...card.outputs].find(t => t.node === hit.dataset.owner
          && t.port.id === hit.dataset.socket && t.port.direction === hit.dataset.direction);
        if (target && drag.terminal) complete({ terminal: drag.terminal }, target);
        else cancel();
        break;
      }
    }
  }

  function focusCard(event: React.FocusEvent, card: Card) {
    if (!event.target.matches(':focus-visible')) return;
    const x = horizontal + card.origin.x * scale;
    const y = vertical + card.origin.y * scale;
    if (x < 0 || y < 0 || x + CARD_WIDTH * scale > size.x || y + card.height * scale > size.y) {
      setPan({ x: (center.x - card.origin.x - CARD_WIDTH / 2) * scale, y: (center.y - card.origin.y - card.height / 2) * scale });
    }
  }

  function portButton(t: Terminal) {
    const { node, port } = t;
    const ref = `${node}.${port.id}`;
    const output = port.direction === 'out';
    const linked = graph.edges.some(edge => (output ? edge.from === node && edge.out === port.id : edge.to === node && edge.input === port.id));
    const pending = wire?.terminal.node === node && wire.terminal.port === port;
    return (
      <button
        aria-label={`${ref} · ${portDetail(port)} · ${linked ? '已连接' : '未连接'}`}
        aria-pressed={pending}
        className={styles.port}
        data-direction={port.direction}
        data-kind={port.kind}
        data-owner={node}
        data-port={ref}
        data-socket={port.id}
        key={ref}
        onClick={event => { if (!event.detail || !ignoreClickRef.current) choosePort(t, event.currentTarget); }}
        onPointerDown={event => begin(event, 'wire', [], t)}
        style={{ height: PORT_ROW }}
        title={`${portDetail(port)}\n${port.limits}`}
        type="button"
      >
        <i data-linked={linked} /><span>{port.id}</span>
      </button>
    );
  }

  function cable(edge: Edge) {
    const source = byNode.get(edge.from);
    const target = byNode.get(edge.to);
    if (!source || !target || (source === target && edge.from !== edge.to)) return null;
    const start = anchor(source, edge.from, edge.out, true);
    const end = anchor(target, edge.to, edge.input, false);
    if (!start || !end) return null;
    const kind = source.outputs.find(t => t.node === edge.from && t.port.id === edge.out)?.port.kind;
    const d = path(start, end);
    return (
      <g data-active={edge.id === edgeId} data-edge={edge.id} data-kind={kind} key={edge.id}>
        <path d={d} />
        <path className={styles.hit} d={d} onPointerDown={event => { event.stopPropagation(); setEdgeId(edge.id); }} />
      </g>
    );
  }

  function reconnect(edge: Edge, changeInput: boolean, origin: HTMLElement) {
    const node = changeInput ? edge.from : edge.to;
    const card = byNode.get(node);
    const terminal = card && (changeInput ? card.outputs : card.inputs).find(t => t.node === node && t.port.id === (changeInput ? edge.out : edge.input));
    if (terminal) {
      setWire({ terminal, edge: edge.id, origin });
      setHint('');
      viewportRef.current?.focus();
    }
  }

  return (
    <section
      className={styles.middle}
      onKeyDown={event => {
        if (event.key === 'Escape') { event.stopPropagation(); cancel(); }
      }}
    >
      <div className={styles.toolbar}>
        {inside && <Button onClick={() => enter()} size="sm" variant="outline"><ArrowLeftIcon />退出子图</Button>}
        <Button aria-label="框选" aria-pressed={!panMode} onClick={() => setPanMode(false)} size="icon-sm" title="拖动空白处框选" variant={panMode ? 'ghost' : 'secondary'}><BoxSelectIcon /></Button>
        <Button aria-label="平移" aria-pressed={panMode} onClick={() => setPanMode(true)} size="icon-sm" title="平移 · 也可按住 Alt 拖动" variant={panMode ? 'secondary' : 'ghost'}><HandIcon /></Button>
        <Button aria-label="撤销" data-testid="graph-undo" disabled={!canUndo} onClick={() => edit('undo')} size="icon-sm" title="撤销" variant="ghost"><Undo2Icon /></Button>
        <Button aria-label="重做" data-testid="graph-redo" disabled={!canRedo} onClick={() => edit('redo')} size="icon-sm" title="重做" variant="ghost"><Redo2Icon /></Button>
        <Button aria-label="编组" data-testid="graph-group" disabled={!canGroup} onClick={group} size="icon-sm" title="编组" variant="ghost"><GroupIcon /></Button>
        <Button aria-label="删除选中节点" data-testid="graph-delete" disabled={!selected.length} onClick={remove} size="icon-sm" title="删除选中节点" variant="ghost"><Trash2Icon /></Button>
        <Button aria-label="缩小" className="ms-auto" onClick={() => zoom(0.8)} size="icon-sm" variant="ghost"><MinusIcon /></Button>
        <span className="font-mono text-xs">{Math.round(scale * 100)}%</span>
        <Button aria-label="放大" onClick={() => zoom(1.25)} size="icon-sm" variant="ghost"><PlusIcon /></Button>
        <Button aria-label="适应画布" data-testid="graph-fit" onClick={() => zoom(0)} size="icon-sm" title="适应画布" variant="ghost"><MaximizeIcon /></Button>
      </div>
      <div
        aria-label="接线画布"
        className={styles.viewport}
        data-mode={panMode ? 'pan' : 'select'}
        data-testid="graph-canvas"
        onPointerCancel={cancel}
        onPointerDown={event => begin(event, panMode || event.altKey || event.button === 1 ? 'pan' : 'box', event.shiftKey ? selected : [])}
        onPointerMove={event => pointer(event, false)}
        onPointerUp={event => pointer(event, true)}
        ref={viewportRef}
        role="region"
        tabIndex={-1}
      >
        {!cards.length && <p className={styles.empty}>搜索并添加节点，或从上方打开一张样例图</p>}
        <div
          className={styles.layer}
          style={{
            transform: `translate(${horizontal + (drag?.mode === 'pan' ? drag.delta.x : 0)}px, ${vertical + (drag?.mode === 'pan' ? drag.delta.y : 0)}px) scale(${scale})`
          }}
        >
          <svg aria-hidden className={styles.cables}>
            {graph.edges.map(cable)}
            {drag?.mode === 'wire' && <path
              className={styles.rubber}
              d={path(
                { x: (drag.start.x - horizontal) / scale, y: (drag.start.y - vertical) / scale },
                { x: (drag.start.x + drag.delta.x - horizontal) / scale, y: (drag.start.y + drag.delta.y - vertical) / scale }
              )}
            />}
          </svg>
          {cards.map(card => {
            const active = card.members.every(id => selected.includes(id));
            const member = graph.groups.find(g => g.members.includes(card.id));
            return (
              <div
                className={styles.node}
                data-active={active}
                data-issue={card.members.includes(highlight)}
                key={card.id}
                onFocus={event => focusCard(event, card)}
                style={{ width: CARD_WIDTH, height: card.height, left: card.origin.x, top: card.origin.y }}
              >
                <button
                  aria-pressed={active}
                  className={styles.handle}
                  data-node={card.id}
                  onClick={event => {
                    if (event.detail && ignoreClickRef.current) return;
                    if (event.shiftKey || event.ctrlKey || event.metaKey) {
                      select(active ? selected.filter(id => !card.members.includes(id)) : [...new Set([...selected, ...card.members])]);
                    } else select(card.members);
                  }}
                  onDoubleClick={() => {
                    if (layout.collapsed.includes(card.id)) enter(card.id);
                    else if (member) enter(member.id);
                  }}
                  onKeyDown={event => {
                    if (!event.key.startsWith('Arrow')) return;
                    event.preventDefault();
                    edit(move(draft, positions, card.members, {
                      x: event.key === 'ArrowLeft' ? -12 : (event.key === 'ArrowRight' ? 12 : 0),
                      y: event.key === 'ArrowUp' ? -12 : (event.key === 'ArrowDown' ? 12 : 0)
                    }));
                  }}
                  onPointerDown={event => begin(event, 'move', active ? selected : card.members)}
                  style={{ height: HEADER }}
                  title={layout.notes[card.id] || card.id}
                  type="button"
                >
                  <strong>{card.label}</strong>
                  {active && <CheckIcon size={16} />}
                  <small>{member && `${member.id}/`}{card.id}</small>
                </button>
                <div className={styles.sockets}>
                  <div>{card.inputs.map(portButton)}</div>
                  <div>{card.outputs.map(portButton)}</div>
                </div>
              </div>
            );
          })}
        </div>
        {drag?.mode === 'box' && <div
          className={styles.marquee}
          style={{
            left: drag.start.x + Math.min(drag.delta.x, 0), top: drag.start.y + Math.min(drag.delta.y, 0),
            width: Math.abs(drag.delta.x), height: Math.abs(drag.delta.y)
          }}
        />}
      </div>
      <div className={styles.legend} role="status">
        {wire
          ? <><span>{hint || `${wire.terminal.node}.${wire.terminal.port.id} · 请选择${wire.terminal.port.direction === 'in' ? '输出' : '输入'}端口`}</span><Button onClick={cancel} size="sm" variant="ghost"><XIcon />取消连线</Button></>
          : Object.entries(PORT_KIND).map(([kind, text]) => <span data-kind={kind} key={kind}><i />{text}</span>)}
        {!wire && <span className="ms-auto">{hint || `选中 ${selected.length} / ${graph.nodes.length}`}</span>}
      </div>
      <div className={styles.links}>
        <label className="sr-only" htmlFor="graph-links">连线</label>
        <select id="graph-links" onChange={event => setEdgeId(event.target.value)} value={activeEdge?.id ?? ''}>
          <option value="">连线 · {graph.edges.length}</option>
          {graph.edges.map(edge => <option key={edge.id} value={edge.id}>{edge.from}.{edge.out} → {edge.to}.{edge.input}</option>)}
        </select>
        {activeEdge && <>
          <Button onClick={event => reconnect(activeEdge, false, event.currentTarget)} size="sm" variant="ghost">改起点</Button>
          <Button onClick={event => reconnect(activeEdge, true, event.currentTarget)} size="sm" variant="ghost">改终点</Button>
          <Button onClick={() => { cancel(); edit({ layout, graph: { ...graph, edges: graph.edges.filter(edge => edge.id !== edgeId) } }); }} size="sm" variant="outline">断开</Button>
        </>}
      </div>
    </section>
  );
}
