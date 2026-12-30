import { snapValueToGrid } from './geometry.js';
import type { Point, PortSide, Rect } from './types.js';

export interface RouteOptions {
  start: Point;
  startSide?: PortSide;
  /** 起点为抽头时，优先沿指定轴离开母线，避免重叠改变实际分叉位置。 */
  tapExitAxis?: 'x' | 'y';
  end: Point;
  endSide?: PortSide;
  obstacles?: readonly Rect[];
  obstaclePadding?: number;
  /** 兼容旧调用。自动走线不再强制端口引出长度。 */
  stubLength?: number;
  bendPenalty?: number;
  gridSize?: number;
  /** 兼容旧调用。引脚朝向只在合法路径等价时作为偏好。 */
  preservePortDirections?: boolean;
}

export interface WireSegmentHandle {
  segmentIndex: number;
  orientation: 'horizontal' | 'vertical';
  midpoint: Point;
  length: number;
}

export interface WireCornerHandle {
  vertexIndex: number;
  point: Point;
}

export interface WireSnapOptions {
  previousGuide?: { axis: 'x' | 'y'; value: number };
  gridSize?: number;
  alignX?: readonly number[];
  alignY?: readonly number[];
  alignTolerance?: number;
  disableGridSnap?: boolean;
}

export interface WireDragResult {
  path: Point[];
  alignGuide?: { axis: 'x' | 'y'; value: number } | null;
}

export interface NearestWireSegment {
  segmentIndex: number;
  orientation: 'horizontal' | 'vertical';
  distance: number;
  projection: Point;
}

function directionOffset(side: PortSide | undefined, distance: number): Point {
  switch (side) {
    case 'left':
      return { x: -distance, y: 0 };
    case 'right':
      return { x: distance, y: 0 };
    case 'top':
      return { x: 0, y: -distance };
    case 'bottom':
      return { x: 0, y: distance };
    default:
      return { x: 0, y: 0 };
  }
}

export function isOrthogonalPath(points: readonly Point[], eps = 1e-6): boolean {
  if (points.length < 2) return true;
  for (let i = 0; i < points.length - 1; i += 1) {
    const dx = Math.abs(points[i + 1].x - points[i].x);
    const dy = Math.abs(points[i + 1].y - points[i].y);
    if (dx > eps && dy > eps) return false;
  }
  return true;
}

export function simplifyOrthogonalPath(points: readonly Point[], eps = 1e-6): Point[] {
  if (points.length === 0) return [];
  const deduped: Point[] = [{ x: points[0].x, y: points[0].y }];
  for (let i = 1; i < points.length; i += 1) {
    const prev = deduped[deduped.length - 1];
    const curr = points[i];
    if (Math.hypot(curr.x - prev.x, curr.y - prev.y) > eps) {
      deduped.push({ x: curr.x, y: curr.y });
    }
  }
  if (deduped.length <= 2) return deduped;

  const out: Point[] = [deduped[0]];
  for (let i = 1; i < deduped.length - 1; i += 1) {
    const a = out[out.length - 1];
    const b = deduped[i];
    const c = deduped[i + 1];
    const sameX = Math.abs(a.x - b.x) <= eps && Math.abs(b.x - c.x) <= eps;
    const sameY = Math.abs(a.y - b.y) <= eps && Math.abs(b.y - c.y) <= eps;
    if (!sameX && !sameY) {
      out.push(b);
    }
  }
  out.push(deduped[deduped.length - 1]);
  return out;
}

interface RouteBox { left: number; right: number; top: number; bottom: number }

function inside(p: Point, box: RouteBox): boolean {
  return p.x > box.left && p.x < box.right && p.y > box.top && p.y < box.bottom;
}

/** 矩形开内部禁止穿越。允许沿边走线，接点坐标不受栅格或近似合并影响。 */
function blocked(a: Point, b: Point, boxes: RouteBox[]): boolean {
  const x = Math.min(a.x, b.x), right = Math.max(a.x, b.x);
  const y = Math.min(a.y, b.y), bottom = Math.max(a.y, b.y);
  return boxes.some(r => x < r.right && right > r.left && y < r.bottom && bottom > r.top);
}

/** 朝向仅在几何代价相同时作为偏好，不限制端点能否出线。 */
export function routeSidePenalty(side: PortSide | undefined, pin: Point, adjacent: Point): number {
  if (!side) return 0;
  const direction = directionOffset(side, 1);
  return Number(direction.x !== Math.sign(adjacent.x - pin.x) || direction.y !== Math.sign(adjacent.y - pin.y));
}

interface RouteState {
  key: number;
  ix: number;
  iy: number;
  dir: number;
  cost: number;
  estimate: number;
  misses: number;
  parent?: RouteState;
}

function earlier(a: RouteState, b: RouteState) {
  return a.estimate < b.estimate || (a.estimate === b.estimate &&
    (a.misses < b.misses || (a.misses === b.misses && a.cost > b.cost)));
}

function enqueue(heap: RouteState[], node: RouteState) {
  let i = heap.length;
  while (i) {
    const up = (i - 1) >> 1;
    if (!earlier(node, heap[up])) break;
    heap[i] = heap[up];
    i = up;
  }
  heap[i] = node;
}

function dequeue(heap: RouteState[]) {
  const first = heap[0], last = heap.pop()!;
  if (!heap.length) return first;
  let i = 0;
  while (i * 2 + 1 < heap.length) {
    let child = i * 2 + 1;
    if (child + 1 < heap.length && earlier(heap[child + 1], heap[child])) child++;
    if (!earlier(heap[child], last)) break;
    heap[i] = heap[child];
    i = child;
  }
  heap[i] = last;
  return first;
}

const steps = [[1, 0, 1], [-1, 0, 1], [0, 1, 2], [0, -1, 2]] as const;

/** 直线、直角都被阻挡时才在端点和矩形边界的 Hanan 网格上搜索。 */
function routeAround(start: Point, end: Point, boxes: RouteBox[], penalty: number,
  startSide?: PortSide, endSide?: PortSide, tapExitAxis?: 'x' | 'y'): Point[] {
  if (start.x === end.x || start.y === end.y) {
    if ((!tapExitAxis || start[tapExitAxis] !== end[tapExitAxis]) && !blocked(start, end, boxes)) {
      return simplifyOrthogonalPath([start, end], 0);
    }
  } else {
    const elbows = [{ x: end.x, y: start.y }, { x: start.x, y: end.y }];
    const misses = (p: Point) => routeSidePenalty(startSide, start, p) + routeSidePenalty(endSide, end, p);
    if (misses(elbows[1]) < misses(elbows[0])) elbows.reverse();
    for (const p of elbows) {
      if (tapExitAxis && p[tapExitAxis] === start[tapExitAxis]) continue;
      if (!blocked(start, p, boxes) && !blocked(p, end, boxes)) return [{ ...start }, p, { ...end }];
    }
  }

  // 远处元件即使只投影到某一坐标轴上，也会让完整网格多出大量行列。
  // 先在端点包围盒内求解。绕行碰到盒外障碍时扩大范围，最终回到全图。
  let left = Math.min(start.x, end.x), right = Math.max(start.x, end.x);
  let top = Math.min(start.y, end.y), bottom = Math.max(start.y, end.y);
  const search = (active: RouteBox[]) => searchGrid(start, end, active, penalty, startSide, endSide, tapExitAxis);
  for (let pass = 0; pass < 2; pass++) {
    const active = boxes.filter(r => r.left <= right && r.right >= left && r.top <= bottom && r.bottom >= top);
    const path = search(active);
    if (active.length === boxes.length || !path.length ||
        !path.some((p, i) => i > 0 && blocked(path[i - 1], p, boxes))) return path;
    // 两侧等长的绕行可能先后受阻，同时把当前障碍的两侧纳入下一轮。
    for (const r of active) {
      left = Math.min(left, r.left);
      right = Math.max(right, r.right);
      top = Math.min(top, r.top);
      bottom = Math.max(bottom, r.bottom);
    }
  }
  return search(boxes);
}

function searchGrid(start: Point, end: Point, boxes: RouteBox[], penalty: number,
  startSide?: PortSide, endSide?: PortSide, tapExitAxis?: 'x' | 'y'): Point[] {
  const xAxis = new Set([start.x, end.x]), yAxis = new Set([start.y, end.y]);
  for (const r of boxes) {
    xAxis.add(r.left).add(r.right);
    yAxis.add(r.top).add(r.bottom);
  }
  const xs = [...xAxis].sort((a, b) => a - b), ys = [...yAxis].sort((a, b) => a - b);
  const sx = xs.indexOf(start.x), sy = ys.indexOf(start.y);
  const ex = xs.indexOf(end.x), ey = ys.indexOf(end.y);
  const key = (i: number, j: number, direction: number) => (j * xs.length + i) * 3 + direction;
  // 代价按曼哈顿线长与折弯数计算。只有代价相同时才用朝向偏好决胜。
  const initial = { key: key(sx, sy, 0), ix: sx, iy: sy, dir: 0, cost: 0, estimate: 0, misses: 0 };
  const pending: RouteState[] = [initial];
  const best = new Map<number, RouteState>([[initial.key, initial]]);
  while (pending.length) {
    const state = dequeue(pending);
    if (best.get(state.key) !== state) continue;
    if (state.ix === ex && state.iy === ey) {
      const path: Point[] = [];
      for (let s: RouteState | undefined = state; s; s = s.parent) path.push({ x: xs[s.ix], y: ys[s.iy] });
      return simplifyOrthogonalPath(path.reverse(), 0);
    }
    const a = { x: xs[state.ix], y: ys[state.iy] };
    for (const [dx, dy, dir] of steps) {
      if (!state.dir && tapExitAxis && (tapExitAxis === 'x') !== (dir === 1)) continue;
      const ix = state.ix + dx, iy = state.iy + dy;
      if (ix < 0 || iy < 0 || ix >= xs.length || iy >= ys.length) continue;
      // 避免为了满足抽头方向先迈一步，再原路退回起点。
      if (ix === sx && iy === sy) continue;
      const b = { x: xs[ix], y: ys[iy] };
      const cost = state.cost + Math.abs(a.x - b.x) + Math.abs(a.y - b.y) +
        (state.dir && state.dir !== dir ? penalty : 0);
      const misses = state.misses + (!state.dir ? routeSidePenalty(startSide, start, b) : 0) +
        (ix === ex && iy === ey ? routeSidePenalty(endSide, end, a) : 0);
      const id = key(ix, iy, dir), prev = best.get(id);
      if (prev && (prev.cost < cost || (prev.cost === cost && prev.misses <= misses))) continue;
      if (blocked(a, b, boxes)) continue;
      const mustTurn = dir === 1 ? iy !== ey : ix !== ex;
      const estimate = cost + Math.abs(end.x - b.x) + Math.abs(end.y - b.y) + (mustTurn ? penalty : 0);
      const next = { key: id, ix, iy, dir, cost, estimate, misses, parent: state };
      best.set(id, next);
      enqueue(pending, next);
    }
  }
  return [];
}

/** 两端按固定接点处理。缓冲区可以退让，实体内部不可穿越，无合法路径时返回空数组。 */
export function routeOrthogonalWire(options: RouteOptions): Point[] {
  const { start, end, startSide, endSide, obstacles = [], obstaclePadding = 14, bendPenalty = 28 } = options;
  if (![start.x, start.y, end.x, end.y].every(Number.isFinite)) return [];
  const padding = Number.isFinite(obstaclePadding) ? Math.max(0, obstaclePadding) : 14;
  const bodies: RouteBox[] = [], padded: RouteBox[] = [];
  for (const r of obstacles) {
    if (r.width <= 0 || r.height <= 0) continue;
    const body = { left: r.x, right: r.x + r.width, top: r.y, bottom: r.y + r.height };
    if (![body.left, body.right, body.top, body.bottom].every(Number.isFinite)) return [];
    if (inside(start, body) || inside(end, body)) return [];
    bodies.push(body);
    const box = { left: body.left - padding, right: body.right + padding,
      top: body.top - padding, bottom: body.bottom + padding };
    // 引脚常在所属元件边界上。只退让挡住端点的缓冲层，保留元件本体。
    padded.push(!padding || inside(start, box) || inside(end, box) ? body : box);
  }
  const penalty = Number.isFinite(bendPenalty) ? Math.max(0, bendPenalty) : 28;
  const relax = padded.some((box, index) => box !== bodies[index]);
  if (options.tapExitAxis) {
    const exit = (boxes: RouteBox[]) => routeAround(start, end, boxes, penalty, startSide, endSide, options.tapExitAxis);
    const preferred = exit(padded);
    if (preferred.length) return preferred;
    if (relax) {
      const tight = exit(bodies);
      if (tight.length) return tight;
    }
  }
  // 普通连线从任一端起画都得到同一通道。
  const reverse = start.x > end.x || (start.x === end.x && start.y > end.y);
  const search = (boxes: RouteBox[]) => reverse
    ? routeAround(end, start, boxes, penalty, endSide, startSide).reverse()
    : routeAround(start, end, boxes, penalty, startSide, endSide);
  const path = search(padded);
  return path.length || !relax ? path : search(bodies);
}

/**
 * Extracts midpoint drag handles for each orthogonal wire segment of sufficient length.
 */
export function extractWireSegmentHandles(
  points: readonly Point[],
  minSegmentLength = 12,
): WireSegmentHandle[] {
  const handles: WireSegmentHandle[] = [];
  for (let i = 0; i < points.length - 1; i += 1) {
    const a = points[i];
    const b = points[i + 1];
    const dx = Math.abs(b.x - a.x);
    const dy = Math.abs(b.y - a.y);
    const len = dx + dy;
    if (len < minSegmentLength) continue;
    const orientation: 'horizontal' | 'vertical' = dx >= dy ? 'horizontal' : 'vertical';
    handles.push({
      segmentIndex: i,
      orientation,
      midpoint: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 },
      length: len,
    });
  }
  return handles;
}

/**
 * Drags an orthogonal segment interactively to `targetPos`, preserving anchored start/end pins
 * and guaranteeing every resulting segment remains strictly orthogonal.
 */
export function dragWireSegmentHandle(
  points: readonly Point[],
  segmentIndex: number,
  targetPos: Point,
  gridSize?: number,
): Point[] {
  if (points.length < 2 || segmentIndex < 0 || segmentIndex >= points.length - 1) {
    return points.map((p) => ({ ...p }));
  }

  const pts = points.map((p) => ({ ...p }));
  const a = pts[segmentIndex];
  const b = pts[segmentIndex + 1];
  const isHorizontal = Math.abs(b.x - a.x) >= Math.abs(b.y - a.y);

  const snappedX = gridSize && gridSize > 0 ? snapValueToGrid(targetPos.x, gridSize) : targetPos.x;
  const snappedY = gridSize && gridSize > 0 ? snapValueToGrid(targetPos.y, gridSize) : targetPos.y;

  const isFirst = segmentIndex === 0;
  const isLast = segmentIndex === pts.length - 2;

  if (isFirst && isLast) {
    // Single straight segment between two pins: split into a clean 3-segment U/Z shape
    const mid = isHorizontal ? snappedY : snappedX;
    if (isHorizontal) {
      return simplifyOrthogonalPath([
        pts[0],
        { x: pts[0].x, y: mid },
        { x: pts[1].x, y: mid },
        pts[1],
      ]);
    }
    return simplifyOrthogonalPath([
      pts[0],
      { x: mid, y: pts[0].y },
      { x: mid, y: pts[1].y },
      pts[1],
    ]);
  }

  if (isFirst) {
    // Keep pts[0] anchored at pin; insert elbow before dragged segment
    const orig0 = { ...pts[0] };
    if (isHorizontal) {
      pts[0] = { x: orig0.x, y: snappedY };
      pts[1] = { x: pts[1].x, y: snappedY };
      return simplifyOrthogonalPath([orig0, ...pts]);
    }
    pts[0] = { x: snappedX, y: orig0.y };
    pts[1] = { x: snappedX, y: pts[1].y };
    return simplifyOrthogonalPath([orig0, ...pts]);
  }

  if (isLast) {
    // Keep pts[last] anchored at pin; insert elbow after dragged segment
    const lastIdx = pts.length - 1;
    const origLast = { ...pts[lastIdx] };
    if (isHorizontal) {
      pts[lastIdx - 1] = { x: pts[lastIdx - 1].x, y: snappedY };
      pts[lastIdx] = { x: origLast.x, y: snappedY };
      return simplifyOrthogonalPath([...pts, origLast]);
    }
    pts[lastIdx - 1] = { x: snappedX, y: pts[lastIdx - 1].y };
    pts[lastIdx] = { x: snappedX, y: origLast.y };
    return simplifyOrthogonalPath([...pts, origLast]);
  }

  // Interior segment: shift both endpoints along the perpendicular axis
  if (isHorizontal) {
    pts[segmentIndex] = { x: pts[segmentIndex].x, y: snappedY };
    pts[segmentIndex + 1] = { x: pts[segmentIndex + 1].x, y: snappedY };
  } else {
    pts[segmentIndex] = { x: snappedX, y: pts[segmentIndex].y };
    pts[segmentIndex + 1] = { x: snappedX, y: pts[segmentIndex + 1].y };
  }
  return simplifyOrthogonalPath(pts);
}

/**
 * 提取所有相邻线段互相垂直的内部 90° 拐角手柄。
 */
export function extractWireCornerHandles(
  points: readonly Point[],
  eps = 1e-6,
): WireCornerHandle[] {
  const handles: WireCornerHandle[] = [];
  for (let i = 1; i < points.length - 1; i += 1) {
    const a = points[i - 1];
    const b = points[i];
    const c = points[i + 1];
    const dx1 = Math.abs(b.x - a.x);
    const dy1 = Math.abs(b.y - a.y);
    const dx2 = Math.abs(c.x - b.x);
    const dy2 = Math.abs(c.y - b.y);
    if (dx1 + dy1 <= eps || dx2 + dy2 <= eps) continue;
    const prevHoriz = dx1 >= dy1;
    const nextHoriz = dx2 >= dy2;
    if (prevHoriz !== nextHoriz) {
      handles.push({ vertexIndex: i, point: { x: b.x, y: b.y } });
    }
  }
  return handles;
}

/**
 * 单轴吸附：优先磁吸对齐参考坐标，其次按细网格吸附，禁用网格时按 1 单位取整微调。
 */
export function snapWireAxis(
  value: number,
  gridSize?: number,
  alignValues?: readonly number[],
  alignTolerance = 6,
  disableGridSnap = false,
): { value: number; snapped: boolean; delta: number } {
  if (alignValues && alignValues.length > 0 && alignTolerance > 0) {
    let bestVal: number | null = null;
    let bestDist = alignTolerance;
    for (const candidate of alignValues) {
      if (!Number.isFinite(candidate)) continue;
      const d = Math.abs(value - candidate);
      if (d <= bestDist) {
        bestDist = d;
        bestVal = candidate;
      }
    }
    if (bestVal !== null) {
      return { value: bestVal, snapped: true, delta: bestDist };
    }
  }
  if (disableGridSnap || !gridSize || gridSize <= 0) {
    const rounded = Math.round(value);
    return { value: rounded, snapped: false, delta: Math.abs(value - rounded) };
  }
  const snapped = snapValueToGrid(value, gridSize);
  return { value: snapped, snapped: false, delta: Math.abs(value - snapped) };
}

/**
 * 支持细网格、参考线磁吸对齐与 Shift 无吸附的正交线段拖动。
 */
export function dragWireSegmentWithSnap(
  points: readonly Point[],
  segmentIndex: number,
  targetPos: Point,
  options: WireSnapOptions = {},
): WireDragResult {
  if (points.length < 2 || segmentIndex < 0 || segmentIndex >= points.length - 1) {
    return { path: points.map((p) => ({ ...p })), alignGuide: null };
  }
  const pts = points.map((p) => ({ ...p }));
  const a = pts[segmentIndex];
  const b = pts[segmentIndex + 1];
  const isHorizontal = Math.abs(b.y - a.y) <= Math.abs(b.x - a.x);
  const { gridSize, alignX, alignY, alignTolerance = 6, disableGridSnap = false } = options;

  const snapResult = isHorizontal
    ? snapWireAxis(targetPos.y, gridSize, alignY, alignTolerance, disableGridSnap)
    : snapWireAxis(targetPos.x, gridSize, alignX, alignTolerance, disableGridSnap);
  const coord = snapResult.value;
  const alignGuide = snapResult.snapped
    ? { axis: isHorizontal ? ('y' as const) : ('x' as const), value: coord }
    : null;

  const isFirst = segmentIndex === 0;
  const isLast = segmentIndex === pts.length - 2;

  if (isFirst && isLast) {
    const path = isHorizontal
      ? simplifyOrthogonalPath([pts[0], { x: pts[0].x, y: coord }, { x: pts[1].x, y: coord }, pts[1]])
      : simplifyOrthogonalPath([pts[0], { x: coord, y: pts[0].y }, { x: coord, y: pts[1].y }, pts[1]]);
    return { path, alignGuide };
  }

  if (isFirst) {
    const orig0 = { ...pts[0] };
    if (isHorizontal) {
      pts[0] = { x: orig0.x, y: coord };
      pts[1] = { x: pts[1].x, y: coord };
    } else {
      pts[0] = { x: coord, y: orig0.y };
      pts[1] = { x: coord, y: pts[1].y };
    }
    return { path: simplifyOrthogonalPath([orig0, ...pts]), alignGuide };
  }

  if (isLast) {
    const lastIdx = pts.length - 1;
    const origLast = { ...pts[lastIdx] };
    if (isHorizontal) {
      pts[lastIdx - 1] = { x: pts[lastIdx - 1].x, y: coord };
      pts[lastIdx] = { x: origLast.x, y: coord };
    } else {
      pts[lastIdx - 1] = { x: coord, y: pts[lastIdx - 1].y };
      pts[lastIdx] = { x: coord, y: origLast.y };
    }
    return { path: simplifyOrthogonalPath([...pts, origLast]), alignGuide };
  }

  if (isHorizontal) {
    pts[segmentIndex] = { x: pts[segmentIndex].x, y: coord };
    pts[segmentIndex + 1] = { x: pts[segmentIndex + 1].x, y: coord };
  } else {
    pts[segmentIndex] = { x: coord, y: pts[segmentIndex].y };
    pts[segmentIndex + 1] = { x: coord, y: pts[segmentIndex + 1].y };
  }
  return { path: simplifyOrthogonalPath(pts), alignGuide };
}

/**
 * 二维拖动内部 90° 拐角，联动更新前后两条相邻正交线段并保持首尾端点不变。
 */
export function dragWireCornerHandle(
  points: readonly Point[],
  vertexIndex: number,
  targetPos: Point,
  options: WireSnapOptions = {},
): WireDragResult {
  if (points.length < 3 || vertexIndex <= 0 || vertexIndex >= points.length - 1) {
    return { path: points.map((p) => ({ ...p })), alignGuide: null };
  }
  const { gridSize, alignX, alignY, alignTolerance = 6, disableGridSnap = false } = options;
  const sx = snapWireAxis(targetPos.x, gridSize, alignX, alignTolerance, disableGridSnap);
  const sy = snapWireAxis(targetPos.y, gridSize, alignY, alignTolerance, disableGridSnap);
  const newX = sx.value;
  const newY = sy.value;
  const alignGuide =
    sx.snapped && (!sy.snapped || sx.delta <= sy.delta)
      ? { axis: 'x' as const, value: newX }
      : sy.snapped
        ? { axis: 'y' as const, value: newY }
        : null;

  const pts = points.map((p) => ({ ...p }));
  const prev = pts[vertexIndex - 1];
  const curr = pts[vertexIndex];
  const next = pts[vertexIndex + 1];
  const prevHoriz = Math.abs(curr.y - prev.y) <= Math.abs(curr.x - prev.x);
  const nextHoriz = Math.abs(next.y - curr.y) <= Math.abs(next.x - curr.x);
  const lastIdx = pts.length - 1;

  const prefix: Point[] = [];
  if (vertexIndex - 1 === 0) {
    prefix.push({ ...pts[0] });
    pts[0] = prevHoriz ? { x: pts[0].x, y: newY } : { x: newX, y: pts[0].y };
  } else {
    pts[vertexIndex - 1] = prevHoriz ? { x: prev.x, y: newY } : { x: newX, y: prev.y };
  }

  pts[vertexIndex] = { x: newX, y: newY };

  const suffix: Point[] = [];
  if (vertexIndex + 1 === lastIdx) {
    suffix.push({ ...pts[lastIdx] });
    pts[lastIdx] = nextHoriz ? { x: pts[lastIdx].x, y: newY } : { x: newX, y: pts[lastIdx].y };
  } else {
    pts[vertexIndex + 1] = nextHoriz ? { x: next.x, y: newY } : { x: newX, y: next.y };
  }

  return {
    path: simplifyOrthogonalPath([...prefix, ...pts, ...suffix]),
    alignGuide,
  };
}

/**
 * Ctrl + 拖动线段：在抓取位置拆分线段，保留较远一侧不动，移动较近一侧形成 Z 型折弯。
 */
export function splitAndDragWireSegment(
  points: readonly Point[],
  segmentIndex: number,
  grabPos: Point,
  targetPos: Point,
  options: WireSnapOptions = {},
): WireDragResult {
  if (points.length < 2 || segmentIndex < 0 || segmentIndex >= points.length - 1) {
    return { path: points.map((p) => ({ ...p })), alignGuide: null };
  }
  const { gridSize, alignX, alignY, alignTolerance = 6, disableGridSnap = false } = options;
  const a = points[segmentIndex];
  const b = points[segmentIndex + 1];
  const isHorizontal = Math.abs(b.y - a.y) <= Math.abs(b.x - a.x);

  const minAlong = isHorizontal ? Math.min(a.x, b.x) : Math.min(a.y, b.y);
  const maxAlong = isHorizontal ? Math.max(a.x, b.x) : Math.max(a.y, b.y);
  const rawSplit = isHorizontal ? grabPos.x : grabPos.y;
  const clampedRaw = Math.max(minAlong, Math.min(maxAlong, rawSplit));
  const splitSnap = isHorizontal
    ? snapWireAxis(clampedRaw, gridSize, alignX, alignTolerance, disableGridSnap)
    : snapWireAxis(clampedRaw, gridSize, alignY, alignTolerance, disableGridSnap);
  const splitCoord = Math.max(minAlong, Math.min(maxAlong, splitSnap.value));

  if (splitCoord - minAlong <= 1 || maxAlong - splitCoord <= 1) {
    return dragWireSegmentWithSnap(points, segmentIndex, targetPos, options);
  }

  const moveSnap = isHorizontal
    ? snapWireAxis(targetPos.y, gridSize, alignY, alignTolerance, disableGridSnap)
    : snapWireAxis(targetPos.x, gridSize, alignX, alignTolerance, disableGridSnap);
  const targetCoord = moveSnap.value;
  const alignGuide = moveSnap.snapped
    ? { axis: isHorizontal ? ('y' as const) : ('x' as const), value: targetCoord }
    : null;

  const distA = Math.abs(splitCoord - (isHorizontal ? a.x : a.y));
  const distB = Math.abs(splitCoord - (isHorizontal ? b.x : b.y));
  const moveStartSide = distA <= distB;
  const isFirst = segmentIndex === 0;
  const isLast = segmentIndex === points.length - 2;

  const before = points.slice(0, segmentIndex).map((p) => ({ ...p }));
  const after = points.slice(segmentIndex + 2).map((p) => ({ ...p }));

  let middle: Point[];
  if (moveStartSide) {
    if (isHorizontal) {
      middle = isFirst
        ? [
            { x: a.x, y: a.y },
            { x: a.x, y: targetCoord },
            { x: splitCoord, y: targetCoord },
            { x: splitCoord, y: a.y },
            { x: b.x, y: b.y },
          ]
        : [
            { x: a.x, y: targetCoord },
            { x: splitCoord, y: targetCoord },
            { x: splitCoord, y: a.y },
            { x: b.x, y: b.y },
          ];
    } else {
      middle = isFirst
        ? [
            { x: a.x, y: a.y },
            { x: targetCoord, y: a.y },
            { x: targetCoord, y: splitCoord },
            { x: a.x, y: splitCoord },
            { x: b.x, y: b.y },
          ]
        : [
            { x: targetCoord, y: a.y },
            { x: targetCoord, y: splitCoord },
            { x: a.x, y: splitCoord },
            { x: b.x, y: b.y },
          ];
    }
  } else if (isHorizontal) {
    middle = isLast
      ? [
          { x: a.x, y: a.y },
          { x: splitCoord, y: b.y },
          { x: splitCoord, y: targetCoord },
          { x: b.x, y: targetCoord },
          { x: b.x, y: b.y },
        ]
      : [
          { x: a.x, y: a.y },
          { x: splitCoord, y: b.y },
          { x: splitCoord, y: targetCoord },
          { x: b.x, y: targetCoord },
        ];
  } else {
    middle = isLast
      ? [
          { x: a.x, y: a.y },
          { x: b.x, y: splitCoord },
          { x: targetCoord, y: splitCoord },
          { x: targetCoord, y: b.y },
          { x: b.x, y: b.y },
        ]
      : [
          { x: a.x, y: a.y },
          { x: b.x, y: splitCoord },
          { x: targetCoord, y: splitCoord },
          { x: targetCoord, y: b.y },
        ];
  }

  return {
    path: simplifyOrthogonalPath([...before, ...middle, ...after]),
    alignGuide,
  };
}

/**
 * 查找距 `worldPt` 最近且在容差范围内的正交线段。
 */
export function findNearestWireSegment(
  points: readonly Point[],
  worldPt: Point,
  tolerance = Infinity,
): NearestWireSegment | undefined {
  let best: NearestWireSegment | undefined;
  let maxDist = tolerance;
  for (let i = 0; i < points.length - 1; i += 1) {
    const a = points[i];
    const b = points[i + 1];
    const dx = b.x - a.x;
    const dy = b.y - a.y;
    const lenSq = dx * dx + dy * dy;
    const t = lenSq <= 1e-12 ? 0 : Math.max(0, Math.min(1, ((worldPt.x - a.x) * dx + (worldPt.y - a.y) * dy) / lenSq));
    const proj: Point = { x: a.x + t * dx, y: a.y + t * dy };
    const dist = Math.hypot(worldPt.x - proj.x, worldPt.y - proj.y);
    if (dist <= maxDist) {
      maxDist = dist;
      best = {
        segmentIndex: i,
        orientation: Math.abs(dy) <= Math.abs(dx) ? 'horizontal' : 'vertical',
        distance: dist,
        projection: proj,
      };
    }
  }
  return best;
}
