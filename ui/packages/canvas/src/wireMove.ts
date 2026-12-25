import { buildCircuitScene, derivedWireKey, routeSignature } from './circuitScene.js';
import { validateCircuitDomain } from './circuitValidation.js';
import { distancePointToSegment, findWorldPortForEndpoint, getDocumentObstacleRects, resolveAllWorldPorts, type WorldPortInfo } from './geometry.js';
import { getConnectionId } from './model.js';
import { isOrthogonalPath, routeOrthogonalWire, simplifyOrthogonalPath } from './routing.js';
import type { NetRouteLayout, Point, SchematicDocument, WireViewLayout } from './types.js';
import { pointKey } from './wireSegments.js';

/** 从按下鼠标时的图计算每一帧，避免多次拖动累计折点。工作台提交的原始文档可能不含展开的仪器。 */
export interface MoveWiring {
  document: SchematicDocument;
  ports: WorldPortInfo[];
  scene?: ReturnType<typeof buildCircuitScene>;
  paths: ReadonlyMap<string, Point[]>;
}

function initialWiring(document: SchematicDocument): MoveWiring {
  const ports = resolveAllWorldPorts(document);
  const paths = new Map<string, Point[]>();
  document.connections?.forEach((wire, i) => {
    const id = getConnectionId(wire, i);
    const path = document.view?.wires[id]?.waypoints;
    if (path?.length) paths.set(id, path);
  });
  const scene = document.kind === 'circuit'
    ? buildCircuitScene(document, validateCircuitDomain(document), ports, paths) : undefined;
  return { document, ports, scene, paths };
}

const same = (a: Point, b: Point) => Math.abs(a.x - b.x) < 1e-6 && Math.abs(a.y - b.y) < 1e-6;
const delta = (a: Point, b: Point) => ({ x: b.x - a.x, y: b.y - a.y });
const translate = (p: Point, d: Point) => ({ x: p.x + d.x, y: p.y + d.y });

/** 移动时只修改靠近端子的引线。下一处接点是固定端，不能随最近的拐角一起滑走。 */
export function moveWiring(before: SchematicDocument, after: SchematicDocument, start = initialWiring(before)) {
  const { document, ports, scene, paths } = start;
  const view = after.view!;
  const movedDoc = { ...document, view };
  const nextPorts = resolveAllWorldPorts(movedDoc);
  const changed = new Map<WorldPortInfo, WorldPortInfo>();
  for (const [i, port] of ports.entries()) {
    const next = nextPorts[i];
    if (next && !same(port.position, next.position)) changed.set(port, next);
  }
  if (!changed.size) return after;
  const obstacles = getDocumentObstacleRects(movedDoc);
  const wires = { ...view.wires };
  const saved = view.wires;
  const taps = Object.values(saved).flatMap(w => w.tap ? [w.tap] : []);
  const junctions = new Map(scene?.networks.map(n => [n.netId, [...n.junctions, ...taps]]));
  const movedBy = (pin: WorldPortInfo, shift: Point) => {
    const next = changed.get(pin);
    return next && same(delta(pin.position, next.position), shift);
  };
  const adjust = (path: Point[], from?: WorldPortInfo, to?: WorldPortInfo, stops = taps) => {
    const first = from && changed.get(from), last = to && changed.get(to);
    if (!first && !last) return path;
    if (first && last) {
      const shift = delta(from!.position, first.position);
      if (movedBy(to!, shift)) return path.map(p => translate(p, shift));
    }
    const reversed = !first;
    const pts = reversed ? [...path].reverse() : path;
    const [a, b] = pts;
    const pin = (first ?? last)!;
    const p = pin.position;
    const horizontal = Math.abs(a.y - b.y) < 1e-6;
    const axis = horizontal ? 'x' : 'y';
    let fixed: Point | undefined;
    for (const stop of stops) {
      if (same(stop, a) || distancePointToSegment(stop, a, b) > 1e-6) continue;
      if (!fixed || Math.abs(stop[axis] - a[axis]) < Math.abs(fixed[axis] - a[axis])) fixed = stop;
    }
    const anchor = fixed ?? b;
    const forward = (anchor[axis] - p[axis]) * Math.sign(b[axis] - a[axis]);
    let result: Point[];
    if (!fixed && pts.length > 2 && forward > 0) {
      // 最近的拐角沿第二段滑动；从第二个拐角起保持原坐标。
      const bend = horizontal ? { x: b.x, y: p.y } : { x: p.x, y: b.y };
      result = [p, bend, ...pts.slice(2)];
    } else if (!fixed && pts.length > 3 && forward <= 0) {
      // 元件越过原拐角时把紧邻引脚的短折线带到外侧，避免导线从背面穿过元件。
      const exit = p[axis] + Math.sign(b[axis] - a[axis]) * Math.max(10, Math.abs(b[axis] - a[axis]));
      result = [p, { ...p, [axis]: exit }, { ...pts[2], [axis]: exit }, ...pts.slice(2)];
    } else {
      const tail = pts.slice(fixed && !same(fixed, b) ? 1 : 2);
      if (forward > 0) {
        const offset = Math.sign(b[axis] - a[axis]) * Math.min(12, forward / 2);
        const corner = { ...p, [axis]: p[axis] + offset };
        result = [p, corner, { ...anchor, [axis]: corner[axis] }, anchor, ...tail];
      } else {
        // 越过旧拐角时仅为引脚至固定端这一段避障。
        const lead = routeOrthogonalWire({ start: p, startSide: pin.side, end: anchor,
          obstacles, obstaclePadding: 3, stubLength: 10 });
        result = [...lead, ...tail];
      }
    }
    const clean = simplifyOrthogonalPath(result);
    if (clean.length < 2) return [p, pts[pts.length - 1]];
    return reversed ? clean.reverse() : clean;
  };

  // 显式线按端口身份匹配，抽头一端不随代表元件移动。反向保存的折线同样有效。
  document.connections?.forEach((wire, i) => {
    const id = getConnectionId(wire, i);
    const layout = saved[id];
    const path = scene?.fullLeads.get(id) ?? paths.get(id) ?? layout?.waypoints;
    const a = findWorldPortForEndpoint(ports, wire.from), b = findWorldPortForEndpoint(ports, wire.to);
    const net = scene?.pinNets.get(`term:${wire.from.componentId ?? wire.from.instanceId}.${wire.from.portId}`);
    if (layout?.tap && a && b && changed.has(a)) {
      const shift = delta(a.position, changed.get(a)!.position);
      const parent = net && scene?.routeBases.get(net);
      // 只有母线与支路一起平移，才带走抽头。单独移动记录抽头的代表元件时，接点不动。
      if (movedBy(b, shift) && parent && parent.pins.every(pin => movedBy(pin, shift))) {
        wires[id] = { ...layout, tap: translate(layout.tap, shift), waypoints: layout.waypoints.map(p => translate(p, shift)) };
        return;
      }
    }
    if (!path || path.length < 2 || !isOrthogonalPath(path)) return;
    const portAt = (point: Point) => {
      if (layout?.tap && same(point, layout.tap)) return;
      return a && same(a.position, point) ? a : b && same(b.position, point) ? b : undefined;
    };
    const waypoints = adjust(path, portAt(path[0]), portAt(path[path.length - 1]), net ? junctions.get(net) : taps);
    // 其余自动线也保持拖动前的形状，避免新位置作为障碍物触发整图重排。
    if (waypoints !== path || (!layout?.waypoints?.length && paths.has(id))) {
      wires[id] = { ...layout, waypoints };
    }
  });

  const netRoutes: Record<string, NetRouteLayout> = Object.create(null);
  for (const [netId, base] of scene?.routeBases ?? []) {
    const at = new Map(base.pins.map(pin => [pointKey(pin.position), pin]));
    const pins = base.pins.map(pin => changed.get(pin) ?? pin);
    const signature = routeSignature({ pins, edges: base.edges });
    if (!base.pins.some(p => changed.has(p))) {
      netRoutes[netId] = { signature, branches: base.branches, rail: base.rail, ...(base.ground && { ground: base.ground }) };
      continue;
    }
    const shift = delta(base.pins[0].position, pins[0].position);
    const together = base.pins.every(pin => movedBy(pin, shift));
    const stops = junctions.get(netId);
    const shifted = (path: Point[]) => together
      ? path.map(p => translate(p, shift))
      : adjust(path, at.get(pointKey(path[0])), at.get(pointKey(path[path.length - 1])), stops);
    const branches = base.branches.map(shifted);
    const ground = base.ground && (together ? translate(base.ground, shift) : base.ground);
    netRoutes[netId] = { signature, branches, rail: base.rail, ...(ground && { ground }) };
    // 派生段的布局键由两个端点组成，端子移动后键与自定义折线必须同时更新。
    const renamed = new Map<string, WireViewLayout>();
    for (const [key, layout] of Object.entries(saved)) {
      const path = layout.waypoints;
      if (!key.startsWith('net:' + netId + ':') || path.length < 2 ||
          key !== derivedWireKey(netId, path[0], path[path.length - 1])) continue;
      const waypoints = shifted(path);
      if (waypoints === path || waypoints.length < 2) continue;
      delete wires[key];
      renamed.set(derivedWireKey(netId, waypoints[0], waypoints[waypoints.length - 1]), { ...layout, waypoints });
    }
    for (const [key, layout] of renamed) wires[key] = layout;
  }
  return { ...after, view: { ...view, wires, ...(Object.keys(netRoutes).length && { netRoutes }) } };
}
