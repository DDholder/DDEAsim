import type {
  SampleProbeResult,
  SampleSide,
  SignalKind,
  SnapEventLike,
  WaveformSample,
  WindowMetrics,
} from './types.js';

export interface ViewBounds {
  minTime: number;
  maxTime: number;
}

export interface ViewRange {
  viewStart: number;
  viewEnd: number;
}

export interface SnapResult {
  time: number;
  snapped: boolean;
  isDiscontinuity: boolean;
}

export const DEFAULT_MIN_VIEW_SPAN = 1e-12;

function lowerBoundTime(samples: readonly WaveformSample[], target: number): number {
  let lo = 0;
  let hi = samples.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (samples[mid].time < target) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  return lo;
}

function upperBoundTime(samples: readonly WaveformSample[], target: number): number {
  let lo = 0;
  let hi = samples.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (samples[mid].time <= target) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  return lo;
}

export function timeToPixel(
  time: number,
  viewStart: number,
  viewEnd: number,
  canvasWidthPx: number,
): number {
  const span = viewEnd - viewStart;
  if (span <= 0 || canvasWidthPx <= 0) return 0;
  return ((time - viewStart) / span) * canvasWidthPx;
}

export function pixelToTime(
  px: number,
  viewStart: number,
  viewEnd: number,
  canvasWidthPx: number,
): number {
  const span = viewEnd - viewStart;
  if (span <= 0 || canvasWidthPx <= 0) return viewStart;
  return viewStart + (px / canvasWidthPx) * span;
}

export function clampViewRange(
  start: number,
  end: number,
  bounds?: ViewBounds,
  minSpan: number = DEFAULT_MIN_VIEW_SPAN,
): ViewRange {
  const safeMinSpan = Number.isFinite(minSpan) && minSpan > 0 ? minSpan : DEFAULT_MIN_VIEW_SPAN;
  let s = Number.isFinite(start) ? start : 0;
  let e = Number.isFinite(end) ? end : s + safeMinSpan;

  if (e < s) {
    const tmp = s;
    s = e;
    e = tmp;
  }

  let span = e - s;
  if (span < safeMinSpan) {
    const center = 0.5 * (s + e);
    s = center - 0.5 * safeMinSpan;
    e = center + 0.5 * safeMinSpan;
    span = safeMinSpan;
  }

  if (bounds && Number.isFinite(bounds.minTime) && Number.isFinite(bounds.maxTime)) {
    const boundSpan = bounds.maxTime - bounds.minTime;
    if (boundSpan > 0) {
      const maxAllowedSpan = Math.max(safeMinSpan, boundSpan);
      if (span >= maxAllowedSpan) {
        return { viewStart: bounds.minTime, viewEnd: bounds.maxTime };
      }
      if (s < bounds.minTime) {
        s = bounds.minTime;
        e = s + span;
      }
      if (e > bounds.maxTime) {
        e = bounds.maxTime;
        s = e - span;
      }
    }
  }

  return { viewStart: s, viewEnd: e };
}

export function zoomViewAtCursor(
  viewStart: number,
  viewEnd: number,
  cursorTime: number,
  zoomFactor: number,
  bounds?: ViewBounds,
  minSpan: number = DEFAULT_MIN_VIEW_SPAN,
): ViewRange {
  const safeMinSpan = Number.isFinite(minSpan) && minSpan > 0 ? minSpan : DEFAULT_MIN_VIEW_SPAN;
  const oldSpan = Math.max(safeMinSpan, viewEnd - viewStart);
  const safeFactor = Number.isFinite(zoomFactor) && zoomFactor > 0 ? zoomFactor : 1;
  let newSpan = Math.max(safeMinSpan, oldSpan * safeFactor);

  if (bounds && Number.isFinite(bounds.minTime) && Number.isFinite(bounds.maxTime)) {
    const boundSpan = bounds.maxTime - bounds.minTime;
    if (boundSpan > 0) {
      newSpan = Math.min(newSpan, Math.max(safeMinSpan, boundSpan));
    }
  }

  const ratio = Number.isFinite(cursorTime)
    ? (cursorTime - viewStart) / oldSpan
    : 0.5;
  const clampedRatio = Math.max(0, Math.min(1, ratio));
  const anchorTime = Number.isFinite(cursorTime) ? cursorTime : viewStart + 0.5 * oldSpan;

  const nextStart = anchorTime - clampedRatio * newSpan;
  const nextEnd = nextStart + newSpan;
  return clampViewRange(nextStart, nextEnd, bounds, safeMinSpan);
}

export function panViewByPixels(
  viewStart: number,
  viewEnd: number,
  deltaPx: number,
  canvasWidthPx: number,
  bounds?: ViewBounds,
): ViewRange {
  if (canvasWidthPx <= 0 || !Number.isFinite(deltaPx)) {
    return clampViewRange(viewStart, viewEnd, bounds);
  }
  const span = Math.max(DEFAULT_MIN_VIEW_SPAN, viewEnd - viewStart);
  const dt = (-deltaPx / canvasWidthPx) * span;
  return clampViewRange(viewStart + dt, viewEnd + dt, bounds);
}

/**
 * Evaluates a waveform series at time `t` without extrapolating beyond [t_min, t_max].
 * Explicitly surfaces both `leftValue` and `rightValue` when `t` matches a `(left, right)` jump.
 */
export function sampleAtTime(
  samples: readonly WaveformSample[],
  t: number,
  kind: SignalKind = 'analog',
): SampleProbeResult {
  const n = samples.length;
  if (n === 0 || !Number.isFinite(t) || t < samples[0].time || t > samples[n - 1].time) {
    return {
      inRange: false,
      time: t,
      value: null,
      atDiscontinuity: false,
    };
  }

  const idx = lowerBoundTime(samples, t);
  if (idx < n && samples[idx].time === t) {
    if (
      idx + 1 < n &&
      samples[idx + 1].time === t &&
      samples[idx].side === 'left' &&
      samples[idx + 1].side === 'right'
    ) {
      return {
        inRange: true,
        time: t,
        value: samples[idx + 1].value,
        atDiscontinuity: true,
        leftValue: samples[idx].value,
        rightValue: samples[idx + 1].value,
      };
    }
    return {
      inRange: true,
      time: t,
      value: samples[idx].value,
      atDiscontinuity: false,
    };
  }

  // Strictly between samples[idx - 1].time and samples[idx].time
  const lo = samples[idx - 1];
  const hi = samples[idx];
  if (kind === 'discrete' || kind === 'register') {
    return {
      inRange: true,
      time: t,
      value: lo.value,
      atDiscontinuity: false,
    };
  }

  const dt = hi.time - lo.time;
  const alpha = dt > 0 ? (t - lo.time) / dt : 0;
  return {
    inRange: true,
    time: t,
    value: lo.value + alpha * (hi.value - lo.value),
    atDiscontinuity: false,
  };
}

function extractEventTime(ev: SnapEventLike): number | null {
  if ('key' in ev && ev.key) {
    const keyObj = ev.key as { time?: unknown; time_s?: unknown };
    if (typeof keyObj.time === 'number' && Number.isFinite(keyObj.time)) return keyObj.time;
    if (typeof keyObj.time_s === 'number' && Number.isFinite(keyObj.time_s)) return keyObj.time_s;
  }
  const flatObj = ev as { time?: unknown; time_s?: unknown };
  if (typeof flatObj.time === 'number' && Number.isFinite(flatObj.time)) return flatObj.time;
  if (typeof flatObj.time_s === 'number' && Number.isFinite(flatObj.time_s)) return flatObj.time_s;
  return null;
}

/**
 * Finds the best snap target within `snapToleranceS`, prioritizing event / (left, right)
 * discontinuity timestamps over ordinary samples so users can reliably inspect (t-, t+).
 */
export function findSnapTarget(
  samples: readonly WaveformSample[],
  events: readonly SnapEventLike[],
  t: number,
  snapToleranceS: number,
): SnapResult {
  if (!Number.isFinite(t) || !Number.isFinite(snapToleranceS) || snapToleranceS <= 0) {
    return { time: t, snapped: false, isDiscontinuity: false };
  }

  let bestDiscTime: number | null = null;
  let bestDiscDist = snapToleranceS;

  for (const ev of events) {
    const et = extractEventTime(ev);
    if (et === null) continue;
    const dist = Math.abs(et - t);
    if (dist <= bestDiscDist) {
      bestDiscDist = dist;
      bestDiscTime = et;
    }
  }

  if (samples.length > 1) {
    const lo = Math.max(0, lowerBoundTime(samples, t - snapToleranceS) - 1);
    const hi = Math.min(samples.length - 1, upperBoundTime(samples, t + snapToleranceS));
    for (let i = lo; i < hi; i += 1) {
      if (
        samples[i].time === samples[i + 1].time &&
        samples[i].side === 'left' &&
        samples[i + 1].side === 'right'
      ) {
        const dist = Math.abs(samples[i].time - t);
        if (dist <= bestDiscDist) {
          bestDiscDist = dist;
          bestDiscTime = samples[i].time;
        }
      }
    }
  }

  if (bestDiscTime !== null) {
    return { time: bestDiscTime, snapped: true, isDiscontinuity: true };
  }

  if (samples.length > 0) {
    const idx = lowerBoundTime(samples, t);
    let bestSampleTime: number | null = null;
    let bestSampleDist = snapToleranceS;
    if (idx < samples.length) {
      const dist = Math.abs(samples[idx].time - t);
      if (dist <= bestSampleDist) {
        bestSampleDist = dist;
        bestSampleTime = samples[idx].time;
      }
    }
    if (idx > 0) {
      const dist = Math.abs(samples[idx - 1].time - t);
      if (dist < bestSampleDist) {
        bestSampleTime = samples[idx - 1].time;
      }
    }
    if (bestSampleTime !== null) {
      return { time: bestSampleTime, snapped: true, isDiscontinuity: false };
    }
  }

  return { time: t, snapped: false, isDiscontinuity: false };
}

export function snapCursorTime(
  samples: readonly WaveformSample[],
  events: readonly SnapEventLike[],
  t: number,
  snapToleranceS: number,
): number {
  return findSnapTarget(samples, events, t, snapToleranceS).time;
}

interface SlicedPoint {
  time: number;
  value: number;
  side: SampleSide;
}

/**
 * Computes variable-timestep metrics (mean, rms, min, max, sampleCount) over [tStart, tEnd]
 * directly on raw samples per SPEC §3.4 (jump-boundary slicing + trapezoidal for analog,
 * zero-order hold for discrete/register).
 */
export function computeWindowMetrics(
  samples: readonly WaveformSample[],
  tStart: number,
  tEnd: number,
  kind: SignalKind = 'analog',
): WindowMetrics {
  const n = samples.length;
  if (n === 0) {
    throw new Error('window.invalid: cannot compute metrics on empty sample series');
  }
  if (!Number.isFinite(tStart) || !Number.isFinite(tEnd) || tEnd <= tStart) {
    throw new Error(`window.invalid: invalid statistical window [${tStart}, ${tEnd}]`);
  }
  if (tStart < samples[0].time || tEnd > samples[n - 1].time) {
    throw new Error(
      `window.out_of_range: window [${tStart}, ${tEnd}] exceeds signal range [${samples[0].time}, ${samples[n - 1].time}]`,
    );
  }

  const pts: SlicedPoint[] = [];

  // 1. Start boundary point at tStart (if at a jump pair, start from Right sample)
  const startProbe = sampleAtTime(samples, tStart, kind);
  if (!startProbe.inRange || startProbe.value === null) {
    throw new Error(`window.out_of_range: startTime ${tStart} is outside sample range`);
  }
  pts.push({
    time: tStart,
    value: startProbe.atDiscontinuity && startProbe.rightValue !== undefined
      ? startProbe.rightValue
      : startProbe.value,
    side: startProbe.atDiscontinuity ? 'right' : 'continuous',
  });

  // 2. Interior samples strictly inside (tStart, tEnd)
  const firstInterior = upperBoundTime(samples, tStart);
  const endBoundaryIdx = lowerBoundTime(samples, tEnd);
  for (let i = firstInterior; i < endBoundaryIdx; i += 1) {
    pts.push({
      time: samples[i].time,
      value: samples[i].value,
      side: samples[i].side,
    });
  }

  // 3. End boundary point at tEnd (if at a jump pair, end at Left sample)
  const endProbe = sampleAtTime(samples, tEnd, kind);
  if (!endProbe.inRange || endProbe.value === null) {
    throw new Error(`window.out_of_range: endTime ${tEnd} is outside sample range`);
  }
  pts.push({
    time: tEnd,
    value: endProbe.atDiscontinuity && endProbe.leftValue !== undefined
      ? endProbe.leftValue
      : endProbe.value,
    side: endProbe.atDiscontinuity ? 'left' : 'continuous',
  });

  let min = Infinity;
  let max = -Infinity;
  for (const p of pts) {
    if (p.value < min) min = p.value;
    if (p.value > max) max = p.value;
  }

  const duration = tEnd - tStart;
  let sumArea = 0;
  let sumSqArea = 0;

  for (let i = 0; i + 1 < pts.length; i += 1) {
    const p0 = pts[i];
    const p1 = pts[i + 1];
    const dt = p1.time - p0.time;
    if (dt <= 0) {
      continue;
    }
    if (kind === 'analog') {
      sumArea += 0.5 * (p0.value + p1.value) * dt;
      sumSqArea += 0.5 * (p0.value * p0.value + p1.value * p1.value) * dt;
    } else {
      sumArea += p0.value * dt;
      sumSqArea += p0.value * p0.value * dt;
    }
  }

  return {
    sampleCount: pts.length,
    mean: sumArea / duration,
    rms: Math.sqrt(Math.max(0, sumSqArea / duration)),
    min,
    max,
    startTime: tStart,
    endTime: tEnd,
  };
}
