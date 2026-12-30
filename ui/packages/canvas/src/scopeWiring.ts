import { resolveCustomPath, tapExitAxis, type TapHit, type buildCircuitScene } from './circuitScene.js';
import { findWorldPortForEndpoint, getDocumentObstacleRects, nearestPath, type WorldPortInfo } from './geometry.js';
import { electricalNode, isLocalSignalBlock, isNumericSource, isResistanceInput, isWiringV2, solvedOutputs } from './library.js';
import { formatEndpointKey, getConnectionId } from './model.js';
import { controlClock, isPowerSwitch, isPwmTerminal, portMismatch, wiringDirection } from './portRules.js';
import { routeOrthogonalWire } from './routing.js';
import { isSignalTag } from './tagKind.js';
import type { ElectricalPickup } from './autoMeasurement.js';
import { buildRouteGraph, readRouteGraph, routeGraphJunctions, routeGraphWirePaths, type RouteGraph } from './routeGraph.js';
import { indexSignalSegments, signalSignature, type SignalSegment } from './signalSegments.js';
import type { ConnectionDecl, ConnectionEndpoint, Point, SchematicDocument } from './types.js';

type TapPath = { source: ConnectionEndpoint; path: Point[] };
type WireResult = { connection: ConnectionDecl; tap?: Point; pickup?: ElectricalPickup } | { error: string };
const unavailable = '此处没有可测信号。请选择数值输出，或从已接线的电气端子、导线上插入仪表。';

export function endpoint({ resolved }: WorldPortInfo): ConnectionEndpoint {
  return { instanceId: resolved.ownerId, portId: resolved.port.portId };
}

export function buildScopeWiring(doc: SchematicDocument, ports: WorldPortInfo[], paths: Map<string, Point[]>,
  scene?: ReturnType<typeof buildCircuitScene>) {
  const parts = new Map(doc.components?.map(c => [c.id, c]));
  const v2 = isWiringV2(doc);
  const typeOf = (p: WorldPortInfo) => parts.get(p.resolved.ownerId)?.type ?? '';
  const isPwmPin = (p: WorldPortInfo) => isPwmTerminal(typeOf(p), p.resolved.port.portId);
  const isNode = (p: WorldPortInfo) => {
    const pin = p.resolved.port.portId;
    const part = parts.get(p.resolved.ownerId);
    if (v2) return !!electricalNode(part, pin);
    const name = part?.[pin];
    return (pin === 'p' || pin === 'n') && part?.type !== 'MeasurementProbe' &&
      typeof name === 'string' && !!name && name !== '0';
  };
  const isScope = (p: WorldPortInfo) => p.resolved.role === 'measurement';
  const direction = (p: WorldPortInfo, other: WorldPortInfo) => wiringDirection(doc.kind, p.resolved.port,
    p.resolved.ownerKind === 'projectPort', !v2 && other.resolved.ownerKind === 'instance');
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
    if (v2 && p.resolved.port.kind === 'trigger') return;
    if (p.resolved.role === 'terminal') {
      if (v2) return isNode(p) ? ep : undefined;
      // 非接地节点取对地电压，差分电压由电压表的输出提供。
      if (isNode(p) || (isPwmPin(p) && ep.portId === 'out') ||
          (isPowerSwitch(typeOf(p)) && ep.portId === 'drive')) return ep;
      return;
    }
    const driver = followInput && incoming.get(formatEndpointKey(ep));
    if (driver) {
      const pin = findWorldPortForEndpoint(ports, driver);
      return pin && sourceFor(pin, false);
    }
    if (doc.kind === 'control' || v2) {
      return p.resolved.port.direction === (ep.instanceId === 'self' ? 'input' : 'output') ? ep : undefined;
    }
    if (['MeasurementProbe', 'Ammeter', 'From', 'SignalInput', 'PowerMeter', 'EnergyMeter'].includes(typeOf(p)) && ep.portId === 'out') return ep;
    if (solvedOutputs(parts.get(ep.instanceId)).some(out => out.portId === ep.portId)) return ep;
    if (isLocalSignalBlock(typeOf(p)) && p.resolved.port.direction === 'output') return ep;
    if (p.resolved.ownerKind !== 'component' && p.resolved.port.direction === 'output') return ep;
  }

  for (const { path, source, id } of scene?.conductors ?? []) {
    if (!id && isNode(source)) targets.push({ source: endpoint(source), path });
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
    const source = !v2 && end && isPwmPin(end) && end.resolved.port.portId === 'out' ? endpoint(end)
      : (pin && sourceFor(pin, false)) ?? (end?.resolved.role === 'terminal' && sourceFor(end, false));
    if (path && source) targets.push({ source, path });
  });

  const junctions = new Map(scene?.electricalTaps);
  const tapParents = new Map<string, { paths: Point[][]; reversed: boolean }>();
  let blockers: ReturnType<typeof getDocumentObstacleRects> | undefined;
  // 示波器与普通信号分支遵守同一规则。抽头可贴边，示波器本体仍然是障碍。
  function routeTap(id: string, hit: TapHit, end: WorldPortInfo, candidates: TapPath[]) {
    const { tap } = hit;
    const path = resolveCustomPath(doc, id, [tap, end.position]) ?? routeOrthogonalWire({
      start: tap, end: end.position, endSide: end.side, tapExitAxis: tapExitAxis(hit),
      obstacles: blockers ??= getDocumentObstacleRects(doc), obstaclePadding: 8,
    });
    wirePaths.set(id, path);
    if (path.length < 2) return;
    tapParents.set(id, { paths: candidates.map(t => t.path), reversed: false });
    junctions.set(id, tap);
  }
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
    if (hit) routeTap(id, hit, end, candidates);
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
    if (match && end) routeTap(id, match, end, candidates);
    // 已有的测量支线也可再次分支。只使用已经布好的路径，避免抽头互相依赖。
    const path = wirePaths.get(id);
    const pin = findWorldPortForEndpoint(ports, c.from);
    const source = pin && sourceFor(pin, false);
    if (path && source) targets.push({ source, path });
    if (v2 && path && source && pin?.resolved.role === 'signal') numeric.push({ source, path });
  });

  function measure(scope: WorldPortInfo, source?: ConnectionEndpoint, tap?: Point): WireResult {
    if (!source) return { error: unavailable };
    const to = endpoint(scope);
    if (incoming.has(formatEndpointKey(to))) return { error: '此通道已接线，请改用空闲通道，或先选中原线并删除。' };
    return { connection: { from: source, to }, tap };
  }

  const circuit = (v2 && doc.kind === 'circuit') || (doc.experiment?.workload as { kind?: string })?.kind === 'circuit-l1';
  function connectScope(scope: WorldPortInfo, pin: WorldPortInfo): WireResult {
    const terminal = endpoint(pin);
    if (!circuit || pin.resolved.role !== 'terminal' || (!v2 && !['p', 'n', 'gnd'].includes(terminal.portId)) ||
        typeOf(pin) === 'MeasurementProbe') return measure(scope, sourceFor(pin));
    const result = measure(scope, terminal);
    if ('error' in result) return result;
    const key = `term:${terminal.instanceId}.${terminal.portId}`;
    const node = electricalNode(parts.get(terminal.instanceId), terminal.portId, v2);
    if (typeof node !== 'string' || !node) return { error: '请先将被测端子接入电气网络。' };
    const tap = pin.position;
    const graph = scene?.conductors.find(c => c.netId === node && c.graph.pins.some(p => p.key === key))?.graph ??
      { netId: node, pins: [{ key, point: tap }], removed: [], segments: [] };
    const keys = graph.segments.filter(s => nearestPath([s], tap, 1e-5)).map(s => s.key);
    return { ...result, pickup: { scope: endpoint(scope), terminal, graph, tap, keys } };
  }

  function connect(a: WorldPortInfo, b: WorldPortInfo): WireResult {
    if (isScope(a)) return connectScope(a, b);
    if (isScope(b)) return connectScope(b, a);
    const mismatch = portMismatch(doc.kind, a.resolved, b.resolved);
    if (mismatch) return { error: mismatch };
    if (a.resolved.role === 'terminal') {
      // 两端均为无向电气端子。仅统一存储次序，反向点击仍是同一条线。
      const reverse = !v2 && isPwmPin(b) && !isPwmPin(a);
      return { connection: { from: endpoint(reverse ? b : a), to: endpoint(reverse ? a : b) } };
    }
    const [source, target] = direction(a, b) === 'output' ? [a, b] : [b, a];
    // 先允许接入尚未确定源类型的标签，解析后按真实端口重新检查。
    const tagged = isSignalTag(typeOf(source)) || isSignalTag(typeOf(target));
    if (!v2 && !tagged && typeOf(source) === 'Ammeter') return { error: '电流表的数值输出只能接示波器。' };
    if (direction(source, target) !== 'output' || direction(target, source) !== 'input') {
      return { error: '请将一个输出端口接到一个输入端口。' };
    }
    const from = endpoint(source), to = endpoint(target);
    const out = source.resolved.port, input = target.resolved.port;
    if (!tagged && (out.dtype !== input.dtype || out.width !== input.width)) return { error: '端口的数据类型或位宽不匹配。' };
    if (!tagged && doc.kind === 'control' && out.unit !== input.unit) return { error: '端口的单位不匹配。' };
    if (!tagged && doc.kind === 'control' && controlClock(parts.get(from.instanceId), out) !== controlClock(parts.get(to.instanceId), input)) {
      return { error: '端口的时钟域不匹配，请插入 Hold 或 ZOH 模块。' };
    }
    const existing = incoming.get(formatEndpointKey(to));
    // 单输入替换由一次编辑提交，避免短暂存在两个驱动。示波器通道仍需先断线。
    const replace = !v2 && doc.kind === 'circuit' && ((typeOf(target) === 'PWM' && input.portId === 'in') ||
      (target.resolved.ownerKind === 'instance' && typeOf(source) === 'MeasurementProbe'));
    if (existing && !replace) {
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
    const conductor = electricalAt(at, tolerance);
    if (circuit && conductor && (!match || conductor.distance <= match.distance + 1e-5) &&
        (v2 || (!isPwmPin(conductor.target.source) && conductor.target.source.resolved.port.portId !== 'drive'))) {
      const { graph } = conductor.target;
      const result = measure(port, endpoint(conductor.target.source), conductor.tap);
      if ('error' in result) return result;
      if (nearestPath(scene!.conductors.filter(c => c.graph !== graph), conductor.tap, 1e-5)) {
        return { error: '此处有多个电气网络交叉，请沿目标导线移开一点。' };
      }
      const near = 4 / (doc.view?.viewport?.zoom || 1);
      const keys = graph.segments.filter(s => nearestPath([s], conductor.tap, near)).map(s => s.key);
      return { ...result, pickup: { scope: endpoint(port), graph, tap: conductor.tap, keys } };
    }
    return measure(port, match?.target.source, match?.tap);
  }

  const routeGraphs = new Map<string, RouteGraph>();
  const signalSegments = new Map<string, SignalSegment>();
  const signalJunctions: { point: Point; wireIds: string[] }[] = [];
  const replacements = new Map<Point[], Point[]>();
  const electricalIds = new Set(scene?.conductors.map(c => c.id));
  const groups = new Map<string, { id: string; connection: ConnectionDecl; path: Point[] }[]>();
  doc.connections?.forEach((connection, index) => {
    const id = getConnectionId(connection, index), path = wirePaths.get(id);
    if (!path || electricalIds.has(id)) return;
    const key = `signal:${formatEndpointKey(connection.from)}`;
    const group = groups.get(key) ?? [];
    group.push({ id, connection, path });
    groups.set(key, group);
  });
  for (const [key, group] of groups) {
    const signature = signalSignature(group);
    const groupPins = new Map(group.flatMap(g => [g.connection.from, g.connection.to]).flatMap(ep => {
      const pin = findWorldPortForEndpoint(ports, ep);
      return pin ? [[`term:${pin.resolved.ownerId}.${pin.resolved.port.portId}`, pin] as const] : [];
    }));
    const pins = [...groupPins].map(([id, p]) => ({ id, point: p.position, side: p.side }));
    const cached = readRouteGraph(doc.view?.routeGraphs?.[key], signature, pins, key);
    const directions = cached && routeGraphWirePaths(cached);
    // 布局中混入别的源、缺失目标或终点不属于这条信号时，退回原始接线上的局部折点。
    const stored = directions && directions.size === group.length && group.every(({ id, connection }) => {
      const path = directions.get(id);
      const target = findWorldPortForEndpoint(ports, connection.to);
      if (!path?.length || !target) return false;
      const matches = (p: Point) => p.x === target.position.x && p.y === target.position.y;
      return matches(path[0]) || matches(path.at(-1)!);
    }) ? cached : undefined;
    const graph = stored ?? buildRouteGraph(key, signature, pins,
      group.map(g => ({ id: g.id, wireId: g.id, path: g.path, manual: !!doc.view?.wires[g.id]?.waypoints?.length })), new Map(group.flatMap(g => {
        const tap = junctions.get(g.id); return tap ? [[g.id, tap] as const] : [];
      })));
    routeGraphs.set(key, graph);
    const indexed = indexSignalSegments(graph, group);
    const dots = new Set(routeGraphJunctions(graph));
    const branches = new Map(graph.nodes.filter(n => dots.has(n.point)).map(n => [n.id, { point: n.point, ids: new Set<string>() }]));
    for (const [id, segment] of indexed) {
      signalSegments.set(id, segment);
      for (const node of [segment.edge.from, segment.edge.to]) {
        const branch = branches.get(node);
        if (branch) for (const wire of segment.wireIds) branch.ids.add(wire);
      }
    }
    for (const { point, ids } of branches.values()) signalJunctions.push({ point, wireIds: [...ids] });
    if (stored) {
      for (const [id, path] of routeGraphWirePaths(graph)) {
        const previous = wirePaths.get(id);
        if (previous) replacements.set(previous, path);
        wirePaths.set(id, path);
      }
      const points = new Map(graph.nodes.map(n => [n.id, n.point]));
      for (const { id } of group) {
        const at = points.get(graph.taps[id]);
        if (at) junctions.set(id, at);
        else {
          junctions.delete(id);
          tapParents.delete(id);
        }
      }
    }
  }
  for (const t of [...numeric, ...targets]) t.path = replacements.get(t.path) ?? t.path;
  for (const parent of tapParents.values()) parent.paths = parent.paths.map(path => replacements.get(path) ?? path);
  return { isScope, connect, branch, electricalAt, wirePaths, measurements, junctions, tapParents, routeGraphs,
    signalSegments, signalJunctions, resistanceSources };
}
