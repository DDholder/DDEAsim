import { buckStage, isBuckPwm } from './buckView.js';
import type { buildCircuitScene } from './circuitScene.js';
import { distancePointToSegment, findWorldPortForEndpoint, getDocumentObstacleRects, type WorldPortInfo } from './geometry.js';
import { isLocalSignalBlock } from './library.js';
import { formatEndpointKey, getConnectionId } from './model.js';
import { routeOrthogonalWire } from './routing.js';
import type { ConnectionDecl, ConnectionEndpoint, Point, SchematicDocument } from './types.js';

type TapPath = { source: ConnectionEndpoint; path: Point[] };
type WireResult = { connection: ConnectionDecl; tap?: Point } | { error: string };
const unavailable = '此处没有可测信号。请选择信号输出、降压电路输出电压或驱动线。';

export function endpoint({ resolved }: WorldPortInfo): ConnectionEndpoint {
  return { instanceId: resolved.ownerId, portId: resolved.port.portId };
}

// 抽头只定位到同源路径；原线移动时重新投影，原线删除时回退到源端口。
function nearest(paths: TapPath[], at: Point, tolerance = Infinity) {
  let best: { source: ConnectionEndpoint; tap: Point } | undefined;
  for (const { source, path } of paths) {
    for (let i = 1; i < path.length; i++) {
      const a = path[i - 1], b = path[i];
      const d = distancePointToSegment(at, a, b);
      if (d > tolerance) continue;
      tolerance = d;
      const dx = b.x - a.x, dy = b.y - a.y;
      const t = Math.max(0, Math.min(1, ((at.x - a.x) * dx + (at.y - a.y) * dy) / (dx * dx + dy * dy || 1)));
      best = { source, tap: { x: a.x + dx * t, y: a.y + dy * t } };
    }
  }
  return best;
}

export function buildScopeWiring(doc: SchematicDocument, ports: WorldPortInfo[], paths: Map<string, Point[]>,
  scene?: ReturnType<typeof buildCircuitScene>) {
  const stage = buckStage(doc);
  const parts = new Map(doc.components?.map(c => [c.id, c]));
  const projected = doc.kind === 'circuit' && isBuckPwm(parts.get('BuckPWM'));
  const isSamplePort = (p: WorldPortInfo) => projected && p.resolved.ownerId === 'self' && p.resolved.port.portId === 'vout';
  const outputNet = scene?.networks.find(net => net.measurement);
  const typeOf = (p: WorldPortInfo) => parts.get(p.resolved.ownerId)?.type ?? '';
  const isScope = (p: WorldPortInfo) => typeOf(p) === 'Scope';
  const incoming = new Map(doc.connections?.map(c => [formatEndpointKey(c.to), c.from]));
  const measurements = new Set<string>();
  const targets: TapPath[] = [];
  const wirePaths = new Map(paths);
  for (const [id, path] of scene?.projectedPaths ?? []) {
    const custom = doc.view?.wires[id]?.waypoints;
    // 拖动内置 PWM 或信号源后，旧折线的两个端点必须仍吸附在端子上。
    const same = (a: Point, b: Point) => a.x === b.x && a.y === b.y;
    wirePaths.set(id, custom && custom.length >= 2 && same(custom[0], path[0]) &&
      same(custom[custom.length - 1], path[path.length - 1]) ? custom : path);
  }

  function sourceFor(p: WorldPortInfo, followInput = true): ConnectionEndpoint | undefined {
    const ep = endpoint(p);
    if (isScope(p)) return;
    if (p.resolved.port.kind === 'physical') {
      // 只承认求解器实际提供的输出电压，不把开关节点、地等当成输出。
      if (stage && outputNet && ['p', 'n'].includes(ep.portId) &&
          parts.get(ep.instanceId)?.[ep.portId] === stage.coil.n) return ep;
      return;
    }
    if (!projected && stage?.gate.drive && ep.instanceId === stage.gate.id && ep.portId === 'drive') return ep;
    const driver = followInput && incoming.get(formatEndpointKey(ep));
    if (driver) {
      const pin = findWorldPortForEndpoint(ports, driver);
      return pin && sourceFor(pin, false);
    }
    if (doc.kind === 'control') {
      return p.resolved.port.direction === (ep.instanceId === 'self' ? 'input' : 'output') ? ep : undefined;
    }
    if (isLocalSignalBlock(typeOf(p)) && p.resolved.port.direction === 'output') return ep;
    if (stage && (ep.instanceId === 'self' || doc.instances?.some(i => i.instanceId === ep.instanceId && i.targetProjectId === 'buck-pi')) &&
        ['vout', 'duty'].includes(ep.portId)) return ep;
  }

  for (const network of scene?.networks ?? []) {
    if (!network.measurement) continue;
    for (const path of network.branches) targets.push({ source: network.measurement, path });
  }
  for (const s of scene?.signals ?? []) {
    if (s.role === 'sample' || s.source.instanceId === stage?.gate.id) targets.push(s);
  }
  doc.connections?.forEach((c, i) => {
    const id = getConnectionId(c, i);
    if (parts.get(c.to.componentId ?? c.to.instanceId)?.type === 'Scope') {
      measurements.add(id);
      return;
    }
    const path = wirePaths.get(id);
    const pin = findWorldPortForEndpoint(ports, c.from);
    const source = pin && sourceFor(pin, false);
    if (path && source) targets.push({ source, path });
  });

  const junctions = new Map<string, Point>();
  doc.connections?.forEach((c, i) => {
    const id = getConnectionId(c, i);
    if (!measurements.has(id)) return;
    const at = doc.view?.wires[id]?.tap;
    const match = at && nearest(targets.filter(t => formatEndpointKey(t.source) === formatEndpointKey(c.from)), at);
    const end = findWorldPortForEndpoint(ports, c.to);
    if (match && end) {
      junctions.set(id, match.tap);
      wirePaths.set(id, routeOrthogonalWire({ start: match.tap, end: end.position, endSide: end.side,
        obstacles: getDocumentObstacleRects(doc, new Set([end.resolved.ownerId])), obstaclePadding: 8 }));
    }
    // 已有的测量支线也可再次分支。只使用已经布好的路径，避免抽头互相依赖。
    const path = wirePaths.get(id);
    const pin = findWorldPortForEndpoint(ports, c.from);
    const source = pin && sourceFor(pin, false);
    if (path && source) targets.push({ source, path });
  });

  function measure(scope: WorldPortInfo, source?: ConnectionEndpoint, tap?: Point): WireResult {
    if (!source) return { error: unavailable };
    const to = endpoint(scope);
    if (incoming.has(formatEndpointKey(to))) return { error: '此通道已接线，请改用空闲通道，或先选中原线并删除。' };
    return { connection: { from: source, to }, tap };
  }

  function connect(a: WorldPortInfo, b: WorldPortInfo): WireResult {
    if (isScope(a)) return measure(a, sourceFor(b));
    if (isScope(b)) return measure(b, sourceFor(a));
    if (projected && (a.resolved.ownerId === 'BuckPWM' || b.resolved.ownerId === 'BuckPWM')) {
      const [pwm, other] = a.resolved.ownerId === 'BuckPWM' ? [a, b] : [b, a];
      const ep = endpoint(other);
      const duty = ep.portId === 'duty' && (ep.instanceId === 'self' ||
        doc.instances?.some(i => i.instanceId === ep.instanceId && i.targetProjectId === 'buck-pi'));
      if (pwm.resolved.port.portId === 'in' && (duty || (typeOf(other) === 'Constant' && ep.portId === 'out'))) {
        return { connection: { from: ep, to: endpoint(pwm) } };
      }
      if (pwm.resolved.port.portId === 'out' && ep.instanceId === stage?.gate.id && ep.portId === 'drive') {
        return { connection: { from: endpoint(pwm), to: ep } };
      }
      return { error: '内置 PWM 的输入只接占空比或常量，输出只接开关驱动或示波器。' };
    }
    if (isSamplePort(a) || isSamplePort(b)) {
      const [sample, other] = isSamplePort(a) ? [a, b] : [b, a];
      if (other.resolved.port.kind === 'physical') {
        return outputNet?.measurement && sourceFor(other)
          ? { connection: { from: outputNet.measurement, to: endpoint(sample) } }
          : { error: '电压采样只能连接降压电路的输出电压节点。' };
      }
    }
    if (doc.kind === 'circuit' && isLocalSignalBlock(typeOf(a)) !== isLocalSignalBlock(typeOf(b))) {
      return { error: '本地信号源和 PWM 只能接到本地 PWM 或示波器，不能驱动原生电路。' };
    }
    // 连接本地模块时工程输入向内输出，连接子工程时按工程声明方向。
    const output = (p: WorldPortInfo, other: WorldPortInfo) => p.resolved.port.direction ===
      (p.resolved.ownerKind === 'projectPort' && !(doc.kind === 'circuit' && other.resolved.ownerKind === 'instance') ? 'input' : 'output');
    const reverse = !output(a, b) && output(b, a);
    return { connection: { from: endpoint(reverse ? b : a), to: endpoint(reverse ? a : b) } };
  }

  function branch(scope: WorldPortInfo, at: Point, tolerance: number): WireResult {
    if (isSamplePort(scope) && outputNet?.measurement) {
      const from = outputNet.measurement;
      return nearest(outputNet.branches.map(path => ({ path, source: from })), at, tolerance)
        ? { connection: { from, to: endpoint(scope) } }
        : { error: '电压采样只能连接降压电路的输出电压节点。' };
    }
    const match = nearest(targets, at, tolerance);
    return measure(scope, match?.source, match?.tap);
  }

  return { isScope, isSamplePort, connect, branch, wirePaths, measurements, junctions };
}
