import type { RouteEdge, RouteGraph, RouteNode } from './routeGraph.js';
import type { Point } from './types.js';

type Owner = NonNullable<RouteEdge['owners']>[number];
const same = (p: Point, q: Point) => p.x === q.x && p.y === q.y;
const finite = (p: Point) => Number.isFinite(p?.x) && Number.isFinite(p?.y);
const key = (p: Point) => `${p.x},${p.y}`;
const compare = (a: string, b: string) => a < b ? -1 : a > b ? 1 : 0;
const source = (o: Owner) => o.wireId === undefined ? `path:${o.id}` : `wire:${o.wireId}`;

interface Vertex {
  point: Point;
  node?: RouteNode;
  row: number;
  column: number;
  directions: number;
  stop: boolean;
}

/** 仅登记端点、拐点和显式锚点。水平、竖直段内部的普通十字不会产生事件。 */
class Vertices {
  readonly points = new Map<string, Vertex>();
  private rows = new Map<number, Vertex[]>();
  private columns = new Map<number, Vertex[]>();

  at(point: Point): Vertex {
    const name = key(point);
    const old = this.points.get(name);
    if (old) return old;
    const vertex: Vertex = { point: { ...point }, row: 0, column: 0, directions: 0, stop: false };
    this.points.set(name, vertex);
    const row = this.rows.get(point.y);
    if (row) row.push(vertex);
    else this.rows.set(point.y, [vertex]);
    const column = this.columns.get(point.x);
    if (column) column.push(vertex);
    else this.columns.set(point.x, [vertex]);
    return vertex;
  }

  index() {
    for (const row of this.rows.values()) {
      row.sort((a, b) => a.point.x - b.point.x);
      row.forEach((v, i) => { v.row = i; });
    }
    for (const column of this.columns.values()) {
      column.sort((a, b) => a.point.y - b.point.y);
      column.forEach((v, i) => { v.column = i; });
    }
  }

  /** 沿原方向只访问被覆盖的原子区间，总计 O(n log n + k)，k 含各来源的实际经过次数。 */
  split(path: Vertex[]): Vertex[] {
    const out = [path[0]];
    for (let i = 1; i < path.length; i++) {
      const a = path[i - 1], b = path[i];
      const horizontal = a.point.y === b.point.y;
      const line = horizontal ? this.rows.get(a.point.y)! : this.columns.get(a.point.x)!;
      const axis = horizontal ? 'row' : 'column';
      const step = a[axis] < b[axis] ? 1 : -1;
      const forward = horizontal ? 1 : 4, backward = forward << 1;
      for (let j = a[axis]; j !== b[axis]; j += step) {
        line[j].directions |= step > 0 ? forward : backward;
        line[j + step].directions |= step > 0 ? backward : forward;
        out.push(line[j + step]);
      }
    }
    return out;
  }
}

// 同向直通的中间采样点没有接合含义；折返端点仍是区间边界。
function corners(path: Point[]): Point[] {
  const out: Point[] = [];
  for (const p of path) {
    const a = out.at(-2), b = out.at(-1);
    if (b && same(p, b)) continue;
    if (a && b && ((a.x === b.x && b.x === p.x && (a.y < b.y) === (b.y < p.y)) ||
        (a.y === b.y && b.y === p.y && (a.x < b.x) === (b.x < p.x)))) out.pop();
    out.push(p);
  }
  return out;
}

function uniqueId(base: string, taken: Set<string>): string {
  let id = base;
  for (let i = 1; taken.has(id); i++) id = `${base}:${i}`;
  taken.add(id);
  return id;
}

function owners(edge: RouteEdge, rank: number): Owner[] {
  if (edge.owners?.length) return edge.owners;
  // 旧版已拆分的路径采用数组中的原始行进顺序。
  return (edge.wireIds?.length ? edge.wireIds : [edge.wireId]).map(wireId => ({
    id: edge.id, ...(wireId !== undefined && { wireId }), order: rank, reverse: false,
  }));
}

interface Stroke { edge: RouteEdge; path: Vertex[]; owners: Owner[]; split: boolean }
interface Passage { owner: Owner; offset: number }
const onAxis = (path: Point[], axis: 'x' | 'y', value: number) =>
  path.some((p, i) => i > 0 && p[axis] === value && path[i - 1][axis] === value);

/**
 * 只在单个允许接合的路由域内规范化。没有距离阈值、寻路、消环或坐标吸附。
 * 先按精确坐标分割，再把同一组来源连续经过的普通转角收回手势使用的折线。
 */
export function normalizeRouteGraph(graph: RouteGraph): RouteGraph {
  const vertices = new Vertices();
  const taps = new Set(Object.values(graph.taps));
  const priority = (n: RouteNode) => (n.pins.length ? 4 : 0) + (n.locked ? 2 : 0) + (taps.has(n.id) ? 1 : 0);
  const oldNodes = new Map<string, Vertex>();
  const ids = new Set<string>();
  for (const n of graph.nodes) {
    const v = vertices.at(n.point);
    const prev = v.node;
    if (!prev) {
      v.node = { ...n, point: v.point, pins: [...n.pins] };
    } else {
      if (priority(n) > priority(prev) || (priority(n) === priority(prev) && n.id < prev.id)) prev.id = n.id;
      if (n.locked) prev.locked = true;
      if (n.manualAxis) prev.manualAxis = prev.manualAxis && prev.manualAxis !== n.manualAxis ? 'both' : n.manualAxis;
      prev.pins = [...new Set([...prev.pins, ...n.pins])].sort();
    }
    v.stop = true;
    oldNodes.set(n.id, v);
    ids.add(n.id);
  }
  const strokes: Stroke[] = [];
  const edgeIds = new Set(graph.edges.map(e => e.id));
  // 只有输入重复列出 ID 时才生成指纹。按整次有向输入去重，保留同一条路径中的真实折返。
  const repeated = edgeIds.size === graph.edges.length ? undefined : new Set<string>();
  for (const [i, edge] of graph.edges.entries()) {
    const points = corners(edge.path);
    if (points.some((p, j) => !finite(p) || (j && p.x !== points[j - 1].x && p.y !== points[j - 1].y))) {
      return { ...graph, version: 2 };
    }
    if (points.length < 2) continue;
    const path = points.map(p => vertices.at(p));
    path[0].stop = path.at(-1)!.stop = true;
    let traversal = owners(edge, i);
    if (repeated) {
      const signature = JSON.stringify([edge.id, edge.wireId, edge.wireIds, points.map(key),
        edge.owners?.map(o => [o.id, o.wireId, o.order, o.reverse])]);
      if (repeated.has(signature)) traversal = []; // 仍合并重复几何携带的手调轴。
      else repeated.add(signature);
    }
    strokes.push({ edge, path, owners: traversal, split: false });
  }
  vertices.index();
  for (const stroke of strokes) {
    const path = stroke.path = vertices.split(stroke.path);
    for (let i = 1; i + 1 < path.length; i++) {
      if (path[i - 1] === path[i + 1]) path[i].stop = true;
    }
  }
  for (const v of vertices.points.values()) {
    // 左右上下分别占一位，至少三个方向的真实接合点不能折回路径内部。
    if ([7, 11, 13, 14, 15].includes(v.directions)) v.stop = true;
  }

  // 原路径能保留时优先保留其 ID 与方向。分割产生的片段不能抢占已有 ID。
  for (const s of strokes) s.split = s.path.some((v, i) => i > 0 && i < s.path.length - 1 && v.stop);
  strokes.sort((a, b) => Number(a.split) - Number(b.split) || compare(a.edge.id, b.edge.id));
  const pieces = new Map<string, RouteEdge>();
  const bySource = new Map<string, Passage[]>();
  for (const stroke of strokes) {
    const { edge, path } = stroke;
    let start = 0, part = 0;
    for (let i = 1; i < path.length; i++) {
      if (!path[i].stop) continue;
      const first = path[start], last = path[i];
      for (const [v, index] of [[first, start], [last, i]] as const) {
        v.node ??= { id: uniqueId(`junction:${edge.id}:${index}`, ids), point: v.point, pins: [] };
      }
      const points = path.slice(start, i + 1).map(v => v.point);
      const forward = points.map(key).join('|');
      const backward = [...points].reverse().map(key).join('|');
      const identity = forward < backward ? forward : backward;
      let piece = pieces.get(identity);
      if (!piece) {
        const id = start === 0 && i === path.length - 1 ? edge.id : uniqueId(`${edge.id}:part:${part}`, edgeIds);
        piece = { id, from: first.node!.id, to: last.node!.id, path: points.map(p => ({ ...p })), owners: [] };
        pieces.set(identity, piece);
      }
      if (edge.manual && !edge.manualAxes?.length) piece.manual = true;
      for (const { axis, value } of edge.manualAxes ?? []) {
        if (!onAxis(points, axis, value)) continue;
        piece.manual = true;
        const axes = piece.manualAxes ??= [];
        if (!axes.some(a => a.axis === axis && a.value === value)) axes.push({ axis, value });
      }
      const flipped = !same(piece.path[0], points[0]) || !same(piece.path[1], points[1]);
      for (const old of stroke.owners) {
        const owner = { ...old, reverse: old.reverse !== flipped };
        piece.owners!.push(owner);
        const id = source(owner);
        const list = bySource.get(id) ?? [];
        list.push({ owner, offset: old.reverse ? -part : part });
        bySource.set(id, list);
      }
      start = i;
      part++;
    }
  }
  for (const list of bySource.values()) {
    list.sort((a, b) => a.owner.order - b.owner.order || a.offset - b.offset);
    list.forEach(({ owner }, i) => { owner.order = i; });
  }
  const edges = [...pieces.values()].sort((a, b) => compare(a.id, b.id));
  for (const e of edges) {
    e.owners!.sort((a, b) => compare(a.id, b.id) || a.order - b.order || compare(source(a), source(b)));
    const wires = [...new Set(e.owners!.flatMap(o => o.wireId === undefined ? [] : [o.wireId]))];
    if (wires.length) {
      e.wireId = wires[0];
      e.wireIds = wires;
    }
  }
  const nodes = [...vertices.points.values()].flatMap(v => v.node ? [v.node] : []);
  nodes.sort((a, b) => compare(a.id, b.id));
  return { ...graph, version: 2, pins: graph.pins.map(p => ({ ...p, point: { ...p.point } })), nodes, edges,
    taps: Object.fromEntries(Object.entries(graph.taps).map(([id, n]) => [id, oldNodes.get(n)?.node?.id ?? n])),
    ...(graph.ground && { ground: { ...graph.ground } }) };
}

/** 共享几何按每条逻辑导线各自的顺序和方向展开，不依赖边数组顺序。 */
export function topologyWirePaths(graph: RouteGraph): Map<string, Point[]> {
  const paths = new Map<string, { owner: Owner; edge: RouteEdge }[]>();
  for (const [rank, edge] of graph.edges.entries()) {
    for (const owner of owners(edge, rank)) {
      if (owner.wireId === undefined) continue;
      const entries = paths.get(owner.wireId) ?? [];
      entries.push({ owner, edge });
      paths.set(owner.wireId, entries);
    }
  }
  const result = new Map<string, Point[]>();
  for (const [id, entries] of paths) {
    const path: Point[] = [];
    entries.sort((a, b) => a.owner.order - b.owner.order);
    for (const { owner, edge } of entries) {
      const points = owner.reverse ? [...edge.path].reverse() : edge.path;
      if (path.length && !same(path.at(-1)!, points[0])) { path.length = 0; break; }
      for (let i = path.length ? 1 : 0; i < points.length; i++) path.push({ ...points[i] });
    }
    if (path.length) result.set(id, path);
  }
  return result;
}

// v2 的字段严格按已知结构读入。未知约束不能在下一次编辑中被无声丢弃。
function only(...fields: string[]) {
  const names = new Set(fields);
  return (v: unknown) => !!v && typeof v === 'object' && !Array.isArray(v) && Object.keys(v).every(k => names.has(k));
}
const knownGraph = only('version', 'key', 'signature', 'pins', 'nodes', 'edges', 'taps', 'ground');
const knownNode = only('id', 'point', 'pins', 'locked', 'manualAxis');
const knownPin = only('id', 'point', 'side');
const knownEdge = only('id', 'from', 'to', 'path', 'wireId', 'wireIds', 'owners', 'manual', 'manualAxes');
const knownOwner = only('id', 'wireId', 'order', 'reverse');
const knownAxis = only('axis', 'value');
const knownPoint = only('x', 'y');
const validPoint = (p: Point) => knownPoint(p) && finite(p);

/** 检查新版图的自洽性，不对损坏的存档先行修补。签名、模型端口位置另由调用方核对。 */
export function validTopology(graph: RouteGraph): boolean {
  if (!knownGraph(graph) || graph.version !== 2 || typeof graph.key !== 'string' || typeof graph.signature !== 'string' ||
      !Array.isArray(graph.pins) || !Array.isArray(graph.nodes) ||
      !Array.isArray(graph.edges) || !graph.taps || typeof graph.taps !== 'object' || Array.isArray(graph.taps) ||
      (graph.ground !== undefined && !validPoint(graph.ground))) return false;
  const pins = new Map<string, Point>();
  for (const p of graph.pins) {
    if (!knownPin(p) || typeof p.id !== 'string' || pins.has(p.id) || !validPoint(p.point) ||
        (p.side !== undefined && !['left', 'right', 'top', 'bottom'].includes(p.side))) return false;
    pins.set(p.id, p.point);
  }
  const vertices = new Vertices(), nodes = new Map<string, Vertex>();
  for (const node of graph.nodes) {
    if (!knownNode(node) || typeof node.id !== 'string' || nodes.has(node.id) || !validPoint(node.point) || !Array.isArray(node.pins) ||
        (node.manualAxis !== undefined && !['x', 'y', 'both'].includes(node.manualAxis)) ||
        (node.locked !== undefined && typeof node.locked !== 'boolean')) return false;
    const v = vertices.at(node.point);
    if (v.node) return false;
    v.node = node;
    nodes.set(node.id, v);
    for (const id of node.pins) {
      if (!pins.has(id) || !same(pins.get(id)!, node.point)) return false;
      pins.delete(id);
    }
  }
  if (pins.size || Object.values(graph.taps).some(id => !nodes.has(id))) return false;
  const ids = new Set<string>();
  const traversals = new Map<string, Map<number, [string, string]>>();
  const paths: Vertex[][] = [];
  for (const edge of graph.edges) {
    if (!knownEdge(edge) || typeof edge.id !== 'string' || ids.has(edge.id) || !Array.isArray(edge.path) || edge.path.length < 2 ||
        !Array.isArray(edge.owners) || !edge.owners.length ||
        (edge.manual !== undefined && typeof edge.manual !== 'boolean') ||
        (edge.manualAxes !== undefined && !Array.isArray(edge.manualAxes))) return false;
    ids.add(edge.id);
    const path: Vertex[] = [];
    for (const p of edge.path) {
      if (!validPoint(p)) return false;
      path.push(vertices.at(p));
    }
    for (const a of edge.manualAxes ?? []) {
      if (!knownAxis(a) || (a.axis !== 'x' && a.axis !== 'y') || !Number.isFinite(a.value) ||
          !onAxis(edge.path, a.axis, a.value)) return false;
    }
    if (path[0] !== nodes.get(edge.from) || path.at(-1) !== nodes.get(edge.to)) return false;
    paths.push(path);
    const wires = new Set<string>();
    for (const owner of edge.owners) {
      if (!knownOwner(owner) || typeof owner.id !== 'string' || !Number.isSafeInteger(owner.order) || owner.order < 0 ||
          typeof owner.reverse !== 'boolean' || (owner.wireId !== undefined && typeof owner.wireId !== 'string')) return false;
      if (owner.wireId !== undefined) wires.add(owner.wireId);
      const id = source(owner);
      const steps = traversals.get(id) ?? new Map<number, [string, string]>();
      if (steps.has(owner.order)) return false;
      steps.set(owner.order, owner.reverse ? [edge.to, edge.from] : [edge.from, edge.to]);
      traversals.set(id, steps);
    }
    if (edge.wireId !== wires.values().next().value || (edge.wireIds !== undefined && !Array.isArray(edge.wireIds)) ||
        wires.size !== (edge.wireIds?.length ?? 0) || [...wires].some((id, i) => id !== edge.wireIds![i])) return false;
  }
  for (const steps of traversals.values()) {
    let previous: string | undefined;
    for (let i = 0; i < steps.size; i++) {
      const step = steps.get(i);
      if (!step || (i && step[0] !== previous)) return false;
      previous = step[1];
    }
  }
  // 两端必须是坐标索引里的相邻事件，每个原子区间只能占用一次。
  vertices.index();
  for (const path of paths) {
    for (let i = 1; i < path.length; i++) {
      const a = path[i - 1], b = path[i], horizontal = a.point.y === b.point.y;
      if (a === b || (!horizontal && a.point.x !== b.point.x)) return false;
      if (i > 1 && (a.node || a.stop || horizontal === (path[i - 2].point.y === a.point.y))) return false;
      if (i > 1) a.stop = true;
      const axis = horizontal ? 'row' : 'column';
      if (Math.abs(a[axis] - b[axis]) !== 1) return false;
      const first = a[axis] < b[axis] ? a : b, mask = horizontal ? 1 : 4;
      if (first.directions & mask) return false;
      first.directions |= mask;
    }
  }
  return true;
}
