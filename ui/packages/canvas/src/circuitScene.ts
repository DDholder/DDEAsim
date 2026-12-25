import { buckStage, isBuckPwm, isBuckSample, isPiExperiment } from './buckView.js';
import {
  distancePointToSegment, findWorldPortForEndpoint, getDocumentObstacleRects,
  getNodeBoundingRect, nearestPath, type WorldPortInfo,
} from './geometry.js';
import { getProjectPortSize } from './library.js';
import { getConnectionId, resolveNodePlacement } from './model.js';
import { isPwmTerminal } from './portRules.js';
import { routeOrthogonalWire } from './routing.js';
import { graphLayout, splitGraph, validWireGraph, wireGraph, type WireGraph } from './wireSegments.js';
import type { CircuitValidationResult, ConnectionDecl, ConnectionEndpoint, ElectricalNet, Point, Rect, SchematicDocument, ViewportState } from './types.js';

export interface NetDrawing {
  netId: string;
  measurement?: ConnectionEndpoint;
  branches: Point[][];
  junctions: Point[];
  ground?: Point;
  separateGroundLead?: boolean;
}

export interface SignalDrawing {
  role: 'legacyPwm' | 'sample';
  source: ConnectionEndpoint;
  pwm?: boolean;
  path: Point[];
  label: string;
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
  const points = new Map(paths.flat().map(p => [`${p.x},${p.y}`, p]));
  return [...points.values()].filter(p => {
    const directions = new Set<string>();
    for (const path of paths) {
      for (let i = 1; i < path.length; i++) {
        const a = path[i - 1], b = path[i];
        if (distancePointToSegment(p, a, b) > 1e-6) continue;
        for (const end of [a, b]) {
          if (end.x !== p.x || end.y !== p.y) directions.add(`${Math.sign(end.x - p.x)},${Math.sign(end.y - p.y)}`);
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
  const conductors: { key: string; layoutKey: string; netId: string; source: WorldPortInfo; path: Point[]; id?: string; graph: WireGraph }[] = [];
  const spurParents = new Map<string, { paths: Point[][]; reversed: boolean; netId: string }>();
  const hiddenWires = new Set<string>();
  const openPins = new Set<string>();
  const gaps: { graph: WireGraph; key: string; a: Point; b: Point }[] = [];
  const electricalTaps = new Map<string, Point>();
  const pinNets = new Map<string, string>();
  const connected = new Set<WorldPortInfo>();
  const signals: SignalDrawing[] = [];
  const stage = buckStage(doc, true);
  const projected = doc.components?.some(isBuckPwm);
  const projectedPaths = new Map<string, Point[]>();
  // 拖动元件后丢弃脱离端子的旧折线，手动拖出的有效路径用于显示、命中和电气结点。
  function setPath(id: string, path: Point[]) {
    const route = resolveCustomPath(doc, id, path) ?? path;
    projectedPaths.set(id, route);
    return route;
  }
  let sampleId: string | undefined, gateId: string | undefined, refId: string | undefined;
  const types = new Map(doc.components?.map(c => [c.id, c.type]));
  if (stage) {
    // 先走正极，再把已布的正极线作为负极线的障碍，避免拖动或更换电源后两极重叠。
    const positivePaths = new Map<string, Point[]>();
    const isReturn = (c: ConnectionDecl) => c.from.portId === 'ref' || c.to.portId === 'ref';
    for (const [id, conn] of [...explicit].sort(([, a], [, b]) => +isReturn(a) - +isReturn(b))) {
      const source = conn.from.componentId ?? conn.from.instanceId;
      const target = conn.to.componentId ?? conn.to.instanceId;
      if (projected && isBuckSample(conn, stage.load.id, stage.loadPort)) sampleId = id;
      const input = types.get(target) === 'PWM' && conn.to.portId === 'in';
      const reverse = isPwmTerminal(types.get(target), conn.to.portId);
      const [supply, device] = reverse ? [conn.to, conn.from] : [conn.from, conn.to];
      const deviceId = reverse ? source : target;
      const voltage = isPwmTerminal(types.get(reverse ? target : source), supply.portId) &&
        (deviceId === stage.gate.id || (supply.portId === 'ref' && ['p', 'n'].includes(device.portId) &&
          circuit.terminalToNet[`${deviceId}.${device.portId}`] === circuit.terminalToNet[`${stage.gate.id}.n`]));
      if (!input && !voltage) continue;
      if (voltage && supply.portId === 'out' && device.portId === 'drive') gateId = id;
      if (voltage && supply.portId === 'ref') refId = id;
      // 级内线从工程端口上方引出，横向接点留给 PI。默认两元件之间仅有 24 个单位。
      const start = projected && source === 'self' && conn.from.portId === 'duty'
        ? ports.find(p => p.resolved.ownerId === 'self' && p.resolved.port.portId === 'duty' && p.side === 'top')
        : findWorldPortForEndpoint(ports, conn.from);
      const end = findWorldPortForEndpoint(ports, conn.to);
      if (!start || !end) continue;
      // 负极与发射极默认竖直对齐；不要沿着已有功率母线再画一段重合的回线。
      const supplyId = reverse ? target : source;
      const positive = voltage && supply.portId === 'ref' && positivePaths.get(supplyId);
      const blockers = positive ? [...obstacles, ...lineObstacles(positive)] : obstacles;
      const aligned = voltage && start.position.x === end.position.x && !obstructed(start.position, end.position, blockers);
      const path = aligned ? [start.position, end.position] : routeOrthogonalWire({
        start: start.position, startSide: start.side, end: end.position, endSide: end.side,
        obstacles: blockers, obstaclePadding: positive ? 10 : 6, stubLength: positive ? 12 : 10 });
      const route = setPath(id, path);
      if (voltage && supply.portId === 'out') positivePaths.set(supplyId, route);
    }
  }
  let sampleTap: Point | undefined;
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
          // 普通分支按原网端子 → 新端子保存；Buck 编译后负端固定在 from。
          const reversed = id === 'buck:ref' && conn.from.portId === 'ref';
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
    const railPins = networkPins.filter(p => !ends.has(p) && !isPwmTerminal(types.get(p.resolved.ownerId), p.resolved.port.portId));
    const rail = railPins.length > 1 && networkEdges.every(([a, b]) => railPins.includes(a) !== railPins.includes(b)) &&
      networkPins.every(p => railPins.includes(p) || networkEdges.some(pair => pair.includes(p))) ? bus(railPins, obstacles) : undefined;
    const branches = rail ?? bridgeGroups(networkPins, networkEdges, obstacles);
    segments.unshift(...branches.map(path => ({ path })));
    let ground: Point | undefined;
    if (net.isGround && !net.terminals.some(t => t.isGroundPin)) {
      // “0”本身就是参考地；无专门接地元件的导入工程也画出处，不创造 Ground 实例。
      const ref = pins.find(p => p.resolved.ownerId === stage?.diode.id) ?? pins.find(p => p.side === 'bottom') ?? pins[0];
      ground = rail ? { x: ref.position.x, y: rail[0][0].y } : ref.position;
      segments.unshift({ path: [ground, { x: ground.x, y: ground.y + 24 }] });
    }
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
    const output = stage && !net.isGround && net.nodeNames.length === 1 && net.nodeNames[0] === stage.coil.n
      ? pins.find(pin => pin.resolved.ownerId === stage.load.id && pin.resolved.port.portId === stage.loadPort) : undefined;
    if (output && (sampleId || (isPiExperiment(doc) && stage?.coil.n === 'out'))) {
      sampleTap = rail ? { x: output.position.x, y: rail[0][0].y } : output.position;
    }
    const measurement = output && { instanceId: output.resolved.ownerId, portId: output.resolved.port.portId };
    if (netHasCustomDerived) {
      const customBranches = graph.segments
        .filter(s => !(s.wireId && s.key === s.wireId && !hiddenWires.has(s.wireId)))
        .map(s => s.path);
      const finalDots = junctions(graph.segments.map(s => s.path));
      networks.push({ netId: net.netId, branches: customBranches, junctions: finalDots, ground, measurement,
        ...(ground ? { separateGroundLead: true } : {}) });
    } else {
      networks.push({ netId: net.netId, branches, junctions: rawDots, ground, measurement });
    }
  };
  circuit.nets.forEach(netDrawing);

  // 旧工程折叠的 PWM 仅作视图标注。展开为实际电源后，正负端完全由电气网和显式线绘制。
  const driven = (owner: string, pin: string) => doc.connections?.some(c =>
    (c.to.componentId ?? c.to.instanceId) === owner && c.to.portId === pin);
  for (const p of doc.ports ?? []) {
    if (p.kind !== 'signal' || p.width !== 1 || p.dtype !== 'double') continue;
    const pos = resolveNodePlacement(doc, 'port', p.portId);
    const box = getNodeBoundingRect(pos, getProjectPortSize());
    const top = { x: pos.x, y: box.y };
    if (p.direction === 'input' && p.unit === '1') {
      for (const part of doc.components ?? []) {
        if (projected && part.id === stage?.gate.id) continue;
        if (part.drive !== p.portId || driven(part.id, 'drive') || doc.connections?.some(c =>
          (c.from.componentId ?? c.from.instanceId) === part.id && c.from.portId === 'drive' &&
          types.get(c.to.componentId ?? c.to.instanceId) !== 'Scope')) continue;
        const pin = findWorldPortForEndpoint(ports, { instanceId: part.id, portId: 'drive' });
        if (pin?.resolved.role !== 'terminal') continue;
        const path = routeOrthogonalWire({ start: top, startSide: 'top', end: pin.position,
          endSide: pin.side, obstacles, obstaclePadding: 8 });
        const hz = doc.experiment?.switchFrequency;
        const pwm = isPiExperiment(doc) && part.id === stage?.gate.id;
        const label = !pwm ? '驱动' : typeof hz === 'number' ? `PWM · ${hz / 1000} kHz` : 'PWM';
        signals.push({ role: 'legacyPwm', path, label, pwm, source: { instanceId: part.id, portId: 'drive' } });
      }
    }
    if (sampleTap && p.direction === 'output' && p.unit === 'V' && p.portId === 'vout' &&
        (projected ? sampleId : !driven('self', p.portId) && doc.probes?.some(probe => probe.probeId === 'p_vout' && probe.unit === 'V' && !probe.target))) {
      // 阻值输入和电压反馈是两路不同的信号，采样路径应绕开阻值线及其端点。
      const sampleObstacles = [...obstacles];
      for (const [id, wire] of explicit) {
        if (wire.to.portId !== 'resistance') continue;
        sampleObstacles.push(...lineObstacles(wirePaths.get(id) ?? []));
      }
      const elbow = { x: top.x, y: sampleTap.y };
      const path = sampleTap.x < top.x && sampleTap.y < top.y && !obstructed(sampleTap, elbow, sampleObstacles) &&
        !obstructed(elbow, top, sampleObstacles) ? [sampleTap, elbow, top] :
        routeOrthogonalWire({ start: sampleTap, startSide: 'right', end: top, endSide: 'top',
          obstacles: sampleObstacles, obstaclePadding: 8 });
      if (sampleId) setPath(sampleId, path);
      else signals.push({ role: 'sample', path, label: '电压采样', source: { instanceId: 'self', portId: p.portId } });
    }
  }
  return { networks, connected, signals, projectedPaths, sampleId, gateId, refId, conductors, electricalTaps, pinNets, hiddenWires, gaps, spurParents };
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
