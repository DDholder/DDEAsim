import {
  distancePointToSegment, findWorldPortForEndpoint, getDocumentObstacleRects,
  nearestPath, type WorldPortInfo,
} from './geometry.js';
import { getConnectionId } from './model.js';
import { isPwmTerminal } from './portRules.js';
import { isWiringV2 } from './library.js';
import { routeOrthogonalWire } from './routing.js';
import { graphLayout, splitGraph, validWireGraph, wireGraph, type WireGraph } from './wireSegments.js';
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

/** 读取并校验自定义折线：起止点必须与当前基准路径匹配（允许正反方向）。 */
export function resolveCustomPath(
  doc: SchematicDocument,
  key: string,
  basePath: readonly Point[],
): Point[] | undefined {
  const custom = doc.view?.wires[key]?.waypoints;
  if (!custom || custom.length < 2 || basePath.length < 2) return undefined;
  const start = basePath[0], end = basePath[basePath.length - 1];
  if (samePoint(custom[0], start) && samePoint(custom[custom.length - 1], end)) {
    return custom.map(p => ({ x: p.x, y: p.y }));
  }
  if (samePoint(custom[0], end) && samePoint(custom[custom.length - 1], start)) {
    return [...custom].reverse().map(p => ({ x: p.x, y: p.y }));
  }
  return undefined;
}

// 只在同一网络上判断支路汇合。交叉的两个独立网络永远不产生结点。
function junctions(paths: Point[][]): Point[] {
  // 投影和手动折线的端点可能有浮点尾差，判断走向与判断点在线段上使用相同容差。
  const eps = 1e-6;
  const direction = (delta: number) => Math.abs(delta) <= eps ? 0 : Math.sign(delta);
  const points = new Map(paths.flat().map(p => [`${p.x},${p.y}`, p]));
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

function lineObstacles(points: Point[]): Rect[] {
  return points.slice(1).map((b, i) => {
    const a = points[i];
    return { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), width: Math.abs(a.x - b.x), height: Math.abs(a.y - b.y) };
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

// 同排横向端子用一条母线，纵向端子接分支。移位、转向或有障碍时退回普通布线。
function bus(pins: WorldPortInfo[], obstacles: Rect[]): Point[][] | undefined {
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
  if (pins.length < 2) return result;
  const tree = groups.get(pins[0])!;
  const remaining = new Map(pins.map(p => [p, { from: pins[0], distance: Infinity }]));
  let frontier = [...tree];
  while (tree.size < pins.length) {
    for (const p of frontier) remaining.delete(p);
    let distance = Infinity, start = pins[0], end = pins[0];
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
    result.push(routeOrthogonalWire({ start: start.position, startSide: start.side,
      end: end.position, endSide: end.side, obstacles, obstaclePadding: 8 }));
    frontier = [...groups.get(end)!];
    join(start, end);
  }
  return result;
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
  // 仅复用仍匹配端点的折线。移动时端点和布局由同一条命令更新。
  function setPath(id: string, path: Point[]) {
    const route = resolveCustomPath(doc, id, path) ?? path;
    projectedPaths.set(id, route);
    return route;
  }
  let driveCount = 0, refCount = 0, sampleCount = 0;
  const v2 = isWiringV2(doc);
  const types = new Map(doc.components?.map(c => [c.id, c.type]));
  const instances = new Set(doc.instances?.map(i => i.instanceId));
  if (explicit.size) {
    // 先走正极，再把已布的正极线作为负极线的障碍，避免拖动或更换电源后两极重叠。
    const positivePaths = new Map<string, Point[]>();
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
      const positive = voltage && returning && positivePaths.get(supplyId);
      const blockers = positive ? [...obstacles, ...lineObstacles(positive)] : obstacles;
      const aligned = voltage && start.position.x === end.position.x && !obstructed(start.position, end.position, blockers);
      const path = aligned ? [start.position, end.position] : routeOrthogonalWire({
        start: start.position, startSide: start.side, end: end.position, endSide: end.side,
        obstacles: blockers, obstaclePadding: positive ? 10 : 6,
        stubLength: meter && !returning ? 28 : positive ? 12 : 10 });
      const route = setPath(id, path);
      if (voltage && !returning) positivePaths.set(supplyId, route);
    }
  }
  // 断线期间按保留下来的图边绘制，不对断开的两侧各自重新生成母线。
  const openNets = doc.view?.openNets;
  for (const graph of Array.isArray(openNets) ? openNets : []) {
    if (!validWireGraph(graph)) continue;
    const split = splitGraph(graph);
    const fallback = graph.pins.map(p => physical.get(p.key)).find(p => !!p);
    if (!fallback) continue;
    for (const segment of graph.segments) if (segment.wireId) hiddenWires.add(segment.wireId);
    for (const [pin, node] of split.terminals) {
      openPins.add(pin);
      pinNets.set(pin, node);
    }
    const { position, layout } = graphLayout(graph, physical);
    for (const gap of split.gaps) gaps.push({ key: gap.key, a: position(gap.a), b: position(gap.b), graph });
    const groups = new Map<string, Point[][]>();
    if (graph.ground) groups.set('0', []);
    for (const segment of split.remaining) {
      const node = split.group(segment.path[0]);
      const source = graph.pins.find(p => split.terminals.get(p.key) === node);
      const paths = groups.get(node) ?? [];
      const rawPath = layout(segment);
      const isUnsplitExplicit = !!segment.wireId && segment.key === segment.wireId;
      const layoutKey = isUnsplitExplicit
        ? segment.wireId!
        : derivedWireKey(graph.netId, rawPath[0], rawPath[rawPath.length - 1]);
      const path = resolveCustomPath(doc, layoutKey, rawPath) ?? rawPath;
      paths.push(path);
      groups.set(node, paths);
      conductors.push({ key: segment.key, layoutKey, graph, netId: node, path, id: segment.wireId,
        source: (source && physical.get(source.key)) ?? fallback });
    }
    for (const [node, branches] of groups) {
      const ground = node === '0' && graph.ground ? { x: graph.ground.x, y: graph.ground.y - 24 } : undefined;
      networks.push({ netId: node, branches, junctions: junctions(branches), ground, separateGroundLead: true });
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
          if (path) segments.push({ id, path });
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
        const { tap, horizontal } = hit;
        const path = routeOrthogonalWire({ start: tap, end: pin.position, endSide: pin.side,
          startSide: horizontal ? (pin.position.y < tap.y ? 'top' : 'bottom') : (pin.position.x < tap.x ? 'left' : 'right'),
          obstacles, stubLength: 10, obstaclePadding: 6 });
        const candidate = reversed ? path.reverse() : path;
        setPath(id, candidate);
        electricalTaps.set(id, tap);
      }
      const path = projectedPaths.get(id) ?? wirePaths.get(id);
      if (path) {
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

  return { networks, routeBases, connected, projectedPaths, fullLeads, driveCount, refCount, sampleCount, conductors, electricalTaps, pinNets, hiddenWires, gaps, spurParents };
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
