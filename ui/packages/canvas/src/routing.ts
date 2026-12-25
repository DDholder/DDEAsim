import { snapValueToGrid } from './geometry.js';
import type { Point, PortSide, Rect } from './types.js';

export interface RouteOptions {
  start: Point;
  startSide?: PortSide;
  end: Point;
  endSide?: PortSide;
  obstacles?: readonly Rect[];
  obstaclePadding?: number;
  stubLength?: number;
  bendPenalty?: number;
  gridSize?: number;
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

function segmentIntersectsRect(a: Point, b: Point, rect: Rect, eps = 1e-6): boolean {
  const minX = Math.min(a.x, b.x);
  const maxX = Math.max(a.x, b.x);
  const minY = Math.min(a.y, b.y);
  const maxY = Math.max(a.y, b.y);

  const rx1 = rect.x + eps;
  const rx2 = rect.x + rect.width - eps;
  const ry1 = rect.y + eps;
  const ry2 = rect.y + rect.height - eps;

  if (rx2 <= rx1 || ry2 <= ry1) return false;
  return maxX > rx1 && minX < rx2 && maxY > ry1 && minY < ry2;
}

function segmentHitsAnyObstacle(a: Point, b: Point, paddedObstacles: readonly Rect[]): boolean {
  for (const rect of paddedObstacles) {
    if (segmentIntersectsRect(a, b, rect)) return true;
  }
  return false;
}

function fallbackManhattan(start: Point, end: Point, startSide?: PortSide, endSide?: PortSide): Point[] {
  if (Math.abs(start.x - end.x) <= 1e-6 || Math.abs(start.y - end.y) <= 1e-6) {
    return simplifyOrthogonalPath([start, end]);
  }
  const startHoriz = startSide === 'left' || startSide === 'right' || !startSide;
  const endHoriz = endSide === 'left' || endSide === 'right' || !endSide;
  if (startHoriz && endHoriz) {
    const midX = (start.x + end.x) / 2;
    return simplifyOrthogonalPath([start, { x: midX, y: start.y }, { x: midX, y: end.y }, end]);
  }
  if (!startHoriz && !endHoriz) {
    const midY = (start.y + end.y) / 2;
    return simplifyOrthogonalPath([start, { x: start.x, y: midY }, { x: end.x, y: midY }, end]);
  }
  if (startHoriz) {
    return simplifyOrthogonalPath([start, { x: end.x, y: start.y }, end]);
  }
  return simplifyOrthogonalPath([start, { x: start.x, y: end.y }, end]);
}

function uniqueSortedNumbers(values: number[]): number[] {
  const sorted = [...values].sort((a, b) => a - b);
  const out: number[] = [];
  for (const v of sorted) {
    if (out.length === 0 || Math.abs(v - out[out.length - 1]) > 1e-4) {
      out.push(v);
    }
  }
  return out;
}

/**
 * Computes an orthogonal Manhattan path between `start` and `end`, escaping along
 * port sides and avoiding padded obstacle rectangles using a Hanan-grid A* search.
 */
export function routeOrthogonalWire(options: RouteOptions): Point[] {
  const {
    start,
    startSide,
    end,
    endSide,
    obstacles = [],
    obstaclePadding = 14,
    stubLength = 20,
    bendPenalty = 28,
    gridSize,
  } = options;

  const paddedObstacles: Rect[] = obstacles.map((r) => ({
    x: r.x - obstaclePadding,
    y: r.y - obstaclePadding,
    width: r.width + obstaclePadding * 2,
    height: r.height + obstaclePadding * 2,
  }));

  const sOff = directionOffset(startSide, stubLength);
  const eOff = directionOffset(endSide, stubLength);
  const rawStubStart: Point = { x: start.x + sOff.x, y: start.y + sOff.y };
  const rawStubEnd: Point = { x: end.x + eOff.x, y: end.y + eOff.y };

  const stubStart: Point =
    gridSize && gridSize > 0
      ? {
          x: startSide === 'top' || startSide === 'bottom' ? start.x : snapValueToGrid(rawStubStart.x, gridSize),
          y: startSide === 'left' || startSide === 'right' ? start.y : snapValueToGrid(rawStubStart.y, gridSize),
        }
      : rawStubStart;
  const stubEnd: Point =
    gridSize && gridSize > 0
      ? {
          x: endSide === 'top' || endSide === 'bottom' ? end.x : snapValueToGrid(rawStubEnd.x, gridSize),
          y: endSide === 'left' || endSide === 'right' ? end.y : snapValueToGrid(rawStubEnd.y, gridSize),
        }
      : rawStubEnd;

  // Fast path if straight/L-shaped between stubs is unobstructed
  if (paddedObstacles.length === 0) {
    const mid = fallbackManhattan(stubStart, stubEnd, startSide, endSide);
    return simplifyOrthogonalPath([start, ...mid, end]);
  }

  // Build Hanan grid coordinates
  const xsRaw: number[] = [stubStart.x, stubEnd.x, (stubStart.x + stubEnd.x) / 2];
  const ysRaw: number[] = [stubStart.y, stubEnd.y, (stubStart.y + stubEnd.y) / 2];
  for (const r of paddedObstacles) {
    xsRaw.push(r.x, r.x + r.width);
    ysRaw.push(r.y, r.y + r.height);
  }
  const xs = uniqueSortedNumbers(xsRaw);
  const ys = uniqueSortedNumbers(ysRaw);

  const sx = xs.findIndex((v) => Math.abs(v - stubStart.x) <= 1e-4);
  const sy = ys.findIndex((v) => Math.abs(v - stubStart.y) <= 1e-4);
  const ex = xs.findIndex((v) => Math.abs(v - stubEnd.x) <= 1e-4);
  const ey = ys.findIndex((v) => Math.abs(v - stubEnd.y) <= 1e-4);

  if (sx < 0 || sy < 0 || ex < 0 || ey < 0) {
    return simplifyOrthogonalPath([start, ...fallbackManhattan(stubStart, stubEnd, startSide, endSide), end]);
  }

  // State space: (ix, iy, dir) where dir: 0=none, 1=horiz, 2=vert
  const nx = xs.length;
  const ny = ys.length;
  const keyOf = (ix: number, iy: number, dir: number): number => (iy * nx + ix) * 3 + dir;

  interface QueueNode {
    ix: number;
    iy: number;
    dir: number;
    g: number;
    f: number;
  }

  const totalStates = nx * ny * 3;
  const bestG = new Float64Array(totalStates);
  bestG.fill(Infinity);
  const parent = new Int32Array(totalStates);
  parent.fill(-1);
  const closed = new Uint8Array(totalStates);

  const heuristic = (ix: number, iy: number): number =>
    Math.abs(xs[ix] - stubEnd.x) + Math.abs(ys[iy] - stubEnd.y);

  const initDir =
    startSide === 'left' || startSide === 'right'
      ? 1
      : startSide === 'top' || startSide === 'bottom'
        ? 2
        : 0;
  const startKey = keyOf(sx, sy, initDir);
  bestG[startKey] = 0;

  const open: QueueNode[] = [
    { ix: sx, iy: sy, dir: initDir, g: 0, f: heuristic(sx, sy) },
  ];

  let foundKey = -1;
  const dirs = [
    { dx: 1, dy: 0, d: 1 },
    { dx: -1, dy: 0, d: 1 },
    { dx: 0, dy: 1, d: 2 },
    { dx: 0, dy: -1, d: 2 },
  ];

  while (open.length > 0) {
    let bestIdx = 0;
    for (let i = 1; i < open.length; i += 1) {
      if (open[i].f < open[bestIdx].f) bestIdx = i;
    }
    const curr = open[bestIdx];
    open[bestIdx] = open[open.length - 1];
    open.pop();

    const cKey = keyOf(curr.ix, curr.iy, curr.dir);
    if (closed[cKey]) continue;
    closed[cKey] = 1;

    if (curr.ix === ex && curr.iy === ey) {
      foundKey = cKey;
      break;
    }

    const currPt: Point = { x: xs[curr.ix], y: ys[curr.iy] };
    for (const step of dirs) {
      const nix = curr.ix + step.dx;
      const niy = curr.iy + step.dy;
      if (nix < 0 || nix >= nx || niy < 0 || niy >= ny) continue;

      const nextPt: Point = { x: xs[nix], y: ys[niy] };
      if (segmentHitsAnyObstacle(currPt, nextPt, paddedObstacles)) continue;

      const segLen = Math.abs(nextPt.x - currPt.x) + Math.abs(nextPt.y - currPt.y);
      const turnCost = curr.dir !== 0 && curr.dir !== step.d ? bendPenalty : 0;
      const nextG = curr.g + segLen + turnCost;
      const nKey = keyOf(nix, niy, step.d);
      if (nextG < bestG[nKey]) {
        bestG[nKey] = nextG;
        parent[nKey] = cKey;
        open.push({
          ix: nix,
          iy: niy,
          dir: step.d,
          g: nextG,
          f: nextG + heuristic(nix, niy),
        });
      }
    }
  }

  if (foundKey < 0) {
    return simplifyOrthogonalPath([
      start,
      ...fallbackManhattan(stubStart, stubEnd, startSide, endSide),
      end,
    ]);
  }

  const routedStubs: Point[] = [];
  let trace = foundKey;
  while (trace >= 0) {
    const stateIdx = Math.floor(trace / 3);
    const iy = Math.floor(stateIdx / nx);
    const ix = stateIdx % nx;
    routedStubs.push({ x: xs[ix], y: ys[iy] });
    trace = parent[trace];
  }
  routedStubs.reverse();

  return simplifyOrthogonalPath([start, ...routedStubs, end]);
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
