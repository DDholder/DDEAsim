import { isOrthogonalPath, routeOrthogonalWire, routeSidePenalty, simplifyOrthogonalPath } from './routing.js';
import type { Point, PortSide, Rect } from './types.js';

export const sameRoutePoint = (a: Point, b: Point) => a.x === b.x && a.y === b.y;
export const routePointKey = (p: Point) => `${p.x},${p.y}`;

export function pointOnRouteSegment(p: Point, a: Point, b: Point): boolean {
  return (a.x === b.x && p.x === a.x && p.y >= Math.min(a.y, b.y) && p.y <= Math.max(a.y, b.y)) ||
    (a.y === b.y && p.y === a.y && p.x >= Math.min(a.x, b.x) && p.x <= Math.max(a.x, b.x));
}

/** 与自动寻路使用相同的开矩形。贴边可通行，实体内部不可穿越。 */
export function routeClear(path: readonly Point[], obstacles: readonly Rect[] = []): boolean {
  return isOrthogonalPath(path, 0) && path.slice(1).every((b, i) => {
    const a = path[i];
    return !obstacles.some(r => r.width > 0 && r.height > 0 &&
      Math.min(a.x, b.x) < r.x + r.width && Math.max(a.x, b.x) > r.x &&
      Math.min(a.y, b.y) < r.y + r.height && Math.max(a.y, b.y) > r.y);
  });
}

export interface RouteShapeOptions {
  obstacles?: readonly Rect[];
  /** 仅用于等价路径之间的排序。端点允许向任何不穿越实体的方向连接。 */
  startSide?: PortSide;
  endSide?: PortSide;
  protectedPoints?: readonly Point[];
  protectedAxes?: readonly { axis: 'x' | 'y'; value: number }[];
}

export function validRouteShape(path: readonly Point[], options: RouteShapeOptions = {}): boolean {
  return path.length >= 2 && path.every(p => Number.isFinite(p.x) && Number.isFinite(p.y)) &&
    routeClear(path, options.obstacles) &&
    (options.protectedAxes ?? []).every(({ axis, value }) =>
      path.slice(1).some((b, i) => b[axis] === value && path[i][axis] === value && !sameRoutePoint(b, path[i]))) &&
    (options.protectedPoints ?? []).every(p => path.slice(1).some((b, i) => pointOnRouteSegment(p, path[i], b)));
}

function preferredPath(paths: Point[][], options: RouteShapeOptions) {
  const penalty = (p: Point[]) => routeSidePenalty(options.startSide, p[0], p[1]) +
    routeSidePenalty(options.endSide, p.at(-1)!, p.at(-2)!);
  const length = (p: Point[]) => p.slice(1).reduce((n, b, i) =>
    n + Math.abs(b.x - p[i].x) + Math.abs(b.y - p[i].y), 0);
  return paths.filter(p => validRouteShape(p, options)).sort((a, b) =>
    a.length - b.length || length(a) - length(b) || penalty(a) - penalty(b))[0];
}

/** 从两端保留到拖动段为止的原路径。若末端遇到实体，就在最近的可行边界转弯。
 * 两半都必须抵达同一拖动轴上的抓取点，且不能把抓取点留在实体内部。 */
export function fitDraggedSegment(left: Point[], right: Point[], axis: 'x' | 'y', middle: Point,
  obstacles: readonly Rect[], retained: RouteShapeOptions['protectedAxes']): Point[] | undefined {
  const along = axis === 'x' ? 'y' : 'x';
  const fit = (half: Point[]) => {
    const tip = half.at(-1)!;
    const anchor = half.at(-2);
    // 再次拉回空白区时释放自动绕行，保留用户手调的通道和局部折弯手势。
    if (half.length === 3 && retained && !retained.some(m => m.axis === along && m.value === tip[along])) {
      const direct = { ...half[0], [axis]: middle[axis] };
      if (routeClear([half[0], direct, middle], obstacles)) return [half[0], direct];
    }
    if (!anchor || routeClear([anchor, tip, middle], obstacles)) return half;
    const sign = Math.sign(middle[along] - anchor[along]);
    // 仅绕开端点所在的实体。普通导线被拖入其他元件时仍应拒绝预览。
    const boundaries = obstacles.filter(r => anchor.x >= r.x && anchor.x <= r.x + r.width &&
      anchor.y >= r.y && anchor.y <= r.y + r.height).map(r => along === 'x' ? r.x + (sign > 0 ? r.width : 0)
      : r.y + (sign > 0 ? r.height : 0))
      .filter(v => (v - anchor[along]) * sign > 0 && (middle[along] - v) * sign > 0)
      .sort((a, b) => sign * (a - b));
    for (const value of boundaries) {
      const bend = { ...anchor, [along]: value }, end = { ...tip, [along]: value };
      if (routeClear([anchor, bend, end, middle], obstacles)) return [...half.slice(0, -1), bend, end];
    }
  };
  const a = fit(left), b = fit(right);
  if (a && b) return simplifyOrthogonalPath([...a, ...[...b].reverse()], 0);
}

/** 压缩可直连的短回折；接点由图边端点保护，手势目标由 protectedPoints 保护。 */
export function normalizeRoutePath(path: readonly Point[], options: RouteShapeOptions = {}): Point[] {
  let result = simplifyOrthogonalPath(path, 0);
  // 封闭路径可能是真实环，交给拓扑校验，不能按两端重合折叠。
  if (path.length > 2 && sameRoutePoint(path[0], path.at(-1)!)) return path.map(p => ({ ...p }));
  for (let width = result.length - 1; width >= 2; width--) {
    for (let i = 0; i + width < result.length; i++) {
      const a = result[i], b = result[i + width];
      const bridges = a.x === b.x || a.y === b.y ? [[]] : [[{ x: a.x, y: b.y }], [{ x: b.x, y: a.y }]];
      const candidate = preferredPath(bridges.map(bridge =>
        simplifyOrthogonalPath([...result.slice(0, i + 1), ...bridge, ...result.slice(i + width)], 0))
        .filter(p => p.length < result.length), options);
      if (candidate) {
        result = candidate;
        width = result.length;
        break;
      }
    }
  }
  return result;
}

/** 从手势基线修复两端，优先保留远处的路径。局部候选不可行时才寻路。 */
export function reshapeRoutePath(path: readonly Point[], start: Point, end: Point, options: RouteShapeOptions = {}): Point[] | undefined {
  if (sameRoutePoint(start, end)) return [start, end];
  if (path.length < 2) return;
  const original = path.map(p => ({ ...p }));
  const shiftStart = { x: start.x - original[0].x, y: start.y - original[0].y };
  const shiftEnd = { x: end.x - original[original.length - 1].x, y: end.y - original[original.length - 1].y };
  if (sameRoutePoint(shiftStart, shiftEnd)) {
    const translated = original.map(p => ({ x: p.x + shiftStart.x, y: p.y + shiftStart.y }));
    translated[0] = { ...start };
    translated[translated.length - 1] = { ...end };
    if (validRouteShape(translated, options)) return normalizeRoutePath(translated, options);
  }
  if (original.length > 2) {
    const last = original.length - 1;
    const horizontalStart = original[0].y === original[1].y;
    const horizontalEnd = original[last].y === original[last - 1].y;
    original[0] = { ...start };
    original[last] = { ...end };
    if (horizontalStart) original[1].y = start.y; else original[1].x = start.x;
    if (horizontalEnd) original[last - 1].y = end.y; else original[last - 1].x = end.x;
    const adapted = normalizeRoutePath(original, options);
    if (validRouteShape(adapted, options)) return adapted;
  }
  const candidates: Point[][] = [
    [start, end],
    [start, { x: end.x, y: start.y }, end],
    [start, { x: start.x, y: end.y }, end],
  ];
  for (const { axis, value } of options.protectedAxes ?? []) {
    candidates.push([start, { ...start, [axis]: value }, { ...end, [axis]: value }, end]);
  }
  const local = preferredPath(candidates.map(p => simplifyOrthogonalPath(p, 0)), options);
  if (local) return local;
  const routed = routeOrthogonalWire({ start, end, startSide: options.startSide, endSide: options.endSide,
    obstacles: options.obstacles, obstaclePadding: 0 });
  const result = normalizeRoutePath(routed, options);
  return validRouteShape(result, options) ? result : undefined;
}
