import { distancePointToSegment, resolveAllWorldPorts, type WorldPortInfo } from './geometry.js';
import { routeOrthogonalWire } from './routing.js';
import { getConnectionId } from './model.js';
import { electricalField, electricalNode, isWiringV2, physicalBindings } from './library.js';
import type { CanvasCommand } from './history.js';
import type { ConnectionDecl, ConnectionEndpoint, Point, SchematicDocument } from './types.js';

export interface WireSegment {
  key: string;
  path: Point[];
  wireId?: string;
  /** 一个导体可以被多条显式连接共用。 */
  wireIds?: string[];
  from?: string;
  to?: string;
}

/** 只在断线编辑期间保留原接点，防止自动布线把刚断开的两侧又连起来。 */
export interface WireGraph {
  netId: string;
  pins: { key: string; point: Point; nodeId?: string }[];
  ground?: Point;
  groundNodeId?: string;
  segments: WireSegment[];
  removed: string[];
}

export const pointKey = (p: Point) => `${p.x},${p.y}`;
const ends = (s: WireSegment) => [s.path[0], s.path[s.path.length - 1]];
export const segmentWireIds = (s: Pick<WireSegment, 'wireId' | 'wireIds'>) =>
  s.wireIds?.length ? s.wireIds : s.wireId ? [s.wireId] : [];

// 新断口按路由顶点区分同坐标跨线。仅旧冻结表按点寻址，重开时不重编旧断口。
const vertex = (p: Point, id?: string) => id === undefined ? pointKey(p) : 'v:' + id;
const vertices = (s: WireSegment) => [vertex(s.path[0], s.from), vertex(s.path.at(-1)!, s.to)];

/** 验证旧线段表的引用完整性，缺失断口不能被自动解释为原线已接通。 */
export function validWireGraph(graph: WireGraph): boolean {
  if (typeof graph?.netId !== 'string' || !graph.netId || !Array.isArray(graph.segments) ||
      !Array.isArray(graph.removed) || !Array.isArray(graph.pins) || !graph.pins.length) return false;
  const point = (p: Point) => Number.isFinite(p?.x) && Number.isFinite(p?.y);
  const keys = new Set(graph.segments.map(s => s?.key));
  const identified = graph.segments.some(s => s?.from !== undefined || s?.to !== undefined) ||
    graph.pins.some(p => p?.nodeId !== undefined) || graph.groundNodeId !== undefined;
  const ids = new Map<string, string>();
  const validNode = (id: string | undefined, p: Point) => {
    if (!identified) return true;
    if (!id || typeof id !== 'string') return false;
    if (ids.has(id)) return ids.get(id) === pointKey(p);
    ids.set(id, pointKey(p));
    return true;
  };
  return keys.size === graph.segments.length && graph.segments.every(s =>
    typeof s?.key === 'string' && s.key && Array.isArray(s.path) && s.path.length >= 2 && s.path.every(point) &&
    validNode(s.from, s.path[0]) && validNode(s.to, s.path.at(-1)!) &&
    (s.wireIds === undefined || Array.isArray(s.wireIds) && s.wireIds.every(id => typeof id === 'string' && id))) &&
    graph.removed.every(k => keys.has(k)) && new Set(graph.removed).size === graph.removed.length &&
    graph.pins.every(p => typeof p?.key === 'string' && p.key && point(p.point) && validNode(p.nodeId, p.point)) &&
    new Set(graph.pins.map(p => p.key)).size === graph.pins.length &&
    (!graph.ground || point(graph.ground) && validNode(graph.groundNodeId, graph.ground));
}

// 同一条派生线不能因枚举顺序或平移而变成另一条。端点按端子、地、相邻端子及显式线标识命名。
// 旧草稿直接沿用其冻结键，不对已保存的 removed 重新编号。
function identifySegments(graph: WireGraph) {
  const anchors = new Map<string, string[]>();
  const near = new Map<string, string[]>();
  const count = new Map<string, number>();
  const append = (map: Map<string, string[]>, key: string, label: string) => {
    if (!map.has(key)) map.set(key, []);
    map.get(key)!.push(label);
  };
  for (const pin of graph.pins) append(anchors, pointKey(pin.point), pin.key);
  if (graph.ground) append(anchors, pointKey(graph.ground), 'ground');
  for (const s of graph.segments) {
    if (s.wireId) count.set(s.wireId, (count.get(s.wireId) ?? 0) + 1);
    const [a, b] = ends(s).map(pointKey);
    for (const [p, q] of [[a, b], [b, a]]) {
      if (anchors.has(p)) continue;
      for (const name of anchors.get(q) ?? []) append(near, p, name);
      if (s.wireId) append(near, p, 'wire:' + s.wireId);
    }
  }
  const label = (p: Point) => {
    const key = pointKey(p);
    return JSON.stringify([anchors.has(key) ? 'pin' : 'junction', (anchors.get(key) ?? near.get(key) ?? []).sort()]);
  };
  const used = new Set(count.keys());
  for (const s of graph.segments) {
    if (s.wireId && count.get(s.wireId) === 1) {
      s.key = s.wireId;
      continue;
    }
    const base = `segment:${graph.netId}:${JSON.stringify([s.wireId, ...ends(s).map(label).sort()])}`;
    let candidate = base, n = 1;
    while (used.has(candidate)) candidate = `${base}#${n++}`;
    used.add(candidate);
    s.key = candidate;
  }
}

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
  const graph = { netId, pins, ground, segments, removed: [] };
  identifySegments(graph);
  return graph;
}

/** 断线后移动器件时，只调整对应端子的引线，接点及断开的拓扑不跟随坐标变化。 */
export function graphLayout(graph: WireGraph, ports: Map<string, WorldPortInfo>) {
  const moved = new Map<string, WorldPortInfo>();
  for (const pin of graph.pins) {
    const port = ports.get(pin.key);
    if (port && pointKey(pin.point) !== pointKey(port.position)) moved.set(vertex(pin.point, pin.nodeId), port);
  }
  const position = (point: Point, id?: string) => moved.get(vertex(point, id))?.position ?? point;
  const layout = (segment: WireSegment) => {
    const [a, b] = ends(segment);
    const start = moved.get(vertex(a, segment.from)), end = moved.get(vertex(b, segment.to));
    if (!start && !end) return segment.path;
    return routeOrthogonalWire({ start: position(a, segment.from), end: position(b, segment.to), startSide: start?.side, endSide: end?.side });
  };
  return { position, layout };
}

/** 来源边界和普通折点不截断电气支路。按真实接点、引脚和接地端划定断线与串表的共同范围。 */
export function electricalBranch(graph: WireGraph, key: string) {
  const edge = graph.segments.find(s => s.key === key);
  if (!edge) return;
  const keys = new Set([key]);
  const fixed = new Set(graph.pins.map(p => p.nodeId));
  if (graph.groundNodeId) fixed.add(graph.groundNodeId);
  const adjacent = new Map<string, WireSegment[]>();
  for (const s of graph.segments) for (const id of [s.from, s.to]) {
    if (!id) continue;
    if (!adjacent.has(id)) adjacent.set(id, []);
    adjacent.get(id)!.push(s);
  }
  const extend = (node: string | undefined, point: Point) => {
    while (node && !fixed.has(node)) {
      const links = adjacent.get(node);
      if (links?.length !== 2) break;
      const next = links.find(s => !keys.has(s.key));
      if (!next) break;
      keys.add(next.key);
      const forward = node === next.from;
      node = forward ? next.to : next.from;
      point = forward ? next.path.at(-1)! : next.path[0];
    }
    return { node, point };
  };
  const left = extend(edge.from, edge.path[0]), right = extend(edge.to, edge.path.at(-1)!);
  return { keys, a: left.point, b: right.point, from: left.node, to: right.node };
}

/** 从剩余线段计算实际的连通分量；接地符号只属于仍与它相连的那一侧。 */
export function splitGraph(graph: WireGraph) {
  const adjacent = new Map<string, Set<string>>();
  const at = (k: string) => {
    if (!adjacent.has(k)) adjacent.set(k, new Set());
    return adjacent.get(k)!;
  };
  const remaining = graph.segments.filter(s => !graph.removed.includes(s.key));
  for (const s of graph.segments) {
    const [a, b] = vertices(s);
    const left = at(a), right = at(b);
    if (graph.removed.includes(s.key)) continue;
    left.add(b);
    right.add(a);
  }
  for (const p of graph.pins) at(vertex(p.point, p.nodeId));
  const groups = new Map<string, string>();
  let n = 0;
  const visit = (key: string, name: string) => {
    const queue = new Set([key]);
    for (const k of queue) {
      groups.set(k, name);
      for (const next of adjacent.get(k) ?? []) queue.add(next);
    }
  };
  if (graph.ground) visit(vertex(graph.ground, graph.groundNodeId), '0');
  else if (graph.netId === '0') {
    const ground = graph.pins.find(p => p.key.endsWith('.gnd'));
    if (ground) visit(vertex(ground.point, ground.nodeId), '0');
  }
  for (const key of adjacent.keys()) {
    if (!groups.has(key)) visit(key, groups.size ? `断开:${graph.netId}:${++n}` : graph.netId);
  }
  const group = (p: Point, id?: string) => groups.get(vertex(p, id))!;
  const terminals = new Map(graph.pins.map(p => [p.key, group(p.point, p.nodeId)]));
  const seen = new Set<string>();
  const gaps = graph.removed.flatMap(key => {
    if (seen.has(key)) return [];
    const { keys, a, b, from, to } = electricalBranch(graph, key)!;
    for (const id of keys) seen.add(id);
    return [{ key, a, b, from, to, left: group(a, from), right: group(b, to) }];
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
      const branch = electricalBranch(current, key);
      if (!branch) return doc;
      const removed = reconnect ? current.removed.filter(k => !branch.keys.has(k))
        : [...new Set([...current.removed, ...branch.keys])];
      if (removed.length) others.push({ ...graph, removed });
      if (others.length) view.openNets = others;
      else delete view.openNets;
      return { ...doc, view };
    },
    revert: () => before,
  };
}

const pinKey = (ep: ConnectionEndpoint) => `term:${ep.componentId ?? ep.instanceId}.${ep.portId}`;

/** 表笔、示波器、参考线及并联支路借用功率端子定位。删除该端子时只在原节点的同一侧另选落点。 */
export function planNodeRemoval(doc: SchematicDocument, removed: Set<string>, lines: Set<string>) {
  const moved = new Map<ConnectionDecl, ConnectionDecl>();
  const open = doc.view?.openNets;
  if (doc.kind !== 'circuit' || !removed.size || (!doc.connections?.length && !open?.length)) return { moved };
  const parts = new Map(doc.components?.map(c => [c.id, c]));
  const cuts = new Map<string, string>();
  // 功率支路由已绑定的 from 向新接入的 to 供给节点。不能让支路互相引用，也不能借用明确断开的端子。
  const links = doc.view?.terminalLinks;
  const branches = new Map<string, ConnectionDecl>();
  const targets = new Map<string, 'detached' | 'orphaned' | 'bound'>();
  for (const link of Array.isArray(links) ? links : []) {
    if (!link?.id || !link.from || !link.to) continue;
    branches.set(link.id, link);
    targets.set(pinKey(link.to), lines.has(link.id) ? 'detached' :
      removed.has(link.from.componentId ?? link.from.instanceId) ? 'orphaned' : 'bound');
  }
  const deletedPins = new Set<string>();
  const v2 = isWiringV2(doc);
  const pins = new Map<string, { ep: ConnectionEndpoint; node: string; position: Point }>();
  for (const { resolved, position } of resolveAllWorldPorts(doc)) {
    const { ownerId, port } = resolved;
    const part = parts.get(ownerId);
    if (resolved.ownerKind !== 'component' || resolved.role !== 'terminal' || !part) continue;
    const ep = { instanceId: ownerId, portId: port.portId };
    if (removed.has(ownerId)) deletedPins.add(pinKey(ep));
    const node = electricalNode(part, port.portId, v2);
    if (typeof node === 'string' && node) pins.set(pinKey(ep), { ep, node, position });
  }
  // 按删除前的连通分量选落点。冻结的断口保留原线段及接点，去掉已不存在的端子引用。
  const openNets = Array.isArray(open) ? open.flatMap(graph => {
    if (!validWireGraph(graph)) return [graph];
    for (const [key, group] of splitGraph(graph).terminals) cuts.set(key, group);
    const kept = graph.pins.filter(p => !deletedPins.has(p.key));
    return kept.length ? [{ ...graph, pins: kept }] : [];
  }) : undefined;
  for (const wire of doc.connections ?? []) {
    if (wire.id && lines.has(wire.id)) continue;
    const fromDeleted = removed.has(wire.from.componentId ?? wire.from.instanceId);
    if (fromDeleted === removed.has(wire.to.componentId ?? wire.to.instanceId)) continue;
    const [lost, other] = fromDeleted ? [wire.from, wire.to] : [wire.to, wire.from];
    const type = parts.get(other.componentId ?? other.instanceId)?.type;
    const probe = type === 'MeasurementProbe' && ['p', 'n'].includes(other.portId);
    const scope = type === 'Scope' && /^in[1-9]\d*$/.test(other.portId);
    const link = wire.id ? branches.get(wire.id) : undefined;
    const branch = fromDeleted && link && pinKey(link.from) === pinKey(lost) && pinKey(link.to) === pinKey(other);
    if (!branch && !probe && !scope && !(!v2 && type === 'PWM' && other.portId === 'ref')) continue;
    const old = pins.get(pinKey(lost));
    if (!old || (branch && pins.get(pinKey(other))?.node !== old.node)) continue;
    const group = cuts.get(pinKey(lost));
    if (branch && group !== cuts.get(pinKey(other))) continue;
    let best: ConnectionEndpoint | undefined, fallback: ConnectionEndpoint | undefined;
    let distance = Infinity;
    for (const [key, { ep, node, position }] of pins) {
      const target = targets.get(key);
      if (removed.has(ep.instanceId) || target === 'detached' || node !== old.node || cuts.get(key) !== group) continue;
      if (branch && target) {
        // 整张网都由手工接线建立时，统一以第一个失去上游的端子作为新起点。
        if (target === 'orphaned') fallback ??= ep;
        continue;
      }
      if (!v2 && !probe && !branch && !['p', 'n'].includes(ep.portId) && !(type === 'PWM' && ep.portId === 'gnd')) continue;
      const d = Math.hypot(position.x - old.position.x, position.y - old.position.y);
      if (d < distance) { best = ep; distance = d; }
    }
    best ??= fallback;
    if (best && pinKey(best) !== pinKey(other)) moved.set(wire, fromDeleted ? { ...wire, from: best } : { ...wire, to: best });
  }
  return { moved, openNets };
}

export function findSegmentGap(graphs: readonly WireGraph[], from: ConnectionEndpoint, to: ConnectionEndpoint) {
  for (const graph of graphs) {
    const { terminals, gaps } = splitGraph(graph);
    const a = terminals.get(pinKey(from)), b = terminals.get(pinKey(to));
    if (!a || !b || a === b) continue;
    const matches = gaps.filter(g => (g.left === a && g.right === b) || (g.right === a && g.left === b));
    if (matches.length > 1) return { error: '两侧有多个断口，请直接选择需要接回的线段。' };
    if (matches.length) return { graph, key: matches[0].key };
  }
}

export function reconnectSegment(graphs: readonly WireGraph[], from: ConnectionEndpoint, to: ConnectionEndpoint) {
  const gap = findSegmentGap(graphs, from, to);
  if (gap?.graph) return editSegment(gap.graph, gap.key, true);
}

/** 断口接到新器件时，将两侧落实为不同节点。不能让旧节点名或跨断口的旧连接把新器件旁路掉。 */
export function rewireOpenNets(doc: SchematicDocument, wire: ConnectionDecl): SchematicDocument {
  const view = doc.view;
  if (!view?.openNets?.length) return doc;
  const v2 = isWiringV2(doc);
  const parts = new Map(doc.components?.map(c => [c.id, c]));
  // 只读测量不串入支路，接入任意一侧都不能消除已有断口。
  if (![wire.from, wire.to].every(p => electricalField(parts.get(p.componentId ?? p.instanceId), p.portId, v2))) return doc;
  const originals = { ...view.splitNodes };
  const nodes = new Set(doc.components?.flatMap(c => physicalBindings(c, v2).map(b => c[b.field])));
  const changes = new Map<string, string>();
  const removed = new Set<ConnectionDecl>();
  const rerouted = new Map<ConnectionDecl, ConnectionDecl>();
  const openNets = view.openNets.filter(graph => {
    const { terminals, remaining } = splitGraph(graph);
    if (!terminals.has(pinKey(wire.from)) && !terminals.has(pinKey(wire.to))) return true;
    // 每个断口分量共用一个真实电气端子。母线端子可能只在网表中声明，显式连线
    // 的端点还可能是只读表笔。优先选非支路末端，避免同侧的多个分支互相引用。
    const targets = new Set(doc.connections?.map(c => pinKey(c.to)));
    const anchors = new Map<string, ConnectionEndpoint>();
    for (const part of doc.components ?? []) {
      for (const { portId } of physicalBindings(part, v2)) {
        // 纯显式接线可能尚未分配节点名，仍须给三通的另一半保留一个真实落点。
        const name = electricalNode(part, portId, v2);
        if (name && name !== graph.netId) continue;
        const ep = { instanceId: part.id, portId };
        const group = terminals.get(pinKey(ep));
        if (!group) continue;
        const current = anchors.get(group);
        if (!current || (targets.has(pinKey(current)) && !targets.has(pinKey(ep)))) anchors.set(group, ep);
      }
    }
    const supply = doc.components?.find(c => c.type === 'Voltage' && c.p === graph.netId);
    const keep = supply && terminals.get(`term:${supply.id}.p`);
    const names = new Map<string, string>([[keep ?? graph.netId, graph.netId]]);
    let next = 1;
    for (const [pin, group] of terminals) {
      if (!anchors.size) break;
      if (!names.has(group)) {
        let name: string;
        do name = `node_${next++}`; while (nodes.has(name));
        names.set(group, name);
        nodes.add(name);
        originals[name] = originals[graph.netId] ?? graph.netId;
      }
      changes.set(pin, names.get(group)!);
    }
    for (const [index, c] of (doc.connections ?? []).entries()) {
      const a = terminals.get(pinKey(c.from)), b = terminals.get(pinKey(c.to));
      if (!a || !b || a === b) continue;
      // 表笔引线与母线重合的部分可能在绘图时被裁掉。直接接在端子上的表笔始终跟随
      // 该端子，不能因串表后显示线段的另一端落在母线上而删除反馈或测量接线。
      const id = getConnectionId(c, index);
      if (!view.wires[id]?.tap && !graph.segments.some(s => segmentWireIds(s).includes(id) && graph.removed.includes(s.key)) &&
          [c.from, c.to].some(ep => doc.components?.some(part =>
            part.id === (ep.componentId ?? ep.instanceId) && part.type === 'MeasurementProbe'))) continue;
      // T 接线保存的是母线的代表端子。若该端被切走，支路仍须接在保留的那半边。
      const anchor = view.wires[id]?.tap && remaining.some(s => segmentWireIds(s).includes(id)) && anchors.get(b);
      if (anchor && pinKey(anchor) !== pinKey(c.to)) rerouted.set(c, { ...c, from: anchor });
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
    for (const { portId, field } of physicalBindings(c, v2)) {
      const name = changes.get(`term:${c.id}.${portId}`);
      if (field !== 'gnd' && name && c[field] && name !== c[field]) part = { ...part, [field]: name };
    }
    return part;
  });
  return { ...doc, components, view: nextView, connections };
}
