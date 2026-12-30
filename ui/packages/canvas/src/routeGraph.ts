import { fitDraggedSegment, reshapeRoutePath, routeClear, routePointKey, sameRoutePoint, validRouteShape } from './routeGeometry.js';
import { dragWireCornerHandle, snapWireAxis, type WireSnapOptions } from './routing.js';
import { normalizeRouteGraph, topologyWirePaths, validTopology } from './routeTopology.js';
import type { ElectricalNet, Point, PortSide, Rect } from './types.js';

export const electricalRouteKey = (netId: string) => `electrical:${netId}`;
export const electricalRouteSignature = (net: ElectricalNet) => JSON.stringify([
  net.netId, net.terminals.map(t => t.nodeId).sort(), [...net.connectionIds].sort(),
]);

/** 端子身份与附着点固定，朝向只为自动布线提供偏好。 */
export interface RoutePin { id: string; point: Point; side?: PortSide }
export interface RouteNode { id: string; point: Point; pins: string[]; locked?: boolean; manualAxis?: Axis | 'both' }
type Axis = 'x' | 'y';
export interface RouteEdge {
  id: string; from: string; to: string; path: Point[]; wireId?: string;
  wireIds?: string[];
  owners?: { id: string; wireId?: string; order: number; reverse: boolean }[];
  manual?: boolean;
  manualAxes?: { axis: Axis; value: number }[];
}
/** 布局图只记录几何及附着，电气/信号连接始终由编辑模型决定。 */
export interface RouteGraph {
  version: 1 | 2;
  key: string;
  signature: string;
  pins: RoutePin[];
  nodes: RouteNode[];
  edges: RouteEdge[];
  taps: Record<string, string>;
  ground?: Point;
}

export function cloneRouteGraph(graph: RouteGraph): RouteGraph {
  return { ...graph, pins: graph.pins.map(p => ({ ...p, point: { ...p.point } })),
    nodes: graph.nodes.map(n => ({ ...n, point: { ...n.point }, pins: [...n.pins] })),
    edges: graph.edges.map(e => ({ ...e,
      ...(e.wireIds && { wireIds: [...e.wireIds] }), ...(e.owners && { owners: e.owners.map(o => ({ ...o })) }),
      ...(e.manualAxes && { manualAxes: e.manualAxes.map(a => ({ ...a })) }), path: e.path.map(p => ({ ...p })) })), taps: { ...graph.taps },
    ...(graph.ground && { ground: { ...graph.ground } }) };
}

/** 旧布局不能推断用户动过哪个折点，先保留内部通道。 */
export function internalAxes(path: readonly Point[]) {
  return path.slice(2, -1).map((p, i) => {
    const axis: Axis = path[i + 1].x === p.x ? 'x' : 'y';
    return { axis, value: p[axis] };
  });
}

function importedAxes(path: readonly Point[]) {
  // 老版端子绕回同一直线的引出线未记录手调意图。保留首次显示，移动端子时允许拉直。
  const a = path[0], b = path.at(-1)!;
  if (path.length >= 5 && (a.x === b.x && path[1].x === a.x && path.at(-2)!.x === b.x ||
      a.y === b.y && path[1].y === a.y && path.at(-2)!.y === b.y)) return [];
  return internalAxes(path);
}

export function buildRouteGraph(key: string, signature: string, pins: RoutePin[],
  paths: { id: string; path: Point[]; wireId?: string; manual?: boolean }[], taps: ReadonlyMap<string, Point> = new Map(), ground?: Point): RouteGraph {
  const nodes = new Map<string, RouteNode>();
  const at = (point: Point) => {
    const key = routePointKey(point);
    let node = nodes.get(key);
    if (!node) {
      node = { id: 'junction:' + key, point: { ...point }, pins: [] };
      nodes.set(key, node);
    }
    return node;
  };
  for (const pin of pins) at(pin.point).pins.push(pin.id);
  for (const node of nodes.values()) node.id = 'pin:' + JSON.stringify(node.pins.sort());
  const edges = paths.filter(item => item.path.length > 1).map(item => ({
    ...item, ...(item.manual && { manualAxes: item.wireId ? internalAxes(item.path) : importedAxes(item.path) }),
    from: at(item.path[0]).id, to: at(item.path.at(-1)!).id,
  }));
  const attachments = Object.fromEntries([...taps].map(([id, point]) => [id, at(point).id]));
  return normalizeRouteGraph({ version: 1, key, signature, pins: pins.map(p => ({ ...p, point: { ...p.point } })), nodes: [...nodes.values()],
    edges, taps: attachments, ...(ground && { ground: { ...ground } }) });
}

/** 保存的布局仅在模型身份、端口位置及引用均匹配时复用；损坏布局不参与并网。 */
export function matchesRouteGraph(graph: RouteGraph | undefined, signature: string, pins: RoutePin[]): graph is RouteGraph {
  if (!graph || (graph.version !== 1 && graph.version !== 2) || graph.signature !== signature || !Array.isArray(graph.pins) ||
      !Array.isArray(graph.nodes) || !Array.isArray(graph.edges) || !graph.taps || typeof graph.taps !== 'object') return false;
  if (graph.version === 2) {
    if (graph.pins.length !== pins.length || !validTopology(graph)) return false;
    const index = new Map(graph.pins.map(pin => [pin.id, pin]));
    return pins.every(pin => {
      const actual = index.get(pin.id);
      return actual && sameRoutePoint(actual.point, pin.point);
    });
  }
  const point = (p: Point) => Number.isFinite(p?.x) && Number.isFinite(p?.y);
  if (graph.pins.length !== pins.length || !pins.every(p => graph.pins.some(q => q?.id === p.id && point(q.point) && sameRoutePoint(q.point, p.point)))) return false;
  if (!graph.nodes.every(n => typeof n?.id === 'string' && point(n.point) && Array.isArray(n.pins) && n.pins.every(id => pins.some(p => p.id === id && sameRoutePoint(p.point, n.point))))) return false;
  const nodes = new Map(graph.nodes.map(n => [n.id, n]));
  return nodes.size === graph.nodes.length && pins.every(p => graph.nodes.some(n => n.pins.includes(p.id))) &&
    graph.edges.every(e => typeof e?.id === 'string') && new Set(graph.edges.map(e => e.id)).size === graph.edges.length &&
    graph.edges.every(e => typeof e?.id === 'string' && nodes.has(e.from) && nodes.has(e.to) && Array.isArray(e.path) && e.path.length >= 2 &&
      e.path.every(point) && sameRoutePoint(e.path[0], nodes.get(e.from)!.point) && sameRoutePoint(e.path.at(-1)!, nodes.get(e.to)!.point) &&
      e.path.slice(1).every((p, i) => p.x === e.path[i].x || p.y === e.path[i].y)) &&
    Object.values(graph.taps).every(id => typeof id === 'string' && nodes.has(id)) && (!graph.ground || point(graph.ground));
}

/** 旧图只在内存中升级。读取和预览不能向工程回写布局。 */
export function readRouteGraph(graph: RouteGraph | undefined, signature: string, pins: RoutePin[], key?: string): RouteGraph | undefined {
  if ((key !== undefined && graph?.key !== key) || !matchesRouteGraph(graph, signature, pins)) return;
  // 符号朝向变化不使同坐标、同端子的手调布局失效。只刷新自动布线偏好。
  if (graph.pins.some((p, i) => pins[i].id !== p.id || pins[i].side !== p.side)) {
    graph = { ...graph, pins: pins.map(p => ({ ...p, point: { ...p.point } })) };
  }
  if (graph.version === 2) return graph;
  const upgraded = normalizeRouteGraph({ ...graph, edges: graph.edges.map(e => {
    const manualAxes = importedAxes(e.path);
    return manualAxes.length ? { ...e, manual: true, manualAxes } : e;
  }) });
  return validTopology(upgraded) ? upgraded : undefined;
}

export function routeGraphWirePaths(graph: RouteGraph): Map<string, Point[]> {
  if (graph.version === 2) return topologyWirePaths(graph);
  const result = new Map<string, Point[]>();
  for (const edge of graph.edges) {
    if (!edge.wireId) continue;
    const path = result.get(edge.wireId);
    if (!path) result.set(edge.wireId, edge.path.map(p => ({ ...p })));
    else if (sameRoutePoint(path.at(-1)!, edge.path[0])) path.push(...edge.path.slice(1));
    else if (sameRoutePoint(path[0], edge.path.at(-1)!)) result.set(edge.wireId, [...edge.path.slice(0, -1), ...path]);
    else if (sameRoutePoint(path.at(-1)!, edge.path.at(-1)!)) path.push(...edge.path.slice(0, -1).reverse());
  }
  return result;
}

export function routeGraphJunctions(graph: RouteGraph): Point[] {
  const directions = new Map<string, Set<string>>();
  const count = (id: string, a: Point, b: Point) => {
    const set = directions.get(id) ?? new Set<string>();
    set.add([Math.sign(b.x - a.x), Math.sign(b.y - a.y)].join(','));
    directions.set(id, set);
  };
  for (const { from, to, path } of graph.edges) {
    count(from, path[0], path[1]);
    count(to, path.at(-1)!, path.at(-2)!);
  }
  return graph.nodes.filter(n => (directions.get(n.id)?.size ?? 0) >= 3).map(n => n.point);
}

const adjacent = (graph: RouteGraph, node: string) => graph.edges.filter(e => e.from === node || e.to === node);
const away = (edge: RouteEdge, node: string) => edge.from === node ? edge.path : [...edge.path].reverse();

/** 三通的其余两臂同轴反向时，可沿宿主滑动，且不能越过下一个拐角/接点。 */
function slideRange(graph: RouteGraph, node: RouteNode, branch: RouteEdge): { axis: 'x' | 'y'; min: number; max: number } | undefined {
  const others = adjacent(graph, node.id).filter(e => e.id !== branch.id && !(graph.ground &&
    sameRoutePoint(away(e, node.id).at(-1)!, { x: graph.ground.x, y: graph.ground.y + 24 })));
  const direction = away(branch, node.id)[1];
  const axis = direction.x === node.point.x ? 'x' : 'y';
  const perpendicular = axis === 'x' ? 'y' : 'x';
  const arms = others.map(e => away(e, node.id)[1]).filter(p => p[perpendicular] === node.point[perpendicular]);
  const left = arms.filter(p => p[axis] < node.point[axis]), right = arms.filter(p => p[axis] > node.point[axis]);
  if (!left.length || !right.length) return;
  return { axis, min: Math.max(...left.map(p => p[axis])), max: Math.min(...right.map(p => p[axis])) };
}

/** 滑动到拐角或固定点后，接点停在边界，抓住的线段仍可继续平移。 */
function canExtendAt(graph: RouteGraph, point: Point): boolean {
  const node = graph.nodes.find(n => sameRoutePoint(n.point, point));
  if (!node) return true;
  if (node.locked || node.pins.length) return true;
  if (Object.values(graph.taps).includes(node.id)) return false;
  const arms = adjacent(graph, node.id);
  if (arms.length !== 2) return false;
  const vertical = (edge: RouteEdge) => away(edge, node.id)[1].x === point.x;
  return vertical(arms[0]) !== vertical(arms[1]);
}

export function shapeOptions(graph: RouteGraph, edge: RouteEdge, obstacles: readonly Rect[]) {
  const branchSide = (id: string): PortSide | undefined => {
    if (edge.path.length < 2 || adjacent(graph, id).length < 3) return;
    const [a, b] = away(edge, id);
    return a.x !== b.x ? b.x < a.x ? 'left' : 'right' : b.y < a.y ? 'top' : 'bottom';
  };
  const pinSide = (id: string) => {
    const node = graph.nodes.find(n => n.id === id);
    if (node?.pins.length === 1) return graph.pins.find(p => p.id === node.pins[0])?.side;
  };
  // 同长度、同折数时优先避免支路折回母线而迁移三通。其余情况才参考元件朝向。
  const startSide = branchSide(edge.from), endSide = branchSide(edge.to);
  return startSide || endSide ? { startSide, endSide, obstacles }
    : { startSide: pinSide(edge.from), endSide: pinSide(edge.to), obstacles };
}

function repairEdges(graph: RouteGraph, previous: RouteGraph, obstacles: readonly Rect[], edited?: ReadonlySet<string>): boolean {
  const nodes = new Map(graph.nodes.map(n => [n.id, n]));
  const existing = new Map(previous.edges.map(e => [e.id, e]));
  for (const edge of graph.edges) {
    if (edited?.has(edge.id)) continue;
    const original = existing.get(edge.id);
    if (!original) continue;
    const start = nodes.get(edge.from)!.point, end = nodes.get(edge.to)!.point;
    if (sameRoutePoint(original.path[0], start) && sameRoutePoint(original.path.at(-1)!, end)) continue;
    const options = shapeOptions(graph, edge, obstacles);
    const path = reshapeRoutePath(original.path, start, end, { ...options, protectedAxes: original.manualAxes })
      ?? (original.manualAxes?.length ? reshapeRoutePath(original.path, start, end, options) : undefined);
    if (!path) return false;
    edge.path = path;
  }
  return true;
}

function followGroundAnchor(graph: RouteGraph, source: RouteGraph): void {
  if (!source.ground) return;
  const anchor = source.nodes.find(n => sameRoutePoint(n.point, source.ground!));
  const next = anchor && graph.nodes.find(n => n.id === anchor.id);
  if (!next || sameRoutePoint(next.point, source.ground)) return;
  const shift = { x: next.point.x - source.ground.x, y: next.point.y - source.ground.y };
  graph.ground = { ...next.point };
  const marker = source.nodes.find(n => !n.pins.length && sameRoutePoint(n.point, { x: source.ground!.x, y: source.ground!.y + 24 }));
  const moved = marker && graph.nodes.find(n => n.id === marker.id);
  if (moved) moved.point = { x: marker!.point.x + shift.x, y: marker!.point.y + shift.y };
}

/** 元件作为新障碍时，只重路由原来合法、现在被遮挡的边。 */
export function repairRouteObstacles(graph: RouteGraph, source: RouteGraph, before: readonly Rect[], after: readonly Rect[]): boolean {
  const contains = (r: Rect, p: Point) => p.x > r.x + 1e-6 && p.x < r.x + r.width - 1e-6 && p.y > r.y + 1e-6 && p.y < r.y + r.height - 1e-6;
  const prior = cloneRouteGraph(graph);
  let relocated = false;
  for (const node of graph.nodes) {
    if (node.pins.length || node.locked) continue;
    const old = source.nodes.find(n => n.id === node.id);
    if (old && before.some(r => contains(r, old.point))) continue;
    const blocked = after.filter(r => contains(r, node.point));
    if (!blocked.length) continue;
    const candidates = blocked.flatMap(r => [
      { x: r.x - 3, y: node.point.y }, { x: r.x + r.width + 3, y: node.point.y },
      { x: node.point.x, y: r.y - 3 }, { x: node.point.x, y: r.y + r.height + 3 },
    ]).filter(p => !after.some(r => contains(r, p)));
    candidates.sort((a, b) => Math.abs(a.x - node.point.x) + Math.abs(a.y - node.point.y) - Math.abs(b.x - node.point.x) - Math.abs(b.y - node.point.y));
    if (!candidates.length) return false;
    node.point = candidates[0]; relocated = true;
  }
  if (relocated) {
    followGroundAnchor(graph, prior);
    if (!repairEdges(graph, prior, after)) return false;
  }
  for (const edge of graph.edges) {
    const previous = source.edges.find(e => e.id === edge.id);
    if (!previous || !routeClear(previous.path, before) || routeClear(edge.path, after)) continue;
    const path = reshapeRoutePath(edge.path, edge.path[0], edge.path.at(-1)!, shapeOptions(graph, edge, after));
    if (!path) return false;
    edge.path = path;
  }
  return true;
}

/** 仅收缩已有边的零长度接点，不把几何相交的独立支路并入图。 */
function contractRouteNodes(graph: RouteGraph): void {
  for (const edge of [...graph.edges]) {
    const a = graph.nodes.find(n => n.id === edge.from), b = graph.nodes.find(n => n.id === edge.to);
    if (!a || !b || a === b || !sameRoutePoint(a.point, b.point) || !edge.path.every(p => sameRoutePoint(p, a.point))) continue;
    const keep = a.pins.length || a.locked ? a : b, remove = keep === a ? b : a;
    keep.pins = [...new Set([...keep.pins, ...remove.pins])];
    if (remove.locked) keep.locked = true;
    if (remove.manualAxis) keep.manualAxis = keep.manualAxis && keep.manualAxis !== remove.manualAxis ? 'both' : remove.manualAxis;
    graph.nodes = graph.nodes.filter(n => n !== remove);
    for (const e of graph.edges) {
      if (e.from === remove.id) e.from = keep.id;
      if (e.to === remove.id) e.to = keep.id;
    }
    for (const id of Object.keys(graph.taps)) if (graph.taps[id] === remove.id) graph.taps[id] = keep.id;
    graph.edges = graph.edges.filter(e => e.id !== edge.id);
  }
}

export type RouteDrag = { kind: 'segment'; index: number; target: Point; split?: boolean; grab?: Point }
  | { kind: 'corner'; index: number; target: Point };

/** 只沿真实相邻、同轴的直线扩展。跨线没有共同顶点，弯角只伸缩另一条腿。 */
function straightRun(source: RouteGraph, edge: RouteEdge, index: number, axis: Axis) {
  const run = new Map<string, number>(), nodes = new Map(source.nodes.map(n => [n.id, n]));
  const incident = new Map<string, RouteEdge[]>();
  for (const part of source.edges) for (const id of [part.from, part.to]) {
    const list = incident.get(id) ?? [];
    list.push(part);
    incident.set(id, list);
  }
  const stack = [{ edge, index }];
  while (stack.length) {
    const part = stack.pop()!;
    if (run.has(part.edge.id)) continue;
    run.set(part.edge.id, part.index);
    for (const [id, atEnd] of [[part.edge.from, part.index === 0], [part.edge.to, part.index + 2 === part.edge.path.length]] as const) {
      const node = nodes.get(id)!;
      if (!atEnd || node.locked || node.pins.length) continue;
      for (const other of incident.get(id) ?? []) {
        const i = other.from === id ? 0 : other.path.length - 2;
        if (other.path[i][axis] === other.path[i + 1][axis]) stack.push({ edge: other, index: i });
      }
    }
  }
  return run;
}

export function dragRouteGraph(source: RouteGraph, edgeId: string, drag: RouteDrag, options: WireSnapOptions = {}, obstacles: readonly Rect[] = []) {
  const graph = cloneRouteGraph(source), edge = graph.edges.find(e => e.id === edgeId);
  if (!edge || drag.index < 0 || drag.index >= edge.path.length - 1) return;
  const edited = new Set<string>();
  let guide: { axis: Axis; value: number } | null = null;
  if (drag.kind === 'corner') {
    const result = dragWireCornerHandle(edge.path, drag.index, drag.target, options);
    if (!validRouteShape(result.path, { obstacles })) return;
    edge.path = result.path;
    edge.manual = true;
    edge.manualAxes = internalAxes(edge.path);
    guide = result.alignGuide ?? null;
    edited.add(edge.id);
  } else {
    const a = edge.path[drag.index], b = edge.path[drag.index + 1];
    const axis: Axis = a.y === b.y ? 'y' : 'x', along = axis === 'x' ? 'y' : 'x';
    const run = drag.split ? new Map([[edgeId, drag.index]]) : straightRun(source, edge, drag.index, axis);
    const align = [...(axis === 'x' ? options.alignX ?? [] : options.alignY ?? [])];
    for (const other of source.edges) for (let i = 1; i < other.path.length; i++) {
      const p = other.path[i - 1], q = other.path[i];
      if (run.get(other.id) === i - 1 || p[axis] !== q[axis]) continue;
      if (Math.min(p[along], q[along]) <= Math.max(a[along], b[along]) &&
          Math.max(p[along], q[along]) >= Math.min(a[along], b[along])) align.push(p[axis]);
    }
    const held = options.previousGuide;
    // 起始轴也在参考线中，只给已离开起点的吸附目标增加脱离距离。
    const snapped = held?.axis === axis && held.value !== a[axis] && align.includes(held.value) && (options.alignTolerance ?? 6) > 0 &&
      Math.abs(drag.target[axis] - held.value) <= 1.6 * (options.alignTolerance ?? 6)
      ? { value: held.value, snapped: true }
      : snapWireAxis(drag.target[axis], options.gridSize, align, options.alignTolerance, options.disableGridSnap);
    let value = snapped.value;
    const nodes = new Map(graph.nodes.map(n => [n.id, n]));
    const parts = graph.edges.filter(e => run.has(e.id));
    const bends = new Map<string, number>();
    for (const part of parts) {
      const i = run.get(part.id)!;
      for (const [id, active] of [[part.from, i === 0], [part.to, i + 2 === part.path.length]] as const) {
        const node = nodes.get(id)!;
        if (drag.split || !active || node.pins.length || node.locked) continue;
        const range = slideRange(source, node, part);
        if (range?.axis !== axis) continue;
        const limit = Math.max(range.min, Math.min(range.max, value));
        if (limit === value) continue;
        // 三通滑到弯角后停在相邻横线/竖线上。继续拖动只延长本段，保留远处布线。
        if (adjacent(source, id).length === 3 && canExtendAt(source, { ...node.point, [axis]: limit })) {
          bends.set(id, limit);
        } else value = limit;
      }
    }
    if (snapped.snapped && value === snapped.value) guide = { axis, value };
    if (value === a[axis]) return { graph: source, alignGuide: guide };
    for (const part of parts) {
      const i = run.get(part.id)!, path = part.path;
      const start = path[i], end = path[i + 1];
      const length = Math.abs(end[along] - start[along]);
      const inset = drag.split ? Math.min(10, length / 4) : 0;
      const lo = Math.min(start[along], end[along]), hi = lo + length;
      const center = drag.split && drag.grab
        ? Math.max(lo + 2 * inset, Math.min(hi - 2 * inset, drag.grab[along])) : (lo + hi) / 2;
      const middle = { ...start, [along]: center, [axis]: value };
      const intents = (part.manualAxes ?? []).filter(m => m.axis !== axis || m.value !== start[axis]);
      intents.push({ axis, value });
      const leg = (p: Point, q: Point, node?: RouteNode) => {
        if (drag.split) {
          const distance = q[along] - p[along];
          const radius = Math.min(length / 4, center - lo - inset, hi - center - inset);
          const cut = { ...p, [along]: center - Math.sign(distance) * radius };
          return [p, cut, { ...cut, [axis]: value }];
        }
        const moved = { ...p, [axis]: value };
        if (node?.locked || node?.pins.length) return [p, moved];
        if (node) {
          const bend = bends.get(node.id);
          const passed = bend !== undefined && (value - bend) * (bend - p[axis]) > 0;
          node.point = passed ? { ...p, [axis]: bend } : { ...moved };
          node.manualAxis = !node.manualAxis || node.manualAxis === axis ? axis : 'both';
          if (passed) return [node.point, moved];
        }
        return [moved];
      };
      const left = [...path.slice(0, i), ...leg(start, end, i === 0 ? nodes.get(part.from) : undefined)];
      const right = [...path.slice(i + 2).reverse(), ...leg(end, start, i + 2 === path.length ? nodes.get(part.to) : undefined)];
      const required = { obstacles, protectedPoints: [middle], protectedAxes: intents.slice(-1) };
      const fitted = fitDraggedSegment(left, right, axis, middle, obstacles, drag.split ? undefined : intents);
      if (!fitted || !validRouteShape(fitted, required)) return;
      part.path = fitted;
      part.manual = true;
      part.manualAxes = intents;
      edited.add(part.id);
    }
  }
  followGroundAnchor(graph, source);
  if (!repairEdges(graph, source, obstacles, edited)) return;
  contractRouteNodes(graph);
  const normalized = normalizeRouteGraph(graph);
  if (!validTopology(normalized)) return;
  return { graph: normalized, alignGuide: guide };
}

export function moveRouteGraph(source: RouteGraph, positions: ReadonlyMap<string, RoutePin>, obstacles: readonly Rect[] = []): RouteGraph | undefined {
  const graph = cloneRouteGraph(source);
  const moves = source.pins.map(p => ({ before: p, after: positions.get(p.id) ?? p }));
  const changed = moves.filter(p => !sameRoutePoint(p.before.point, p.after.point) || p.before.side !== p.after.side);
  if (!changed.length) return graph;
  graph.pins = moves.map(p => ({ ...p.after, point: { ...p.after.point } }));
  const delta = (a: Point, b: Point) => ({ x: b.x - a.x, y: b.y - a.y });
  const shift = delta(changed[0].before.point, changed[0].after.point);
  const together = changed.length === moves.length && moves.every(p => sameRoutePoint(delta(p.before.point, p.after.point), shift) && p.before.side === p.after.side);
  if (together && !source.nodes.some(n => n.locked)) {
    const translate = (p: Point) => ({ x: p.x + shift.x, y: p.y + shift.y });
    graph.nodes.forEach(n => { n.point = translate(n.point); });
    graph.edges.forEach(e => {
      e.path = e.path.map(translate);
      e.manualAxes?.forEach(a => { a.value += shift[a.axis]; });
    });
    if (graph.ground) graph.ground = translate(graph.ground);
    const bad = graph.edges.find(e => !validRouteShape(e.path, shapeOptions(graph, e, obstacles)));
    return bad ? undefined : graph;
  }
  for (const node of [...graph.nodes]) {
    const pin = node.pins.map(id => graph.pins.find(p => p.id === id)).find(p => p);
    if (!pin) continue;
    const groups = new Map<string, RoutePin[]>();
    for (const id of node.pins) {
      const p = graph.pins.find(p => p.id === id)!;
      const key = routePointKey(p.point), list = groups.get(key) ?? [];
      list.push(p); groups.set(key, list);
    }
    const kept = groups.get(routePointKey(node.point)) ?? groups.values().next().value!;
    node.pins = kept.map(p => p.id);
    node.point = { ...kept[0].point };
    for (const group of groups.values()) if (group !== kept) {
      const added: RouteNode = { id: `pin:${JSON.stringify(group.map(p => p.id).sort())}`, point: { ...group[0].point }, pins: group.map(p => p.id) };
      graph.nodes.push(added);
      const edge: RouteEdge = { id: `separate:${node.id}:${added.id}`, from: node.id, to: added.id, path: [] };
      const shape = shapeOptions(graph, edge, obstacles);
      // 先尝试从空闲方向分开两个重合的引脚，避免沿旧导体折返。
      const bends = [{ x: node.point.x, y: added.point.y }, { x: added.point.x, y: node.point.y }];
      const path = bends.map(bend => [node.point, bend, added.point]).find(candidate =>
        validRouteShape(candidate, shape) && adjacent(graph, node.id).every(e => {
          const p = away(e, node.id)[1], q = candidate[1];
          return (p.x - node.point.x) * (q.x - node.point.x) + (p.y - node.point.y) * (q.y - node.point.y) <= 0;
        })) ?? reshapeRoutePath([node.point, added.point], node.point, added.point, shape);
      if (!path) return;
      edge.path = path; graph.edges.push(edge);
    }
  }
  // 沿原来的直线链传播单轴位移，到固定引脚/锁定点止步；多级测量抽头也与元件联动。
  const oldNodes = new Map(source.nodes.map(n => [n.id, n]));
  const movedNodes = new Map(graph.nodes.map(n => [n.id, n]));
  const proposals = new Map<string, { axis: 'x' | 'y'; value: number }[]>();
  const seeds: { node: string; axis: 'x' | 'y'; amount: number }[] = [];
  for (const edge of source.edges) for (const [pinId, junctionId] of [[edge.from, edge.to], [edge.to, edge.from]]) {
    const pin = oldNodes.get(pinId)!, junction = oldNodes.get(junctionId)!;
    if (!pin.pins.length || junction.pins.length || junction.locked) continue;
    const movedPin = movedNodes.get(pinId)!;
    if (sameRoutePoint(pin.point, movedPin.point)) continue;
    const range = slideRange(source, junction, edge);
    const straightAxis = edge.path.every(p => p.x === edge.path[0].x) ? 'x'
      : edge.path.every(p => p.y === edge.path[0].y) ? 'y' : undefined;
    const axis = range?.axis ?? straightAxis;
    if (!axis) continue;
    if (junction.manualAxis === axis || junction.manualAxis === 'both' ||
        edge.manualAxes?.some(m => m.axis === axis && m.value === junction.point[axis])) continue;
    const amount = movedPin.point[axis] - (edge.manual ? pin.point[axis] : junction.point[axis]);
    if (!amount) continue;
    const value = range ? Math.max(range.min, Math.min(range.max, junction.point[axis] + amount)) : junction.point[axis] + amount;
    seeds.push({ node: junctionId, axis, amount: value - junction.point[axis] });
  }
  for (const seed of seeds) {
    const pending = [seed.node], visited = new Set<string>();
    while (pending.length) {
      const id = pending.pop()!;
      if (visited.has(id)) continue;
      visited.add(id);
      const node = oldNodes.get(id)!;
      if (node.pins.length || node.locked || node.manualAxis === seed.axis || node.manualAxis === 'both') continue;
      const list = proposals.get(id) ?? [];
      list.push({ axis: seed.axis, value: node.point[seed.axis] + seed.amount }); proposals.set(id, list);
      for (const edge of adjacent(source, id)) if (edge.path.every(p => p[seed.axis] === node.point[seed.axis])) {
        pending.push(edge.from === id ? edge.to : edge.from);
      }
    }
  }
  for (const [id, list] of proposals) for (const axis of ['x', 'y'] as const) {
    const values = list.filter(p => p.axis === axis);
    if (values.length && values.every(p => p.value === values[0].value)) movedNodes.get(id)!.point[axis] = values[0].value;
  }
  followGroundAnchor(graph, source);
  if (!repairEdges(graph, source, obstacles)) return;
  contractRouteNodes(graph);
  const normalized = normalizeRouteGraph(graph);
  return validTopology(normalized) ? normalized : undefined;
}
