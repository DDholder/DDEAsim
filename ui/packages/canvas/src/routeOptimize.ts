import { getDocumentObstacleRects } from './geometry.js';
import type { CanvasCommand } from './history.js';
import { getConnectionId } from './model.js';
import { indexSignalSegments } from './signalSegments.js';
import { captureRouteGraphs, withGraphs, type RouteEditContext } from './routeEdit.js';
import { normalizeRoutePath, reshapeRoutePath, sameRoutePoint, validRouteShape } from './routeGeometry.js';
import { buildRouteGraph, cloneRouteGraph, routeGraphWirePaths, shapeOptions,
  type RouteGraph, type RoutePin } from './routeGraph.js';
import { normalizeRouteGraph, validTopology } from './routeTopology.js';
import { simplifyOrthogonalPath } from './routing.js';
import type { ConnectionEndpoint, Point, Rect, SchematicDocument } from './types.js';

export type RouteAction = 'tidy' | 'reroute';
export type RouteScope = 'wire' | 'network' | 'sheet';
export interface RoutePreview {
  command?: CanvasCommand;
  changed: string[];
  preserved: string[];
  branches: string[];
  candidates: number;
}
const terminal = (ep: ConnectionEndpoint) => 'term:' + (ep.componentId ?? ep.instanceId) + '.' + ep.portId;

function connectivity(graph: RouteGraph) {
  const neighbors = new Map(graph.nodes.map(n => [n.id, new Set<string>()]));
  for (const edge of graph.edges) {
    neighbors.get(edge.from)!.add(edge.to);
    neighbors.get(edge.to)!.add(edge.from);
  }
  const seen = new Set<string>(), groups: string[] = [];
  const pins = new Map(graph.nodes.map(n => [n.id, n.pins]));
  for (const node of graph.nodes) {
    if (seen.has(node.id)) continue;
    const pending = [node.id], terminals: string[] = [];
    while (pending.length) {
      const id = pending.pop()!;
      if (seen.has(id)) continue;
      seen.add(id);
      terminals.push(...pins.get(id)!);
      for (const neighbor of neighbors.get(id)!) pending.push(neighbor);
    }
    groups.push(JSON.stringify(terminals.sort()));
  }
  return { signature: JSON.stringify(groups.sort()), groups: groups.length,
    cycles: graph.edges.length - graph.nodes.length + groups.length };
}

type Segment = { axis: 'x' | 'y'; at: number; lo: number; hi: number };
function segments(graph: RouteGraph): Segment[] {
  return graph.edges.flatMap(e => e.path.slice(1).map((b, i) => {
    const a = e.path[i], axis = a.x === b.x ? 'x' : 'y', along = axis === 'x' ? 'y' : 'x';
    return { axis, at: a[axis], lo: Math.min(a[along], b[along]), hi: Math.max(a[along], b[along]) };
  }));
}

/** 同一份几何只计一次。异网共线覆盖最不利，其后比较交叉、折弯、平行间距和线长。 */
function cost(graph: RouteGraph, outside: readonly Segment[]) {
  const own = segments(graph);
  let overlap = 0, crossings = 0, close = 0, length = 0;
  for (let i = 0; i < own.length; i++) {
    const a = own[i];
    length += a.hi - a.lo;
    const compare = (b: Segment) => {
      if (a.axis !== b.axis) {
        if (a.lo < b.at && b.at < a.hi && b.lo < a.at && a.at < b.hi) crossings++;
      } else if (a.lo < b.hi && b.lo < a.hi) {
        if (a.at === b.at) overlap++;
        else if (Math.abs(a.at - b.at) < 8) close++;
      }
    };
    for (let j = 0; j < i; j++) compare(own[j]);
    for (const b of outside) compare(b);
  }
  const bends = graph.edges.reduce((n, e) => n + e.path.length - 2, 0);
  return [overlap, crossings, bends, close, length];
}

const better = (a: number[], b: number[]) => {
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return a[i] < b[i];
  return false;
};

function localCandidate(source: RouteGraph, action: RouteAction, obstacles: Rect[], selected?: string) {
  const graph = cloneRouteGraph(source);
  const changed = new Set<string>();
  for (const edge of graph.edges) {
    if (selected && edge.id !== selected) continue;
    if (edge.from === edge.to) continue;
    const start = edge.path[0], end = edge.path.at(-1)!;
    const shape = shapeOptions(source, edge, obstacles);
    const next = action === 'tidy'
      ? normalizeRoutePath(edge.path, { ...shape, protectedAxes: edge.manualAxes })
      : reshapeRoutePath([start, end], start, end, shape);
    if (!next || !validRouteShape(next, shape) || (edge.path.length === next.length &&
        edge.path.every((p, i) => sameRoutePoint(p, next[i])))) continue;
    if (action === 'reroute') {
      delete edge.manual;
      delete edge.manualAxes;
    }
    changed.add(edge.id);
    edge.path = next;
  }
  if (!changed.size) return;
  const normalized = normalizeRouteGraph(graph);
  // 逐支整理必须原样保留接点、外部几何和全部来源，不能靠重新分段越过选择边界。
  if (normalized.edges.length !== graph.edges.length || normalized.nodes.length !== graph.nodes.length) return;
  const existing = new Map(normalized.edges.map(e => [e.id, e]));
  for (const e of graph.edges) {
    const next = existing.get(e.id);
    if (next?.from !== e.from || next.to !== e.to || JSON.stringify(next.owners) !== JSON.stringify(e.owners)) return;
  }
  return normalized;
}

type Pair = { id: string; wireId?: string; start: RoutePin; end: RoutePin };
function pairsFor(graph: RouteGraph, document: SchematicDocument): Pair[] {
  const pins = new Map(graph.pins.map(p => [p.id, p])), pairs: Pair[] = [];
  const remaining = new Set(routeGraphWirePaths(graph).keys());
  for (const [index, c] of (document.connections ?? []).entries()) {
    const id = getConnectionId(c, index);
    if (!remaining.delete(id)) continue;
    const start = pins.get(terminal(c.from)), end = pins.get(terminal(c.to));
    if (!start || !end) return [];
    pairs.push({ id, wireId: id, start, end });
  }
  if (remaining.size) return [];
  if (graph.key.startsWith('signal:')) return pairs;
  // 电网可含由节点名生成的母线。已有显式连接先保留，再给每个独立端子组补一条引线。
  const groups = new Map(graph.pins.map(p => [p.id, p.id]));
  const join = (a: RoutePin, b: RoutePin) => {
    const x = groups.get(a.id)!, y = groups.get(b.id)!;
    if (x === y) return false;
    for (const [key, value] of groups) if (value === y) groups.set(key, x);
    return true;
  };
  for (const pair of pairs) join(pair.start, pair.end);
  const start = pairs[0]?.start ?? graph.pins[0];
  for (const end of graph.pins) if (join(start, end)) {
    pairs.push({ id: 'segment:' + graph.key.slice('electrical:'.length) + ':route:' + end.id, start, end });
  }
  return pairs;
}

type Track = { axis: 'x' | 'y'; value: number };
function treeCandidate(graph: RouteGraph, pairs: Pair[], obstacles: Rect[], track?: Track) {
  const paths: { id: string; wireId?: string; path: Point[] }[] = [];
  for (const { id, wireId, start, end } of pairs) {
    const a = start.point, b = end.point;
    const shape = { startSide: start.side, endSide: end.side, obstacles };
    const path = track
      ? simplifyOrthogonalPath([a, { ...a, [track.axis]: track.value }, { ...b, [track.axis]: track.value }, b], 0)
      : reshapeRoutePath([a, b], a, b, shape);
    if (!path || !validRouteShape(path, shape)) return;
    paths.push({ id, wireId, path });
  }
  const tree = buildRouteGraph(graph.key, graph.signature, graph.pins, paths);
  if (!validTopology(tree)) return;
  const projected = routeGraphWirePaths(tree);
  for (const { wireId, start, end } of pairs) if (wireId) {
    const path = projected.get(wireId);
    if (!path || !sameRoutePoint(path[0], start.point) || !sameRoutePoint(path.at(-1)!, end.point)) return;
  }
  return tree;
}

function tracks(graph: RouteGraph) {
  const result: Track[] = [];
  for (const axis of ['x', 'y'] as const) {
    const values = graph.pins.map(p => p.point[axis]).sort((a, b) => a - b);
    const lo = values[0], hi = values.at(-1)!;
    const median = (values[Math.floor((values.length - 1) / 2)] + values[Math.floor(values.length / 2)]) / 2;
    for (const value of new Set([median, (lo + hi) / 2, lo + 12, hi - 12, lo - 12, hi + 12])) result.push({ axis, value });
  }
  return result;
}

/** 数值信号按完整的有向路径统计。电气网络无固有方向，固定同一个参考端子后比较每个分叉下的端子集合。 */
function sharedTargets(graph: RouteGraph, doc: SchematicDocument) {
  const sets = new Set<string>();
  if (graph.key.startsWith('signal:')) {
    const ids = new Set(routeGraphWirePaths(graph).keys());
    const group = (doc.connections ?? []).map((connection, i) => ({ connection, id: getConnectionId(connection, i) }))
      .filter(item => ids.has(item.id));
    if (!group.length) return [];
    const labels = new Map(group.map(({ id, connection }) => [id, terminal(connection.to).slice(5)]));
    for (const e of indexSignalSegments(graph, group).values()) {
      const names = [...new Set(e.wireIds.map(id => labels.get(id) ?? id))].sort();
      if (names.length > 1) sets.add(names.join('、'));
    }
  } else {
    const rootPin = graph.pins.map(p => p.id).sort()[0];
    const root = graph.nodes.find(n => n.pins.includes(rootPin));
    if (!root) return [];
    const nodes = new Map(graph.nodes.map(n => [n.id, n]));
    const subtrees = new Map(graph.nodes.map(n => [n.id, n.pins.map(p => p.startsWith('term:') ? p.slice(5) : p)]));
    const parent = new Map<string, string>(), order = [root.id];
    for (const id of order) {
      for (const e of graph.edges) {
        const other = e.from === id ? e.to : e.to === id ? e.from : undefined;
        if (other && other !== root.id && nodes.has(other) && !parent.has(other)) {
          parent.set(other, id);
          order.push(other);
        }
      }
    }
    for (const id of order.reverse()) {
      const upstream = parent.get(id);
      if (!upstream) continue;
      const names = subtrees.get(id)!;
      if (names.length > 1) sets.add(names.sort().join('、'));
      subtrees.get(upstream)!.push(...names);
    }
  }
  return [...sets].sort();
}

export function planRouteAction(context: RouteEditContext, action: RouteAction, scope: RouteScope,
  selected?: string): RoutePreview {
  const doc = context.document;
  const preview: RoutePreview = { changed: [], preserved: [], branches: [], candidates: 0 };
  const all = captureRouteGraphs(context);
  const outside = new Map([...all].map(([k, g]) => [k, segments(g)]));
  const changes = new Map<string, RouteGraph>();
  const obstacles = getDocumentObstacleRects(doc);
  for (const [key, source] of all) {
    const edge = selected && (source.edges.find(e => e.id === selected) ??
      source.edges.find(e => e.wireIds?.includes(selected)));
    if (scope !== 'sheet' && !edge) continue;
    const name = key.slice(key.indexOf(':') + 1);
    if (!validTopology(source)) { preview.preserved.push(name + '（布局需核查）'); continue; }
    const blocked = [...outside].flatMap(([other, parts]) => other === key ? [] : parts);
    const topology = connectivity(source);
    let best = source, score = cost(source, blocked);
    const consider = (candidate?: RouteGraph) => {
      preview.candidates++;
      if (!candidate || !validTopology(candidate)) return;
      const check = connectivity(candidate);
      if (topology.cycles !== check.cycles || topology.signature !== check.signature) return;
      const next = cost(candidate, blocked);
      if (better(next, score)) { best = candidate; score = next; }
    };
    consider(localCandidate(source, action, obstacles, scope === 'wire' && edge ? edge.id : undefined));
    if (action === 'reroute' && scope !== 'wire' && !source.ground && !source.nodes.some(n => n.locked) &&
        topology.cycles === 0 && topology.groups === 1 && source.pins.length >= 2) {
      const pairs = pairsFor(source, doc);
      if (pairs.length) {
        consider(treeCandidate(source, pairs, obstacles));
        for (const track of tracks(source)) consider(treeCandidate(source, pairs, obstacles, track));
      }
    }
    if (best === source) {
      preview.preserved.push(name);
      continue;
    }
    const regrouped = action === 'reroute' && scope !== 'wire' && topology.cycles === 0;
    const before = regrouped ? sharedTargets(source, doc) : [];
    const after = regrouped ? sharedTargets(best, doc) : [];
    if (before.join('|') !== after.join('|')) {
      preview.branches.push(name + ' 共用主干从「' + (before.join(' / ') || '无') + '」变为「' + (after.join(' / ') || '无') + '」');
    }
    preview.changed.push(name);
    changes.set(key, best);
    outside.set(key, segments(best));
  }
  for (const net of doc.view?.openNets ?? []) if (scope === 'sheet') preview.preserved.push(net.netId + '（断口）');
  if (!changes.size) return preview;
  let previous: SchematicDocument | undefined;
  preview.command = {
    category: 'view', label: action === 'tidy' ? '整理走线' : '重新布线',
    apply(base) {
      previous = base;
      return withGraphs(base, changes, all);
    },
    revert: base => previous ?? base,
  };
  return preview;
}
