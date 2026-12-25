import { buckStage, isBuckPwm } from './buckView.js';
import { resolveCustomPath, type buildCircuitScene } from './circuitScene.js';
import { findWorldPortForEndpoint, getDocumentObstacleRects, nearestPath, type WorldPortInfo } from './geometry.js';
import { isLocalSignalBlock, isNumericSource, isResistanceInput } from './library.js';
import { formatEndpointKey, getConnectionId } from './model.js';
import { controlClock, isPowerSwitch, isPwmTerminal, portMismatch, wiringDirection } from './portRules.js';
import { routeOrthogonalWire } from './routing.js';
import type { ConnectionDecl, ConnectionEndpoint, Point, SchematicDocument } from './types.js';

type TapPath = { source: ConnectionEndpoint; path: Point[] };
type WireResult = { connection: ConnectionDecl; tap?: Point } | { error: string };
const unavailable = '此处没有可测信号。请选择数值输出、降压级输出、PWM 正端或开关栅极。';

export function endpoint({ resolved }: WorldPortInfo): ConnectionEndpoint {
  return { instanceId: resolved.ownerId, portId: resolved.port.portId };
}

export function buildScopeWiring(doc: SchematicDocument, ports: WorldPortInfo[], paths: Map<string, Point[]>,
  scene?: ReturnType<typeof buildCircuitScene>) {
  const stage = buckStage(doc, true);
  const parts = new Map(doc.components?.map(c => [c.id, c]));
  const projected = doc.kind === 'circuit' && isBuckPwm(parts.get('BuckPWM'));
  const isSamplePort = (p: WorldPortInfo) => projected && p.resolved.ownerId === 'self' && p.resolved.port.portId === 'vout';
  const outputNet = scene?.networks.find(net => net.measurement);
  const typeOf = (p: WorldPortInfo) => parts.get(p.resolved.ownerId)?.type ?? '';
  const isPwmPin = (p: WorldPortInfo) => isPwmTerminal(typeOf(p), p.resolved.port.portId);
  const isOutputNode = (p: WorldPortInfo) => stage && outputNet && ['p', 'n'].includes(p.resolved.port.portId) &&
    parts.get(p.resolved.ownerId)?.[p.resolved.port.portId] === stage.coil.n;
  const isScope = (p: WorldPortInfo) => p.resolved.role === 'measurement';
  const direction = (p: WorldPortInfo, other: WorldPortInfo) => wiringDirection(doc.kind, p.resolved.port,
    p.resolved.ownerKind === 'projectPort', other.resolved.ownerKind === 'instance');
  const incoming = new Map(doc.connections?.map(c => [formatEndpointKey(c.to), c.from]));
  const resistanceSources = new Set<string>();
  const measurements = new Set<string>();
  const targets: TapPath[] = [];
  const numeric: TapPath[] = [];
  const electricalAt = (at: Point, tolerance: number) => nearestPath(scene?.conductors ?? [], at, tolerance);
  const wirePaths = new Map(paths);
  for (const [id, path] of scene?.projectedPaths ?? []) wirePaths.set(id, path);
  for (const id of scene?.hiddenWires ?? []) wirePaths.delete(id);

  function sourceFor(p: WorldPortInfo, followInput = true): ConnectionEndpoint | undefined {
    const ep = endpoint(p);
    if (isScope(p)) return;
    if (p.resolved.role === 'terminal') {
      // 读出的是两电极间的电压，不将负极、开关节点或地误报为电压源输出。
      if (isOutputNode(p) || (isPwmPin(p) && ep.portId === 'out') ||
          (isPowerSwitch(typeOf(p)) && ep.portId === 'drive')) return ep;
      return;
    }
    const driver = followInput && incoming.get(formatEndpointKey(ep));
    if (driver) {
      const pin = findWorldPortForEndpoint(ports, driver);
      return pin && sourceFor(pin, false);
    }
    if (doc.kind === 'control') {
      return p.resolved.port.direction === (ep.instanceId === 'self' ? 'input' : 'output') ? ep : undefined;
    }
    if (typeOf(p) === 'MeasurementProbe' && ep.portId === 'out') return ep;
    if (isLocalSignalBlock(typeOf(p)) && p.resolved.port.direction === 'output') return ep;
    if (stage && (ep.instanceId === 'self' || doc.instances?.some(i => i.instanceId === ep.instanceId && i.targetProjectId === 'buck-pi')) &&
        ['vout', 'duty'].includes(ep.portId)) return ep;
  }

  const outputPaths = scene?.conductors.filter(c => c.netId === outputNet?.netId) ?? [];
  if (outputNet?.measurement) {
    for (const { path } of outputPaths) targets.push({ source: outputNet.measurement, path });
  }
  for (const s of scene?.signals ?? []) {
    if (s.role === 'sample' || s.source.instanceId === stage?.gate.id) targets.push(s);
  }
  doc.connections?.forEach((c, i) => {
    const id = getConnectionId(c, i);
    const target = parts.get(c.to.componentId ?? c.to.instanceId);
    if (target?.type === 'Scope') {
      measurements.add(id);
      return;
    }
    const sourceId = c.from.componentId ?? c.from.instanceId;
    if (isResistanceInput(target?.type, c.to.portId) && isNumericSource(parts.get(sourceId)?.type, c.from.portId)) {
      resistanceSources.add(sourceId);
    }
    const path = wirePaths.get(id);
    const pin = findWorldPortForEndpoint(ports, c.from);
    const end = findWorldPortForEndpoint(ports, c.to);
    if (path && pin && end && pin.resolved.role === 'signal' && end.resolved.role === 'signal') {
      if (doc.view?.wires[id]?.tap) return;
      numeric.push({ source: c.from, path });
    }
    // 从正极线上抽头始终保存电源端点，即使原连接以栅极为起点。
    const source = end && isPwmPin(end) && end.resolved.port.portId === 'out' ? endpoint(end)
      : (pin && sourceFor(pin, false)) ?? (end?.resolved.role === 'terminal' && sourceFor(end, false));
    if (path && source && !outputPaths.some(c => c.id === id)) targets.push({ source, path });
  });

  const junctions = new Map(scene?.electricalTaps);
  const tapParents = new Map<string, { paths: Point[][]; reversed: boolean }>();
  for (const [id, info] of scene?.spurParents ?? []) {
    tapParents.set(id, { paths: info.paths, reversed: info.reversed });
  }
  // 先定位有向信号分支，再让示波器从最终线路上取样，避免对自身做投影。
  doc.connections?.forEach((c, i) => {
    const id = getConnectionId(c, i);
    const at = doc.view?.wires[id]?.tap;
    if (!at || measurements.has(id)) return;
    const end = findWorldPortForEndpoint(ports, c.to);
    const pin = findWorldPortForEndpoint(ports, c.from);
    if (pin?.resolved.role !== 'signal' || end?.resolved.role !== 'signal') return;
    const candidates = numeric.filter(t => formatEndpointKey(t.source) === formatEndpointKey(c.from));
    const hit = nearestPath(candidates, at);
    if (hit) {
      tapParents.set(id, { paths: candidates.map(t => t.path), reversed: false });
      junctions.set(id, hit.tap);
      const autoPath = routeOrthogonalWire({ start: hit.tap, end: end.position, endSide: end.side,
        obstacles: getDocumentObstacleRects(doc), obstaclePadding: 8 });
      wirePaths.set(id, resolveCustomPath(doc, id, autoPath) ?? autoPath);
    }
    const path = wirePaths.get(id);
    if (path) {
      numeric.push({ source: c.from, path });
      targets.push({ source: c.from, path });
    }
  });
  doc.connections?.forEach((c, i) => {
    const id = getConnectionId(c, i);
    if (!measurements.has(id)) return;
    const at = doc.view?.wires[id]?.tap;
    const candidates = targets.filter(t => formatEndpointKey(t.source) === formatEndpointKey(c.from));
    const match = at && nearestPath(candidates, at);
    const end = findWorldPortForEndpoint(ports, c.to);
    if (match && end) {
      tapParents.set(id, { paths: candidates.map(t => t.path), reversed: false });
      junctions.set(id, match.tap);
      const autoPath = routeOrthogonalWire({ start: match.tap, end: end.position, endSide: end.side,
        obstacles: getDocumentObstacleRects(doc, new Set([end.resolved.ownerId])), obstaclePadding: 8 });
      wirePaths.set(id, resolveCustomPath(doc, id, autoPath) ?? autoPath);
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
    if (isSamplePort(a) || isSamplePort(b)) {
      const [sample, other] = isSamplePort(a) ? [a, b] : [b, a];
      if (other.resolved.role === 'terminal') {
        return outputNet?.measurement && isOutputNode(other)
          ? { connection: { from: outputNet.measurement, to: endpoint(sample) } }
          : { error: '电压采样只能连接降压电路的输出电压节点。' };
      }
    }
    const mismatch = portMismatch(doc.kind, a.resolved, b.resolved);
    if (mismatch) return { error: mismatch };
    if (a.resolved.role === 'terminal') {
      // 两端均为无向电气端子。仅统一存储次序，反向点击仍是同一条线。
      const reverse = isPwmPin(b) && !isPwmPin(a);
      return { connection: { from: endpoint(reverse ? b : a), to: endpoint(reverse ? a : b) } };
    }
    const [source, target] = direction(a, b) === 'output' ? [a, b] : [b, a];
    if (direction(source, target) !== 'output' || direction(target, source) !== 'input') {
      return { error: '请将一个输出端口接到一个输入端口。' };
    }
    const from = endpoint(source), to = endpoint(target);
    const out = source.resolved.port, input = target.resolved.port;
    if (out.dtype !== input.dtype || out.width !== input.width) return { error: '端口的数据类型或位宽不匹配。' };
    if (doc.kind === 'control' && out.unit !== input.unit) return { error: '端口的单位不匹配。' };
    if (doc.kind === 'control' && controlClock(parts.get(from.instanceId), out) !== controlClock(parts.get(to.instanceId), input)) {
      return { error: '端口的时钟域不匹配，请插入 Hold 或 ZOH 模块。' };
    }
    const existing = incoming.get(formatEndpointKey(to));
    // 降压级的 PWM 占空比允许替换，单输入限制不适用于电气端子。
    const replace = projected && typeOf(target) === 'PWM';
    const reconnectPi = projected && target.resolved.ownerKind !== 'component' && existing &&
      formatEndpointKey(existing) === formatEndpointKey(from);
    if (existing && !replace && !reconnectPi) {
      return { error: '该输入已接线，请先删除原连线。' };
    }
    return { connection: { from, to } };
  }

  function branch(port: WorldPortInfo, at: Point, tolerance: number): WireResult {
    if (port.resolved.role === 'terminal') {
      const hit = electricalAt(at, tolerance);
      if (!hit) return { error: '请将电气端子接到电气导线或端子上。' };
      const { source, netId } = hit.target;
      const other = scene?.conductors.filter(c => c.netId !== netId) ?? [];
      if (nearestPath(other, hit.tap, 1e-5) || nearestPath(other, at, hit.distance + 1e-5)) {
        return { error: '此处有多条不同节点的导线，请沿目标导线稍微移开再接。' };
      }
      const to = endpoint(port);
      if (scene?.pinNets.get(`term:${to.instanceId}.${to.portId}`) === netId) {
        return { error: '该端子已接到这条导线上。' };
      }
      const check = connect(source, port);
      if ('error' in check) return check;
      // 分支只添加一条真实连接，不拆原线；接点是同一电网中的显示位置。
      return { connection: { from: endpoint(source), to }, tap: hit.tap };
    }
    if (isSamplePort(port) && outputNet?.measurement) {
      const from = outputNet.measurement;
      return nearestPath(outputPaths, at, tolerance)
        ? { connection: { from, to: endpoint(port) } }
        : { error: '电压采样只能连接降压电路的输出电压节点。' };
    }
    if (!isScope(port)) {
      const hit = nearestPath(numeric, at, tolerance);
      const pin = hit && findWorldPortForEndpoint(ports, hit.target.source);
      if (!pin || !hit || port.resolved.role !== 'signal' || direction(port, pin) !== 'input') {
        return { error: '请从数值输入端接入已有的数值线，不能并接两个输出。' };
      }
      const result = connect(pin, port);
      return 'error' in result ? result : { ...result, tap: hit.tap };
    }
    const match = nearestPath(targets, at, tolerance);
    return measure(port, match?.target.source, match?.tap);
  }

  return { isScope, isSamplePort, connect, branch, electricalAt, wirePaths, measurements, junctions, tapParents, resistanceSources };
}
