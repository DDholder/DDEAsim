import { displayInstance, isBuckPwm } from './buckView.js';
import {
  getComponentSize,
  getInstanceSize,
  getProjectPortSize,
  resolveComponentPorts,
  resolveInstancePorts,
  resolveProjectPort,
} from './library.js';
import {
  DEFAULT_GRID_SIZE,
  getConnectionId,
  resolveNodePlacement,
} from './model.js';
import type {
  ConnectionEndpoint,
  NodePlacement,
  Point,
  PortSide,
  Rect,
  ResolvedPortInstance,
  SchematicDocument,
  ViewportState,
} from './types.js';

export function snapValueToGrid(value: number, gridSize = DEFAULT_GRID_SIZE): number {
  if (!Number.isFinite(gridSize) || gridSize <= 0) return value;
  return Math.round(value / gridSize) * gridSize;
}

export function snapPointToGrid(point: Point, gridSize = DEFAULT_GRID_SIZE): Point {
  return {
    x: snapValueToGrid(point.x, gridSize),
    y: snapValueToGrid(point.y, gridSize),
  };
}

export function worldToScreen(pt: Point, viewport: ViewportState): Point {
  return {
    x: pt.x * viewport.zoom + viewport.panX,
    y: pt.y * viewport.zoom + viewport.panY,
  };
}

export function screenToWorld(pt: Point, viewport: ViewportState): Point {
  const z = Math.max(0.05, viewport.zoom);
  return {
    x: (pt.x - viewport.panX) / z,
    y: (pt.y - viewport.panY) / z,
  };
}

export function rotateLocalPoint(offset: Point, rotationDeg: number): Point {
  const norm = (((rotationDeg % 360) + 360) % 360);
  if (norm === 90) return { x: -offset.y, y: offset.x };
  if (norm === 180) return { x: -offset.x, y: -offset.y };
  if (norm === 270) return { x: offset.y, y: -offset.x };
  if (norm === 0) return { ...offset };
  const rad = (norm * Math.PI) / 180;
  const c = Math.cos(rad);
  const s = Math.sin(rad);
  return {
    x: offset.x * c - offset.y * s,
    y: offset.x * s + offset.y * c,
  };
}

export function rotatePortSide(side: PortSide, rotationDeg: number): PortSide {
  const order: PortSide[] = ['right', 'bottom', 'left', 'top'];
  const idx = order.indexOf(side);
  const steps = Math.round((((rotationDeg % 360) + 360) % 360) / 90) % 4;
  return order[(idx + steps) % 4];
}

export function getNodeBoundingRect(
  placement: NodePlacement,
  baseSize: { width: number; height: number },
): Rect {
  const rot = (((placement.rotation ?? 0) % 360) + 360) % 360;
  const rotated90 = rot === 90 || rot === 270;
  const width = rotated90 ? baseSize.height : baseSize.width;
  const height = rotated90 ? baseSize.width : baseSize.height;
  return {
    x: placement.x - width / 2,
    y: placement.y - height / 2,
    width,
    height,
  };
}

export interface WorldPortInfo {
  resolved: ResolvedPortInstance;
  position: Point;
  side: PortSide;
  hitRadius?: number;
}

export function getDocumentObstacleRects(
  doc: SchematicDocument,
  excludeOwnerIds: ReadonlySet<string> = new Set(),
): Rect[] {
  const rects: Rect[] = [];
  for (const comp of doc.components ?? []) {
    if (excludeOwnerIds.has(comp.id)) continue;
    const placement = resolveNodePlacement(doc, 'component', comp.id);
    rects.push(getNodeBoundingRect(placement, getComponentSize(comp)));
  }
  for (const inst of doc.instances ?? []) {
    if (excludeOwnerIds.has(inst.instanceId)) continue;
    const placement = resolveNodePlacement(doc, 'instance', inst.instanceId);
    rects.push(getNodeBoundingRect(placement, getInstanceSize(inst)));
  }
  for (const port of doc.ports ?? []) {
    if (excludeOwnerIds.has(`port:${port.portId}`)) continue;
    const placement = resolveNodePlacement(doc, 'port', port.portId);
    rects.push(getNodeBoundingRect(placement, getProjectPortSize()));
  }
  return rects;
}

export function resolveAllWorldPorts(doc: SchematicDocument): WorldPortInfo[] {
  const defaultClockId =
    doc.clocks && doc.clocks.length > 0 ? doc.clocks[0].clockId : 'sample';
  const list: WorldPortInfo[] = [];
  const projected = doc.kind === 'circuit' && doc.components?.some(isBuckPwm);

  for (const port of doc.ports ?? []) {
    const placement = resolveNodePlacement(doc, 'port', port.portId);
    const resolved = resolveProjectPort(port);
    const rot = placement.rotation ?? 0;
    const off = rotateLocalPoint(resolved.localOffset, rot);
    list.push({
      resolved,
      position: { x: placement.x + off.x, y: placement.y + off.y },
      side: rotatePortSide(resolved.side, rot),
    });
    // 同一工程端口既与外部 PI 相连，也可从上方接到级内 PWM 或电压取样点。
    if (projected && (port.portId === 'duty' || port.portId === 'vout')) {
      const box = getNodeBoundingRect(placement, getProjectPortSize());
      list.push({ resolved, position: { x: placement.x, y: box.y }, side: 'top', hitRadius: 6 });
    }
  }

  for (const comp of doc.components ?? []) {
    const placement = resolveNodePlacement(doc, 'component', comp.id);
    const rot = placement.rotation ?? 0;
    for (const resolved of resolveComponentPorts(comp, defaultClockId, doc.connections)) {
      const off = rotateLocalPoint(resolved.localOffset, rot);
      list.push({
        resolved,
        position: { x: placement.x + off.x, y: placement.y + off.y },
        side: rotatePortSide(resolved.side, rot),
        // 给短输入线中段留出选中区域，避免两端引脚占满整个间隙。
        ...(projected && isBuckPwm(comp) ? { hitRadius: 6 } : {}),
      });
    }
  }

  for (const inst of doc.instances ?? []) {
    const placement = resolveNodePlacement(doc, 'instance', inst.instanceId);
    const rot = placement.rotation ?? 0;
    for (const resolved of resolveInstancePorts(displayInstance(doc, inst))) {
      const off = rotateLocalPoint(resolved.localOffset, rot);
      list.push({
        resolved,
        position: { x: placement.x + off.x, y: placement.y + off.y },
        side: rotatePortSide(resolved.side, rot),
      });
    }
  }

  return list;
}

export function findWorldPortForEndpoint(
  worldPorts: readonly WorldPortInfo[],
  endpoint: ConnectionEndpoint,
): WorldPortInfo | undefined {
  const ownerId = endpoint.componentId ? endpoint.componentId : endpoint.instanceId;
  return worldPorts.find((wp) => {
    if (ownerId === 'self') {
      return wp.resolved.ownerKind === 'projectPort' && wp.resolved.port.portId === endpoint.portId;
    }
    return wp.resolved.ownerId === ownerId && wp.resolved.port.portId === endpoint.portId;
  });
}

export function pointInRect(pt: Point, rect: Rect, padding = 0): boolean {
  return (
    pt.x >= rect.x - padding &&
    pt.x <= rect.x + rect.width + padding &&
    pt.y >= rect.y - padding &&
    pt.y <= rect.y + rect.height + padding
  );
}

function projection(pt: Point, a: Point, b: Point): Point {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const lenSq = dx * dx + dy * dy;
  if (lenSq <= 1e-12) {
    return a;
  }
  const t = Math.max(0, Math.min(1, ((pt.x - a.x) * dx + (pt.y - a.y) * dy) / lenSq));
  return { x: a.x + t * dx, y: a.y + t * dy };
}

export function distancePointToSegment(pt: Point, a: Point, b: Point): number {
  const p = projection(pt, a, b);
  return Math.hypot(pt.x - p.x, pt.y - p.y);
}

/** 选线、吸附和重绘使用同一投影。距离相同时优先后画的支路。 */
export function nearestPath<T extends { path: readonly Point[] }>(paths: Iterable<T>, at: Point, tolerance = Infinity) {
  let best: { target: T; tap: Point; distance: number; horizontal: boolean } | undefined;
  for (const target of paths) {
    const { path } = target;
    for (let i = 1; i < path.length; i++) {
      const a = path[i - 1], b = path[i];
      const tap = projection(at, a, b);
      const distance = Math.hypot(at.x - tap.x, at.y - tap.y);
      if (distance > tolerance) continue;
      tolerance = distance;
      best = { target, tap, distance, horizontal: a.y === b.y };
    }
  }
  return best;
}

export type CanvasHitTarget =
  | { kind: 'port'; port: WorldPortInfo }
  | { kind: 'component'; id: string }
  | { kind: 'instance'; id: string }
  | { kind: 'projectPort'; portId: string }
  | { kind: 'wire'; connectionId: string; index: number }
  | { kind: 'none' };

/** 点击和悬停共用最近端口。重叠端子优先命中可接线的那个，不跨过更近的端子误接。 */
export function hitTestPort(ports: readonly WorldPortInfo[], point: Point, radius = 10,
  compatible?: (port: WorldPortInfo) => boolean): WorldPortInfo | undefined {
  let closest: WorldPortInfo | undefined;
  let distance = radius;
  for (const p of ports) {
    const d = Math.hypot(point.x - p.position.x, point.y - p.position.y);
    if (d > distance || d > (p.hitRadius ?? radius)) continue;
    if (closest && d === distance && (!compatible || compatible(closest) || !compatible(p))) continue;
    closest = p;
    distance = d;
  }
  return closest;
}

export function hitTestDocument(
  doc: SchematicDocument,
  worldPoint: Point,
  wirePaths: ReadonlyMap<string, readonly Point[]>,
  portHitRadius = 10,
  wireHitTolerance = 7,
  compatible?: (port: WorldPortInfo) => boolean,
): CanvasHitTarget {
  const port = hitTestPort(resolveAllWorldPorts(doc), worldPoint, portHitRadius, compatible);
  if (port) return { kind: 'port', port };

  // Instances (reverse render order)
  const instances = doc.instances ?? [];
  for (let i = instances.length - 1; i >= 0; i -= 1) {
    const inst = instances[i];
    const rect = getNodeBoundingRect(
      resolveNodePlacement(doc, 'instance', inst.instanceId),
      getInstanceSize(inst),
    );
    if (pointInRect(worldPoint, rect)) {
      return { kind: 'instance', id: inst.instanceId };
    }
  }

  // Components
  const components = doc.components ?? [];
  for (let i = components.length - 1; i >= 0; i -= 1) {
    const comp = components[i];
    const rect = getNodeBoundingRect(
      resolveNodePlacement(doc, 'component', comp.id),
      getComponentSize(comp),
    );
    if (pointInRect(worldPoint, rect)) {
      return { kind: 'component', id: comp.id };
    }
  }

  // Project boundary ports
  const ports = doc.ports ?? [];
  for (let i = ports.length - 1; i >= 0; i -= 1) {
    const p = ports[i];
    const rect = getNodeBoundingRect(
      resolveNodePlacement(doc, 'port', p.portId),
      getProjectPortSize(),
    );
    if (pointInRect(worldPoint, rect)) {
      return { kind: 'projectPort', portId: p.portId };
    }
  }

  // Wires
  const hit = nearestPath((doc.connections ?? []).map((c, index) => {
    const connectionId = getConnectionId(c, index);
    return { connectionId, index, path: wirePaths.get(connectionId) ?? [] };
  }), worldPoint, wireHitTolerance);
  if (hit) return { kind: 'wire', connectionId: hit.target.connectionId, index: hit.target.index };

  return { kind: 'none' };
}
