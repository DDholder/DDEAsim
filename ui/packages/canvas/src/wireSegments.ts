import { distancePointToSegment, type WorldPortInfo } from './geometry.js';
import { routeOrthogonalWire } from './routing.js';
import { getConnectionId } from './model.js';
import type { CanvasCommand } from './history.js';
import type { ConnectionDecl, ConnectionEndpoint, Point, SchematicDocument } from './types.js';

export interface WireSegment {
  key: string;
  path: Point[];
  wireId?: string;
}

/** 只在断线编辑期间保留原接点，防止自动布线把刚断开的两侧又连起来。 */
export interface WireGraph {
  netId: string;
  pins: { key: string; point: Point }[];
  ground?: Point;
  segments: WireSegment[];
  removed: string[];
}

export const pointKey = (p: Point) => `${p.x},${p.y}`;
const ends = (s: WireSegment) => [s.path[0], s.path[s.path.length - 1]];

/** 拐角不分段。只使用本网络的端子和实际接点，不把其它网的交叉线当成连接。 */
export function wireGraph(netId: string, pins: WireGraph['pins'], paths: { id?: string; path: Point[] }[],
  junctions: Point[], ground?: Point): WireGraph {
  const stops = new Map([...pins.map(p => p.point), ...junctions].map(p => [pointKey(p), p]));
  const segments: WireSegment[] = [];
  for (const { id, path } of paths) {
    let part = [path[0]];
    const push = () => {
      if (part.length > 1) segments.push({ key: '', path: part, wireId: id });
      part = [part[part.length - 1]];
    };
    for (let i = 1; i < path.length; i++) {
      const a = path[i - 1], b = path[i];
      const distance = (p: Point) => Math.hypot(p.x - a.x, p.y - a.y);
      const inside = [...stops.values()].filter(p => pointKey(p) !== pointKey(a) && pointKey(p) !== pointKey(b) &&
        distancePointToSegment(p, a, b) < 1e-6).sort((p, q) => distance(p) - distance(q));
      for (const p of [...inside, b]) {
        if (pointKey(part[part.length - 1]) === pointKey(p)) continue;
        part.push(p);
        if (stops.has(pointKey(p))) push();
      }
    }
    push();
  }
  // 横排走线和竖直引脚可能由两个绘图路径组成，在非结点的拐角合成一条线。
  for (let i = 0; i < segments.length; i++) {
    const a = segments[i];
    if (a.wireId) continue;
    for (const p of ends(a)) {
      const key = pointKey(p);
      if (stops.has(key)) continue;
      const j = segments.findIndex((s, n) => n > i && !s.wireId && ends(s).some(q => pointKey(q) === key));
      if (j < 0) continue;
      const b = segments.splice(j, 1)[0];
      if (a.path[0] === p) a.path.reverse();
      if (pointKey(b.path[0]) !== key) b.path.reverse();
      a.path.push(...b.path.slice(1));
      i--;
      break;
    }
  }
  segments.forEach((s, i) => {
    s.key = s.wireId && !segments.some(other => other !== s && other.wireId === s.wireId)
      ? s.wireId : `segment:${netId}:${i}`;
  });
  return { netId, pins, ground, segments, removed: [] };
}

/** 断线后移动器件时，只调整对应端子的引线，接点及断开的拓扑不跟随坐标变化。 */
export function graphLayout(graph: WireGraph, ports: Map<string, WorldPortInfo>) {
  const moved = new Map<string, WorldPortInfo>();
  for (const pin of graph.pins) {
    const port = ports.get(pin.key);
    if (port && pointKey(pin.point) !== pointKey(port.position)) moved.set(pointKey(pin.point), port);
  }
  const position = (point: Point) => moved.get(pointKey(point))?.position ?? point;
  const layout = (segment: WireSegment) => {
    const [a, b] = ends(segment);
    const start = moved.get(pointKey(a)), end = moved.get(pointKey(b));
    if (!start && !end) return segment.path;
    return routeOrthogonalWire({ start: position(a), end: position(b), startSide: start?.side, endSide: end?.side });
  };
  return { position, layout };
}

/** 从剩余线段计算实际的连通分量；接地符号只属于仍与它相连的那一侧。 */
export function splitGraph(graph: WireGraph) {
  const adjacent = new Map<string, Set<string>>();
  const at = (p: Point) => {
    const k = pointKey(p);
    if (!adjacent.has(k)) adjacent.set(k, new Set());
    return adjacent.get(k)!;
  };
  const remaining = graph.segments.filter(s => !graph.removed.includes(s.key));
  for (const s of graph.segments) {
    const [a, b] = ends(s);
    const left = at(a), right = at(b);
    if (graph.removed.includes(s.key)) continue;
    left.add(pointKey(b));
    right.add(pointKey(a));
  }
  for (const p of graph.pins) at(p.point);
  const groups = new Map<string, string>();
  let n = 0;
  const visit = (key: string, name: string) => {
    const queue = new Set([key]);
    for (const k of queue) {
      groups.set(k, name);
      for (const next of adjacent.get(k) ?? []) queue.add(next);
    }
  };
  if (graph.ground) visit(pointKey(graph.ground), '0');
  else if (graph.netId === '0') {
    const ground = graph.pins.find(p => p.key.endsWith('.gnd'));
    if (ground) visit(pointKey(ground.point), '0');
  }
  for (const key of adjacent.keys()) {
    if (!groups.has(key)) visit(key, groups.size ? `断开:${graph.netId}:${++n}` : graph.netId);
  }
  const group = (p: Point) => groups.get(pointKey(p))!;
  const terminals = new Map(graph.pins.map(p => [p.key, group(p.point)]));
  const gaps = graph.removed.map(key => graph.segments.find(s => s.key === key)!).map(s => {
    const [a, b] = ends(s);
    return { key: s.key, a, b, left: group(a), right: group(b) };
  });
  return { remaining, group, terminals, gaps };
}

export function editSegment(graph: WireGraph, key: string, reconnect = false): CanvasCommand {
  let before: SchematicDocument;
  return {
    label: reconnect ? '接回电气线段' : '断开电气线段', category: 'model',
    apply(doc) {
      before = doc;
      const view = { ...doc.view! };
      const others = (view.openNets ?? []).filter(g => g.netId !== graph.netId);
      const current = view.openNets?.find(g => g.netId === graph.netId) ?? graph;
      if (current.removed.includes(key) !== reconnect) return doc;
      const removed = reconnect ? current.removed.filter(k => k !== key) : [...current.removed, key];
      if (removed.length) others.push({ ...graph, removed });
      if (others.length) view.openNets = others;
      else delete view.openNets;
      return { ...doc, view };
    },
    revert: () => before,
  };
}

const pinKey = (ep: ConnectionEndpoint) => `term:${ep.componentId ?? ep.instanceId}.${ep.portId}`;

export function reconnectSegment(graphs: WireGraph[], from: ConnectionEndpoint, to: ConnectionEndpoint) {
  for (const graph of graphs) {
    const { terminals, gaps } = splitGraph(graph);
    const a = terminals.get(pinKey(from)), b = terminals.get(pinKey(to));
    const gap = gaps.find(g => (g.left === a && g.right === b) || (g.right === a && g.left === b));
    if (gap) return editSegment(graph, gap.key, true);
  }
}

/** 断口接到新器件时，将两侧落实为不同节点。不能让旧节点名或跨断口的旧连接把新器件旁路掉。 */
export function rewireOpenNets(doc: SchematicDocument, wire: ConnectionDecl): SchematicDocument {
  const view = doc.view;
  if (!view?.openNets?.length || ![wire.from, wire.to].every(p => p.portId === 'p' || p.portId === 'n')) return doc;
  // 只读测量不串入支路，接入任意一侧都不能消除已有断口。
  if ([wire.from, wire.to].some(ep => doc.components?.some(c =>
    c.id === (ep.componentId ?? ep.instanceId) && c.type === 'MeasurementProbe'))) return doc;
  const originals = { ...view.splitNodes };
  const nodes = new Set(doc.components?.flatMap(c => [c.p, c.n, c.gnd]).filter(Boolean));
  const changes = new Map<string, string>();
  const removed = new Set<ConnectionDecl>();
  const rerouted = new Map<ConnectionDecl, ConnectionDecl>();
  const openNets = view.openNets.filter(graph => {
    const { terminals, remaining } = splitGraph(graph);
    if (!terminals.has(pinKey(wire.from)) && !terminals.has(pinKey(wire.to))) return true;
    const named = doc.components?.some(c => (['p','n'] as const).some(pin =>
      c[pin] === graph.netId && terminals.has(`term:${c.id}.${pin}`)));
    const supply = doc.components?.find(c => c.type === 'Voltage' && c.p === graph.netId);
    const keep = supply && terminals.get(`term:${supply.id}.p`);
    const names = new Map<string, string>([[keep ?? graph.netId, graph.netId]]);
    let next = 1;
    for (const [pin, group] of terminals) {
      if (!named) break;
      if (!names.has(group)) {
        let name: string;
        do name = `node_${next++}`; while (nodes.has(name));
        names.set(group, name);
        nodes.add(name);
        originals[name] = originals[graph.netId] ?? graph.netId;
      }
      changes.set(pin, names.get(group)!);
    }
    const endpoints = (doc.connections ?? []).flatMap(c => [c.from, c.to]);
    for (const [index, c] of (doc.connections ?? []).entries()) {
      const a = terminals.get(pinKey(c.from)), b = terminals.get(pinKey(c.to));
      if (!a || !b || a === b) continue;
      // T 接线保存的是母线的代表端子。若该端被切走，支路仍须接在保留的那半边。
      const id = getConnectionId(c, index);
      const anchor = view.wires[id]?.tap && remaining.some(s => s.wireId === id) &&
        endpoints.find(p => pinKey(p) !== pinKey(c.to) && terminals.get(pinKey(p)) === b);
      if (anchor) rerouted.set(c, { ...c, from: anchor });
      else removed.add(c);
    }
    return false;
  });
  if (openNets.length === view.openNets.length) return doc;
  const nextView = { ...view, wires: { ...view.wires } };
  if (openNets.length) nextView.openNets = openNets;
  else delete nextView.openNets;
  if (Object.keys(originals).length) nextView.splitNodes = originals;
  const connections = doc.connections?.flatMap((c, i) => {
    if (!removed.has(c)) return [rerouted.get(c) ?? c];
    delete nextView.wires[getConnectionId(c, i)];
    return [];
  });
  const components = doc.components?.map(c => {
    let part = c;
    for (const pin of ['p','n'] as const) {
      const name = changes.get(`term:${c.id}.${pin}`);
      if (name && c[pin] && name !== c[pin]) part = { ...part, [pin]: name };
    }
    return part;
  });
  return { ...doc, components, view: nextView, connections };
}
