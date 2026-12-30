import {
  distancePointToSegment, findWorldPortForEndpoint, getDocumentObstacleRects,
  nearestPath, type WorldPortInfo,
} from './geometry.js';
import { getConnectionId } from './model.js';
import { isPwmTerminal } from './portRules.js';
import { isWiringV2 } from './library.js';
import { routeOrthogonalWire, type RouteOptions } from './routing.js';
import { buildRouteGraph, electricalRouteKey, electricalRouteSignature, readRouteGraph, routeGraphJunctions, routeGraphWirePaths, type RouteGraph } from './routeGraph.js';
import { graphLayout, segmentWireIds, splitGraph, validWireGraph, wireGraph, type WireGraph } from './wireSegments.js';
import type { CircuitValidationResult, ConnectionDecl, ElectricalNet, NetRouteLayout, Point, Rect, SchematicDocument, ViewportState } from './types.js';

export interface NetDrawing {
  netId: string;
  branches: Point[][];
  junctions: Point[];
  ground?: Point;
  separateGroundLead?: boolean;
}

/** 只记录自动生成的功率线。表笔、可滑动的抽头和自定义折线仍在其上独立投影。 */
export interface NetRouteBase {
  pins: WorldPortInfo[];
  edges: [WorldPortInfo, WorldPortInfo][];
  branches: Point[][];
  rail: boolean;
  ground?: Point;
}

export function routeSignature({ pins, edges }: Pick<NetRouteBase, 'pins' | 'edges'>) {
  const key = (p: WorldPortInfo) => [p.resolved.ownerId, p.resolved.port.portId];
  return JSON.stringify([pins.map(p => [...key(p), p.position.x, p.position.y, p.side]),
    edges.map(pair => pair.map(key))]);
}

function matchesRoute(layout: NetRouteLayout | undefined, base: Pick<NetRouteBase, 'pins' | 'edges'>): layout is NetRouteLayout {
  const point = (p: Point) => Number.isFinite(p?.x) && Number.isFinite(p?.y);
  return !!layout && layout.signature === routeSignature(base) &&
    (!layout.ground || point(layout.ground)) && typeof layout.rail === 'boolean' &&
    Array.isArray(layout.branches) && layout.branches.length > 0 &&
    layout.branches.every(path => Array.isArray(path) && path.length >= 2 && path.every(point));
}

/** 按端点字典序生成稳定的派生电气段键，跨重绘与增删支路不漂移，器件移位后自动失效。 */
export function derivedWireKey(netId: string, a: Point, b: Point): string {
  const ka = `${a.x},${a.y}`, kb = `${b.x},${b.y}`;
  return ka <= kb ? `net:${netId}:${ka}|${kb}` : `net:${netId}:${kb}|${ka}`;
}

function samePoint(a: Point, b: Point, eps = 1e-4): boolean {
  return Math.abs(a.x - b.x) <= eps && Math.abs(a.y - b.y) <= eps;
}

export type TapHit = { tap: Point; horizontal: boolean; target: { path: readonly Point[] } };

/** 只有从已有线段内部引出时才优先垂直离开，避免实际分叉沿宿主导线漂移。 */
export function tapExitAxis({ tap, horizontal, target }: TapHit) {
  if (samePoint(tap, target.path[0]) || samePoint(tap, target.path.at(-1)!)) return;
  return horizontal ? 'y' : 'x';
}

/** 读取并校验自定义折线：起止点必须与当前基准路径匹配（允许正反方向）。 */
export function resolveCustomPath(
  doc: SchematicDocument,
  key: string,
  basePath: readonly Point[],
): Point[] | undefined {
  const custom = doc.view?.wires[key]?.waypoints;
  if (!custom || custom.length < 2 || basePath.length < 2) return undefined;
  const start = basePath[0], end = basePath[basePath.length - 1];
  const direct = samePoint(custom[0], start) && samePoint(custom.at(-1)!, end);
  if (!direct && !(samePoint(custom[0], end) && samePoint(custom.at(-1)!, start))) return;
  const path = (direct ? custom : [...custom].reverse()).map(p => ({ x: p.x, y: p.y }));
  // 旧端点的微小尾差仅在已确定附着身份后吸收到端子或抽头，禁止生成伪分叉。
  path[0] = { ...start };
  path[path.length - 1] = { ...end };
  return path;
}

// 只在同一网络上判断支路汇合。交叉的两个独立网络永远不产生结点。
function junctions(paths: Point[][]): Point[] {
  // 投影和手动折线的端点可能有浮点尾差，判断走向与判断点在线段上使用相同容差。
  const eps = 1e-6;
  const direction = (delta: number) => Math.abs(delta) <= eps ? 0 : Math.sign(delta);
  // 旧布局的同轴中间点只是采样点，不能把两条线的内部交叉提升为四通。
  const points = new Map(paths.flatMap(path => path.filter((p, i) => {
    if (!i || i === path.length - 1) return true;
    const a = path[i - 1], b = path[i + 1];
    return !(Math.abs(a.x - p.x) <= eps && Math.abs(b.x - p.x) <= eps ||
      Math.abs(a.y - p.y) <= eps && Math.abs(b.y - p.y) <= eps);
  })).map(p => [`${p.x},${p.y}`, p]));
  return [...points.values()].filter(p => {
    const directions = new Set<string>();
    for (const path of paths) {
      for (let i = 1; i < path.length; i++) {
        const a = path[i - 1], b = path[i];
        if (distancePointToSegment(p, a, b) > eps) continue;
        for (const end of [a, b]) {
          const dx = direction(end.x - p.x), dy = direction(end.y - p.y);
          if (dx || dy) directions.add(`${dx},${dy}`);
        }
      }
    }
    return directions.size >= 3;
  });
}

function obstructed(a: Point, b: Point, obstacles: Rect[]): boolean {
  return obstacles.some(r => Math.min(a.x, b.x) < r.x + r.width && Math.max(a.x, b.x) > r.x &&
    Math.min(a.y, b.y) < r.y + r.height && Math.max(a.y, b.y) > r.y);
}

// 零宽矩形没有内部。避让量只用于第一次搜索，不能把相邻导线或引脚当成不可穿过的实体。
function lineObstacles(points: Point[]): Rect[] {
  return points.slice(1).map((b, i) => {
    const a = points[i];
    return { x: Math.min(a.x, b.x) - 0.5, y: Math.min(a.y, b.y) - 0.5,
      width: Math.abs(a.x - b.x) + 1, height: Math.abs(a.y - b.y) + 1 };
  });
}

// 去掉与同一母线重合的首段，只保留真实引线。整个操作只改变显示路径。
function trimLead(path: Point[], rail: Point[][]): void {
  if (path.length < 3) return;
  const [start, end] = path;
  const horizontal = start.y === end.y;
  const axis = horizontal ? 'x' : 'y';
  for (const [a, b] of rail) {
    if ((a.y === b.y) !== horizontal || distancePointToSegment(start, a, b) > 1e-6) continue;
    const position = Math.max(Math.min(a[axis], b[axis]), Math.min(end[axis], Math.max(a[axis], b[axis])));
    if (position === end[axis]) path.shift();
    else path[0] = { ...start, [axis]: position };
    return;
  }
}

// 尝试既有母线排布，失败时仍按普通接点布线。两端已对齐时允许直接沿符号边界连接。
function bus(pins: WorldPortInfo[], obstacles: Rect[]): Point[][] | undefined {
  if (pins.length === 2) {
    const [a, b] = pins.map(p => p.position);
    if (a.y === b.y && a.x !== b.x && !obstructed(a, b, obstacles)) return [[a, b]];
  }
  const bottom = pins.filter(p => p.side === 'bottom');
  const top = pins.filter(p => p.side === 'top');
  const horizontal = pins.filter(p => p.side === 'left' || p.side === 'right');
  const y = horizontal[0]?.position.y ?? (bottom.length
    ? Math.max(...bottom.map(p => p.position.y)) + 36
    : Math.min(...top.map(p => p.position.y)) - 36);
  const left = { x: Math.min(...pins.map(p => p.position.x)), y };
  const right = { x: Math.max(...pins.map(p => p.position.x)), y };
  if (left.x === right.x || horizontal.some(p => p.position.y !== y ||
      p.position.x !== (p.side === 'left' ? right.x : left.x)) ||
      top.some(p => p.position.y < y) || bottom.some(p => p.position.y > y)) return;
  const paths = [[left, right]];
  for (const { position } of pins) {
    if (position.y !== y) paths.push([position, { x: position.x, y }]);
  }
  if (!paths.some(([a, b]) => obstructed(a, b, obstacles))) return paths;
}

// 仅连接显式边尚未连通的端子组。所有派生路径只是视图，不加入文档或可删除连线集合。
function bridgeGroups(pins: WorldPortInfo[], edges: [WorldPortInfo, WorldPortInfo][], obstacles: Rect[]): Point[][] {
  const groups = new Map(pins.map(p => [p, new Set([p])]));
  function join(a: WorldPortInfo, b: WorldPortInfo) {
    const group = groups.get(a)!;
    for (const p of groups.get(b)!) {
      group.add(p);
      groups.set(p, group);
    }
  }
  for (const [a, b] of edges) join(a, b);
  const result: Point[][] = [];
  // 旧工程可能把一个端子盖在别的元件内部。它仍属于原网，但不能让它成为其余端子的唯一起点。
  const visible = pins.filter(p => !obstructed(p.position, p.position, obstacles));
  if (visible.length < 2) return result;
  const tree = groups.get(visible[0])!;
  const remaining = new Map(visible.map(p => [p, { from: visible[0], distance: Infinity }]));
  const usable = new Set(visible);
  let frontier = [...tree].filter(p => usable.has(p));
  while (remaining.size) {
    for (const p of frontier) remaining.delete(p);
    let distance = Infinity, start = visible[0], end = visible[0];
    for (const [p, best] of remaining) {
      for (const from of frontier) {
        const d = Math.abs(from.position.x - p.position.x) + Math.abs(from.position.y - p.position.y);
        if (d < best.distance) Object.assign(best, { from, distance: d });
      }
      if (best.distance < distance) {
        distance = best.distance;
        start = best.from;
        end = p;
      }
    }
    if (!Number.isFinite(distance)) break;
    const path = routeOrthogonalWire({ start: start.position, startSide: start.side,
      end: end.position, endSide: end.side, obstacles, obstaclePadding: 8 });
    if (path.length >= 2) result.push(path);
    else if (!samePoint(start.position, end.position)) {
      // 叠放元件可能遮住某个端点。跳过无法到达的候选，不把空路径当作组间连接。
      remaining.delete(end);
      frontier = [];
      continue;
    }
    frontier = [...groups.get(end)!].filter(p => usable.has(p));
    join(start, end);
  }
  return result;
}

/** 冻结实际导体及其来源和端点身份。断开后，即使导线移动到相同坐标，也不能增加连接。 */
export function frozenWireGraph(netId: string, graph: RouteGraph): WireGraph {
  const pins = new Map(graph.nodes.flatMap(n => n.pins.map(pin => [pin, n] as const)));
  const ground = graph.ground && { x: graph.ground.x, y: graph.ground.y + 24 };
  const groundNode = ground && graph.nodes.find(n => samePoint(n.point, ground));
  return {
    netId, removed: [],
    pins: graph.pins.map(p => ({ key: p.id, point: pins.get(p.id)?.point ?? p.point, nodeId: pins.get(p.id)?.id })),
    segments: graph.edges.map(e => ({ key: e.id, from: e.from, to: e.to, path: e.path,
      wireId: e.wireId, ...(e.wireIds?.length && { wireIds: [...e.wireIds] }) })),
    ...(groundNode && { ground: groundNode.point, groundNodeId: groundNode.id }),
  };
}

export function buildCircuitScene(doc: SchematicDocument, circuit: CircuitValidationResult,
  ports: WorldPortInfo[], wirePaths: ReadonlyMap<string, Point[]>) {
  const obstacles = getDocumentObstacleRects(doc);
  const physical = new Map(ports.filter(p => p.resolved.role === 'terminal')
    .map(p => [`term:${p.resolved.ownerId}.${p.resolved.port.portId}`, p]));
  const explicit = new Map((doc.connections ?? []).map((c, i) => [getConnectionId(c, i), c]));
  const networks: NetDrawing[] = [];
  const routeBases = new Map<string, NetRouteBase>();
  const conductors: { key: string; layoutKey: string; netId: string; source: WorldPortInfo; path: Point[]; id?: string; graph: WireGraph }[] = [];
  const spurParents = new Map<string, { paths: Point[][]; reversed: boolean; netId: string }>();
  const hiddenWires = new Set<string>();
  const openPins = new Set<string>();
  const gaps: { graph: WireGraph; key: string; a: Point; b: Point }[] = [];
  const electricalTaps = new Map<string, Point>();
  const pinNets = new Map<string, string>();
  const connected = new Set<WorldPortInfo>();
  const projectedPaths = new Map<string, Point[]>();
  const fullLeads = new Map<string, Point[]>();
  const routeGraphs = new Map<string, RouteGraph>();
  // 仅复用仍匹配端点的折线。移动时端点和布局由同一条命令更新。
  function setPath(id: string, path: Point[]) {
    const route = resolveCustomPath(doc, id, path) ?? path;
    projectedPaths.set(id, route);
    return route;
  }
  const positivePaths = new Map<string, Point[]>();
  function voltagePath(supplyId: string, returning: boolean, options: RouteOptions) {
    // 正极若贴着符号边界走线，也不能优先穿过负极端子。回线再尽量避开正极线。
    const positive = returning && positivePaths.get(supplyId);
    const avoid = positive ? lineObstacles(positive) : ports.filter(p => p.resolved.ownerId === supplyId &&
      !samePoint(p.position, options.start) && !samePoint(p.position, options.end)).map(({ position: p }) =>
        ({ x: p.x - 0.5, y: p.y - 0.5, width: 1, height: 1 }));
    const path = routeOrthogonalWire({ ...options, obstacles: [...obstacles, ...avoid], obstaclePadding: positive ? 10 : 6 });
    return path.length || !avoid.length ? path : routeOrthogonalWire({ ...options, obstacles, obstaclePadding: 6 });
  }
  let driveCount = 0, refCount = 0, sampleCount = 0;
  const v2 = isWiringV2(doc);
  const types = new Map(doc.components?.map(c => [c.id, c.type]));
  const instances = new Set(doc.instances?.map(i => i.instanceId));
  if (explicit.size) {
    // 先走正极，再把已布的正极线作为负极线的障碍，避免拖动或更换电源后两极重叠。
    const isMeter = (ep: ConnectionDecl['from']) =>
      types.get(ep.componentId ?? ep.instanceId) === 'MeasurementProbe' && ['p', 'n'].includes(ep.portId);
    const isReturn = (c: ConnectionDecl) => [c.from, c.to].some(p => p.portId === 'ref' || (p.portId === 'n' && isMeter(p)));
    for (const [id, conn] of [...explicit].sort(([, a], [, b]) => +isReturn(a) - +isReturn(b))) {
      const source = conn.from.componentId ?? conn.from.instanceId;
      const target = conn.to.componentId ?? conn.to.instanceId;
      if (types.get(source) === 'MeasurementProbe' && conn.from.portId === 'out' && instances.has(target)) sampleCount++;
      const input = types.get(target) === 'PWM' && conn.to.portId === 'in';
      const reverse = isPwmTerminal(types.get(target), conn.to.portId) || isMeter(conn.to);
      const [supply, device] = reverse ? [conn.to, conn.from] : [conn.from, conn.to];
      const meter = isMeter(supply);
      const voltage = (meter || isPwmTerminal(types.get(reverse ? target : source), supply.portId)) &&
        physical.has(`term:${reverse ? source : target}.${device.portId}`);
      if (!input && !voltage) continue;
      if (voltage && supply.portId === 'out' && device.portId === 'drive') driveCount++;
      if (voltage && supply.portId === 'ref') refCount++;
      const start = findWorldPortForEndpoint(ports, conn.from);
      const end = findWorldPortForEndpoint(ports, conn.to);
      if (!start || !end) continue;
      // 表笔和脉冲电压源的两极应分开布线，避免共用同一段折线。
      const supplyId = reverse ? target : source;
      const returning = supply.portId === (meter ? 'n' : 'ref');
      const options = { start: start.position, startSide: start.side, end: end.position, endSide: end.side };
      const route = resolveCustomPath(doc, id, [start.position, end.position]) ??
        (voltage ? voltagePath(supplyId, returning, options) : routeOrthogonalWire({ ...options, obstacles, obstaclePadding: 6 }));
      projectedPaths.set(id, route);
      if (voltage && !returning && route.length >= 2) positivePaths.set(supplyId, route);
    }
  }
  // 断线期间按保留下来的图边绘制，不对断开的两侧各自重新生成母线。
  const openNets = doc.view?.openNets;
  for (const graph of Array.isArray(openNets) ? openNets : []) {
    if (!validWireGraph(graph)) continue;
    const split = splitGraph(graph);
    const fallback = graph.pins.map(p => physical.get(p.key)).find(p => !!p);
    if (!fallback) continue;
    for (const segment of graph.segments) for (const id of segmentWireIds(segment)) hiddenWires.add(id);
    for (const [pin, node] of split.terminals) {
      openPins.add(pin);
      pinNets.set(pin, node);
    }
    const { position, layout } = graphLayout(graph, physical);
    for (const gap of split.gaps) gaps.push({ key: gap.key, a: position(gap.a, gap.from), b: position(gap.b, gap.to), graph });
    const groups = new Map<string, Point[][]>();
    if (graph.ground) groups.set('0', []);
    for (const segment of split.remaining) {
      const node = split.group(segment.path[0], segment.from);
      const source = graph.pins.find(p => split.terminals.get(p.key) === node);
      const paths = groups.get(node) ?? [];
      const rawPath = layout(segment);
      const isUnsplitExplicit = !!segment.wireId && segment.key === segment.wireId;
      const layoutKey = isUnsplitExplicit
        ? segment.wireId!
        : derivedWireKey(graph.netId, rawPath[0], rawPath[rawPath.length - 1]);
      const path = segment.from ? rawPath : resolveCustomPath(doc, layoutKey, rawPath) ?? rawPath;
      paths.push(path);
      groups.set(node, paths);
      conductors.push({ key: segment.key, layoutKey, graph, netId: node, path, id: segment.wireId,
        source: (source && physical.get(source.key)) ?? fallback });
    }
    for (const [node, branches] of groups) {
      const ground = node === '0' && graph.ground ? { x: graph.ground.x, y: graph.ground.y - 24 } : undefined;
      const vertices = new Map<string, { point: Point; arms: Set<string> }>();
      let index = 0;
      for (const s of split.remaining) {
        if (split.group(s.path[0], s.from) !== node) continue;
        const path = branches[index++];
        for (const [id, p, q] of [[s.from, path[0], path[1]], [s.to, path.at(-1)!, path.at(-2)!]] as const) {
          if (!id) continue;
          const at = vertices.get(id) ?? { point: p, arms: new Set<string>() };
          at.arms.add(`${Math.sign(q.x - p.x)},${Math.sign(q.y - p.y)}`);
          vertices.set(id, at);
        }
      }
      const dots = vertices.size ? [...vertices.values()].filter(v => v.arms.size >= 3).map(v => v.point) : junctions(branches);
      networks.push({ netId: node, branches, junctions: dots, ground, separateGroundLead: true });
      for (const pin of graph.pins) {
        const p = physical.get(pin.key);
        if (p && split.terminals.get(pin.key) === node && branches.length) connected.add(p);
      }
    }
  }
  const netDrawing = (net: ElectricalNet) => {
    if (net.terminals.some(t => openPins.has(t.nodeId))) return;
    const pins = net.terminals.map(t => physical.get(t.nodeId)).filter((p): p is WorldPortInfo => !!p);
    if (!pins.length) return;
    net.terminals.forEach(t => pinNets.set(t.nodeId, net.netId));
    if (pins.length > 1 || net.isGround) pins.forEach(p => connected.add(p));
    const routeKey = electricalRouteKey(net.netId);
    const routePins = pins.map(p => ({ id: `term:${p.resolved.ownerId}.${p.resolved.port.portId}`, point: p.position, side: p.side }));
    const savedGraph = readRouteGraph(doc.view?.routeGraphs?.[routeKey], electricalRouteSignature(net), routePins, routeKey);
    // 端子被其它元件遮盖时可能没有可用路径。移开遮挡后应重新补连，不能永久沿用当时的孤立点。
    const incident = new Set(savedGraph?.edges.flatMap(e => [e.from, e.to]));
    const exposed = savedGraph?.nodes.some(n => n.pins.length > 0 && n.pins.length < pins.length &&
      !incident.has(n.id) && !obstructed(n.point, n.point, obstacles));
    if (savedGraph && !exposed) {
      routeGraphs.set(routeKey, savedGraph);
      const source = pins.find(p => ['p', 'n'].includes(p.resolved.port.portId) && types.get(p.resolved.ownerId) !== 'MeasurementProbe') ?? pins[0];
      const graph = frozenWireGraph(net.netId, savedGraph);
      for (const e of savedGraph.edges) {
        conductors.push({ key: e.id, layoutKey: e.id === e.wireId ? e.id : derivedWireKey(net.netId, e.path[0], e.path.at(-1)!), graph, path: e.path, id: e.wireId, netId: net.netId, source });
        for (const id of segmentWireIds(e)) hiddenWires.add(id);
      }
      for (const [id, path] of routeGraphWirePaths(savedGraph)) projectedPaths.set(id, path);
      for (const [id, nodeId] of Object.entries(savedGraph.taps)) {
        const point = savedGraph.nodes.find(n => n.id === nodeId)!.point;
        electricalTaps.set(id, point);
        spurParents.set(id, { paths: savedGraph.edges.filter(e => !segmentWireIds(e).includes(id) || segmentWireIds(e).length > 1)
          .map(e => e.path), reversed: false, netId: net.netId });
      }
      networks.push({ netId: net.netId, branches: savedGraph.edges.map(e => e.path), junctions: routeGraphJunctions(savedGraph),
        ground: savedGraph.ground, separateGroundLead: true });
      routeBases.set(net.netId, { pins, edges: [], branches: savedGraph.edges.map(e => e.path), rail: false, ground: savedGraph.ground });
      return;
    }
    const segments: { id?: string; path: Point[] }[] = [];
    const spurs: { id: string; at: Point; pin: WorldPortInfo; reversed: boolean }[] = [];
    const edges: [WorldPortInfo, WorldPortInfo][] = [];
    for (const id of net.connectionIds) {
      const conn = explicit.get(id);
      if (!conn) continue;
      const a = findWorldPortForEndpoint(ports, conn.from), b = findWorldPortForEndpoint(ports, conn.to);
      if (a && b && pins.includes(a) && pins.includes(b)) {
        edges.push([a, b]);
        const at = doc.view?.wires[id]?.tap;
        if (at && Number.isFinite(at.x) && Number.isFinite(at.y)) {
          // 电压源端子可能在编译时统一到 from 端，接点始终落在原电网。
          const reversed = !v2 && isPwmTerminal(types.get(a.resolved.ownerId), a.resolved.port.portId);
          spurs.push({ id, at, pin: reversed ? a : b, reversed });
        } else {
          const path = projectedPaths.get(id) ?? wirePaths.get(id);
          if (path && path.length >= 2) segments.push({ id, path });
        }
      }
    }
    // 新接入的支路不参与原母线布局，否则落点会随支路端子一起移动。
    const ends = new Set(spurs.map(s => s.pin));
    // 已显式接线的电压表只保留观察线。选母线与补连功率端子时不得经由表笔绕行。
    const probeEnds = new Set(edges.flat().filter(p => types.get(p.resolved.ownerId) === 'MeasurementProbe'));
    const networkPins = pins.filter(p => !probeEnds.has(p));
    const networkEdges = edges.filter(([a, b]) => !probeEnds.has(a) && !probeEnds.has(b));
    const railPins = networkPins.filter(p => !ends.has(p) &&
      (v2 || !isPwmTerminal(types.get(p.resolved.ownerId), p.resolved.port.portId)));
    const base = { pins: railPins, edges: networkEdges.filter(([a, b]) => !ends.has(a) && !ends.has(b)) };
    const saved = doc.view?.netRoutes?.[net.netId];
    const fixed = matchesRoute(saved, base) ? saved : undefined;
    const rail = !fixed && railPins.length > 1 && networkEdges.every(([a, b]) => railPins.includes(a) !== railPins.includes(b)) &&
      networkPins.every(p => railPins.includes(p) || networkEdges.some(pair => pair.includes(p))) ? bus(railPins, obstacles) : undefined;
    const branches = fixed?.branches ?? rail ?? bridgeGroups(networkPins, networkEdges, obstacles);
    // 引线抵达同一母线即已接通。避免将末端重合部分再次画成独立线段，导致点选、断线时误拆母线。
    const leads = fixed?.rail ? branches.flatMap(path => path.slice(1).map((p, i) => [path[i], p])) : rail;
    // 两端直接相连或绕障碍布线时没有规则母线，表笔仍可能沿功率线重叠一段。
    // 只把导电路径作为裁切依据，避免把同一段线误识别为两条并联支路。
    const probeWire = (id?: string) => {
      const wire = id && explicit.get(id);
      return wire && [wire.from, wire.to].some(ep => types.get(ep.componentId ?? ep.instanceId) === 'MeasurementProbe');
    };
    const probeRails = v2 && probeEnds.size
      ? [...branches, ...segments.filter(s => !probeWire(s.id)).map(s => s.path)]
        .flatMap(path => path.slice(1).map((p, i) => [path[i], p]))
      : undefined;
    if (leads || probeRails?.length) {
      for (const segment of segments) {
        const { id, path } = segment;
        if (!id || path.length < 3) continue;
        const rail = probeRails && probeWire(id) ? probeRails : leads;
        if (!rail?.length) continue;
        const clipped = [...path];
        trimLead(clipped, rail);
        trimLead(clipped.reverse(), rail);
        segment.path = setPath(id, clipped.reverse());
        // 显示时省略与母线重合的首尾段，移动时仍须知道原来的真实引脚。
        const full = [...segment.path];
        if (!samePoint(full[0], path[0])) full.unshift(path[0]);
        if (!samePoint(full[full.length - 1], path[path.length - 1])) full.push(path[path.length - 1]);
        if (full.length !== segment.path.length) fullLeads.set(id, full);
      }
    }
    segments.unshift(...branches.map(path => ({ path })));
    let ground: Point | undefined;
    if (net.isGround && !net.terminals.some(t => t.isGroundPin)) {
      // “0”本身就是参考地；无专门接地元件的导入工程也画出处，不创造 Ground 实例。
      // 将参考地画在母线中间的支路下方，和器件的标识、类型及声明顺序无关。
      const leads = railPins.filter(p => p.side === 'bottom').sort((a, b) => a.position.x - b.position.x);
      const ref = leads[Math.floor((leads.length - 1) / 2)] ?? railPins[0] ?? pins[0];
      ground = fixed?.ground ?? (rail ? { x: ref.position.x, y: rail[0][0].y } : ref.position);
      segments.unshift({ path: [ground, { x: ground.x, y: ground.y + 24 }] });
    }
    if (branches.length && railPins.length) routeBases.set(net.netId, { ...base, branches, rail: !!leads, ground });
    // 预分支派生段覆盖：若母线或派生段已有自定义走线，先应用后再投影 T 型分支。
    let netHasCustomDerived = false;
    const preGraph = wireGraph(
      net.netId,
      pins.map(p => ({ key: `term:${p.resolved.ownerId}.${p.resolved.port.portId}`, point: p.position })),
      segments,
      junctions(segments.map(s => s.path)),
      ground && { x: ground.x, y: ground.y + 24 },
    );
    let preChanged = false;
    const preSegments = preGraph.segments.map(seg => {
      const isUnsplitExplicit = !!seg.wireId && seg.key === seg.wireId;
      if (isUnsplitExplicit) return { id: seg.wireId, path: seg.path };
      const key = derivedWireKey(net.netId, seg.path[0], seg.path[seg.path.length - 1]);
      const custom = resolveCustomPath(doc, key, seg.path);
      if (custom) {
        preChanged = true;
        netHasCustomDerived = true;
        return { id: seg.wireId, path: custom };
      }
      return { id: seg.wireId, path: seg.path };
    });
    const activeSegments: { id?: string; path: Point[] }[] = preChanged ? preSegments : segments;

    // 只投影到本电网已布好的线，绝不因为异网交叉而短接。原线消失则回到真实端子。
    for (const { id, at, pin, reversed } of spurs) {
      const parentPaths = activeSegments.map(s => s.path);
      spurParents.set(id, { paths: parentPaths, reversed, netId: net.netId });
      const hit = nearestPath(activeSegments, at);
      if (hit) {
        const { tap } = hit;
        const options: RouteOptions = { start: tap, end: pin.position, endSide: pin.side, tapExitAxis: tapExitAxis(hit) };
        const owner = pin.resolved.ownerId, port = pin.resolved.port.portId;
        const meter = types.get(owner) === 'MeasurementProbe';
        const paired = meter || isPwmTerminal(types.get(owner), port);
        const returning = port === (meter ? 'n' : 'ref');
        const custom = resolveCustomPath(doc, id, [tap, pin.position]);
        const path = custom ?? (paired ? voltagePath(owner, returning, options)
          : routeOrthogonalWire({ ...options, obstacles, obstaclePadding: 6 }));
        const candidate = reversed ? path.reverse() : path;
        projectedPaths.set(id, candidate);
        if (paired && !returning && candidate.length >= 2) positivePaths.set(owner, candidate);
        if (candidate.length >= 2) electricalTaps.set(id, tap);
      }
      const path = projectedPaths.get(id) ?? wirePaths.get(id);
      if (path && path.length >= 2) {
        segments.push({ id, path });
        if (preChanged) activeSegments.push({ id, path });
      }
    }
    // 优先用原生功率端子作为该网的持久引用，后续分支不依赖先前添加的元件。
    const source = railPins.find(p => ['p', 'n'].includes(p.resolved.port.portId)) ?? railPins[0] ?? pins[0];
    const finalSourceSegments = preChanged ? activeSegments : segments;
    const rawDots = junctions(segments.map(s => s.path));
    const taps = spurs.flatMap(s => electricalTaps.get(s.id) ?? []);
    const baseDots = junctions(finalSourceSegments.map(s => s.path));
    const graph = wireGraph(net.netId, pins.map(p => ({ key: `term:${p.resolved.ownerId}.${p.resolved.port.portId}`, point: p.position })),
      finalSourceSegments, [...baseDots, ...taps], ground && { x: ground.x, y: ground.y + 24 });
    for (const segment of graph.segments) {
      const isUnsplitExplicit = !!segment.wireId && segment.key === segment.wireId;
      const layoutKey = isUnsplitExplicit
        ? segment.wireId!
        : derivedWireKey(net.netId, segment.path[0], segment.path[segment.path.length - 1]);
      if (!isUnsplitExplicit) {
        const custom = resolveCustomPath(doc, layoutKey, segment.path);
        if (custom) {
          segment.path = custom;
          netHasCustomDerived = true;
          if (segment.wireId) hiddenWires.add(segment.wireId);
        }
      }
      const wire = segment.wireId && explicit.get(segment.wireId);
      const local = !net.nodeNames.length && wire ? findWorldPortForEndpoint(ports, wire.from) : undefined;
      conductors.push({ key: segment.key, layoutKey, graph, path: segment.path, id: segment.wireId, netId: net.netId, source: local ?? source });
    }
    if (netHasCustomDerived) {
      const customBranches = graph.segments
        .filter(s => !(s.wireId && s.key === s.wireId && !hiddenWires.has(s.wireId)))
        .map(s => s.path);
      const finalDots = junctions(graph.segments.map(s => s.path));
      networks.push({ netId: net.netId, branches: customBranches, junctions: finalDots, ground,
        ...(ground ? { separateGroundLead: true } : {}) });
    } else {
      networks.push({ netId: net.netId, branches, junctions: rawDots, ground });
    }
  };
  circuit.nets.forEach(netDrawing);

  for (const net of circuit.nets) {
    const key = electricalRouteKey(net.netId);
    if (routeGraphs.has(key) || net.terminals.some(t => openPins.has(t.nodeId))) continue;
    const pins = net.terminals.map(t => physical.get(t.nodeId)).filter((p): p is WorldPortInfo => !!p)
      .map(p => ({ id: `term:${p.resolved.ownerId}.${p.resolved.port.portId}`, point: p.position, side: p.side }));
    const drawn = conductors.filter(c => c.netId === net.netId);
    const paths = drawn.map(c => ({ id: c.key, path: c.path, wireId: c.id,
      manual: !!doc.view?.wires[c.layoutKey]?.waypoints?.length }));
    if (!paths.length) continue;
    const taps = new Map([...electricalTaps].filter(([id]) => net.connectionIds.includes(id)));
    const drawing = networks.find(n => n.netId === net.netId);
    const route = buildRouteGraph(key, electricalRouteSignature(net), pins, paths, taps, drawing?.ground);
    routeGraphs.set(key, route);
    // 无独立 Ground 元件时，旧地线符号的引线可能恰好贴合手调回流线。
    // 仅符号引线贴合时保留原布局键，其他任何真实重合仍使用唯一导体。
    const ground = drawing?.ground;
    if (ground && paths.some(p => p.manual)) {
      const marker = paths.find(p => !p.wireId && p.path.length === 2 && samePoint(p.path[0], ground) &&
        samePoint(p.path[1], { x: ground.x, y: ground.y + 24 }));
      const shared = route.edges.filter(e => (e.owners?.length ?? 0) > 1);
      if (marker && shared.length && shared.every(e => e.owners!.length === 2 && e.owners!.some(o => o.id === marker.id))) continue;
    }
    const frozen = frozenWireGraph(net.netId, route);
    const originals = new Map(drawn.map(c => [c.key, c]));
    if (route.edges.length === drawn.length && route.edges.every(e => originals.has(e.id) && segmentWireIds(e).length <= 1)) {
      for (const c of drawn) c.graph = frozen;
    } else {
      // 老布局的重合支路在首次显示时也只有一份命中和断线几何。
      const first = conductors.indexOf(drawn[0]);
      const unique = route.edges.map(e => ({
        key: e.id, path: e.path, netId: net.netId, graph: frozen, id: e.wireId,
        source: originals.get(e.id)?.source ?? drawn[0].source,
        layoutKey: e.id === e.wireId ? e.id : derivedWireKey(net.netId, e.path[0], e.path.at(-1)!),
      }));
      conductors.splice(first, drawn.length, ...unique);
      const shared = new Set(route.edges.flatMap(e => segmentWireIds(e).length > 1 ? segmentWireIds(e) : []));
      for (const id of shared) hiddenWires.add(id);
      if (drawing) {
        drawing.branches = route.edges.filter(e => !e.wireId || hiddenWires.has(e.wireId)).map(e => e.path);
        drawing.junctions = routeGraphJunctions(route);
        drawing.separateGroundLead = true;
      }
    }
  }

  const blockedPins = [...connected].filter(p => obstructed(p.position, p.position, obstacles))
    .map(p => `${p.resolved.ownerId}.${p.resolved.port.portId}`);
  return { networks, routeBases, routeGraphs, connected, blockedPins, projectedPaths, fullLeads, driveCount, refCount, sampleCount, conductors, electricalTaps, pinNets, hiddenWires, gaps, spurParents };
}

export function fitDiagram(rects: Rect[], width: number, height: number): ViewportState {
  if (!rects.length) return { panX: 0, panY: 0, zoom: 1 };
  const left = Math.min(...rects.map(r => r.x)) - 56;
  const right = Math.max(...rects.map(r => r.x + r.width)) + 44;
  const top = Math.min(...rects.map(r => r.y)) - 36;
  const bottom = Math.max(...rects.map(r => r.y + r.height)) + 36;
  const zoom = Math.max(0.05, Math.min(1.65, width / (right - left), height / (bottom - top)));
  return { zoom, panX: (width - (right + left) * zoom) / 2, panY: (height - (bottom + top) * zoom) / 2 };
}
