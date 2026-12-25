import { buckStage, isBuckPwm, isBuckSample, isPiExperiment } from './buckView.js';
import {
  distancePointToSegment, findWorldPortForEndpoint, getDocumentObstacleRects,
  getNodeBoundingRect, type WorldPortInfo,
} from './geometry.js';
import { getProjectPortSize } from './library.js';
import { getConnectionId, resolveNodePlacement } from './model.js';
import { routeOrthogonalWire } from './routing.js';
import type { CircuitValidationResult, ConnectionEndpoint, ElectricalNet, Point, Rect, SchematicDocument, ViewportState } from './types.js';

export interface NetDrawing {
  netId: string;
  measurement?: ConnectionEndpoint;
  branches: Point[][];
  junctions: Point[];
  ground?: Point;
}

export interface SignalDrawing {
  role: 'drive' | 'sample';
  source: ConnectionEndpoint;
  pwm?: boolean;
  path: Point[];
  label: string;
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
  const physical = new Map(ports.filter(p => p.resolved.port.kind === 'physical')
    .map(p => [`term:${p.resolved.ownerId}.${p.resolved.port.portId}`, p]));
  const explicit = new Map((doc.connections ?? []).map((c, i) => [getConnectionId(c, i), c]));
  const networks: NetDrawing[] = [];
  const connected = new Set<WorldPortInfo>();
  const signals: SignalDrawing[] = [];
  const stage = buckStage(doc);
  const projected = doc.components?.some(isBuckPwm);
  const projectedPaths = new Map<string, Point[]>();
  let sampleId: string | undefined, gateId: string | undefined;
  if (projected && stage) {
    for (const [id, conn] of explicit) {
      const source = conn.from.componentId ?? conn.from.instanceId;
      const target = conn.to.componentId ?? conn.to.instanceId;
      if (isBuckSample(conn, stage.load.id)) sampleId = id;
      const input = target === 'BuckPWM' && conn.to.portId === 'in';
      const gate = source === 'BuckPWM' && conn.from.portId === 'out' && target === stage.gate.id && conn.to.portId === 'drive';
      if (!input && !gate) continue;
      if (gate) gateId = id;
      // 级内线从工程端口上方引出，横向接点留给 PI。默认两元件之间仅有 24 个单位。
      const start = source === 'self' && conn.from.portId === 'duty'
        ? ports.find(p => p.resolved.ownerId === 'self' && p.resolved.port.portId === 'duty' && p.side === 'top')
        : findWorldPortForEndpoint(ports, conn.from);
      const end = findWorldPortForEndpoint(ports, conn.to);
      if (start && end) projectedPaths.set(id, routeOrthogonalWire({ start: start.position, startSide: start.side,
        end: end.position, endSide: end.side, obstacles, obstaclePadding: 6, stubLength: 10 }));
    }
  }
  let sampleTap: Point | undefined;
  const netDrawing = (net: ElectricalNet) => {
    const pins = net.terminals.map(t => physical.get(t.nodeId)).filter((p): p is WorldPortInfo => !!p);
    if (!pins.length) return;
    if (pins.length > 1 || net.isGround) pins.forEach(p => connected.add(p));
    const paths: Point[][] = [];
    const edges: [WorldPortInfo, WorldPortInfo][] = [];
    for (const id of net.connectionIds) {
      const conn = explicit.get(id), path = wirePaths.get(id);
      if (!conn || !path) continue;
      const a = findWorldPortForEndpoint(ports, conn.from), b = findWorldPortForEndpoint(ports, conn.to);
      if (a && b && pins.includes(a) && pins.includes(b)) {
        edges.push([a, b]);
        paths.push(path);
      }
    }
    const rail = !edges.length && pins.length > 1 ? bus(pins, obstacles) : undefined;
    const branches = rail ?? bridgeGroups(pins, edges, obstacles);
    paths.push(...branches);
    let ground: Point | undefined;
    if (net.isGround && !net.terminals.some(t => t.isGroundPin)) {
      // “0”本身就是参考地；无专门接地元件的导入工程也画出处，不创造 Ground 实例。
      const ref = pins.find(p => p.resolved.ownerId === stage?.diode.id) ?? pins.find(p => p.side === 'bottom') ?? pins[0];
      ground = rail ? { x: ref.position.x, y: rail[0][0].y } : ref.position;
      paths.push([ground, { x: ground.x, y: ground.y + 16 }]);
    }
    const output = stage && !net.isGround && net.nodeNames.length === 1 && net.nodeNames[0] === stage.coil.n
      ? pins.find(pin => pin.resolved.ownerId === stage.load.id && pin.resolved.port.portId === 'p') : undefined;
    if (output && (sampleId || (isPiExperiment(doc) && stage?.coil.n === 'out'))) {
      sampleTap = rail ? { x: output.position.x, y: rail[0][0].y } : output.position;
    }
    const measurement = output && { instanceId: output.resolved.ownerId, portId: output.resolved.port.portId };
    networks.push({ netId: net.netId, branches, junctions: junctions(paths), ground, measurement });
  };
  circuit.nets.forEach(netDrawing);

  // 组合边连接控制器和工程端口；工程端口背后的采样、驱动只作带方向的信号标注，
  // 绝不将物理网与信号端合并。显式驱动（包括有误的驱动）优先，避免重复或掩盖错误。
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
        if (part.drive !== p.portId || driven(part.id, 'drive')) continue;
        const pin = findWorldPortForEndpoint(ports, { instanceId: part.id, portId: 'drive' });
        if (!pin || pin.resolved.port.kind !== 'signal' || pin.resolved.port.direction !== 'input') continue;
        const path = routeOrthogonalWire({ start: top, startSide: 'top', end: pin.position,
          endSide: pin.side, obstacles, obstaclePadding: 8 });
        const hz = doc.experiment?.switchFrequency;
        const pwm = isPiExperiment(doc) && part.id === stage?.gate.id;
        const label = !pwm ? '驱动' : typeof hz === 'number' ? `PWM · ${hz / 1000} kHz` : 'PWM';
        signals.push({ role: 'drive', path, label, pwm, source: { instanceId: part.id, portId: 'drive' } });
      }
    }
    if (sampleTap && p.direction === 'output' && p.unit === 'V' && p.portId === 'vout' &&
        (projected ? sampleId : !driven('self', p.portId) && doc.probes?.some(probe => probe.probeId === 'p_vout' && probe.unit === 'V' && !probe.target))) {
      const elbow = { x: top.x, y: sampleTap.y };
      const path = sampleTap.x < top.x && sampleTap.y < top.y && !obstructed(sampleTap, elbow, obstacles) &&
        !obstructed(elbow, top, obstacles) ? [sampleTap, elbow, top] :
        routeOrthogonalWire({ start: sampleTap, startSide: 'right', end: top, endSide: 'top',
          obstacles, obstaclePadding: 8 });
      if (sampleId) projectedPaths.set(sampleId, path);
      else signals.push({ role: 'sample', path, label: '电压采样', source: { instanceId: 'self', portId: p.portId } });
    }
  }
  return { networks, connected, signals, projectedPaths, sampleId, gateId };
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
