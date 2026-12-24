import type {
  JumpMarker,
  SignalKind,
  TraceBuildResult,
  TraceVertex,
  WaveformSample,
} from './types.js';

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

interface ColumnBucket {
  col: number;
  entryIdx: number;
  minIdx: number;
  maxIdx: number;
  exitIdx: number;
}

/**
 * Builds ordered Canvas2D polyline vertices for a waveform signal over [viewStart, viewEnd].
 *
 * Guarantees:
 * - Input `samples` array is never mutated.
 * - Never performs time-deduplication or smoothing interpolation across discontinuities.
 * - At most 1 anchor sample at/before `viewStart` (preferring `right` if a `(left, right)` pair
 *   sits at `t <= viewStart`) and at most 1 anchor sample at/after `viewEnd` (preferring `left`
 *   if a `(left, right)` pair sits at `t >= viewEnd`), never splitting a `(left, right)` pair
 *   across a viewport boundary.
 * - When visible count <= max(4 * canvasWidthPx, 4000), emits every selected sample verbatim.
 * - Otherwise applies jump-preserving Min-Max column decimation for screen display only,
 *   always preserving `(left, right)` vertical step pairs and causal vertex order.
 */
export function buildTraceVertices(
  samples: readonly WaveformSample[],
  viewStart: number,
  viewEnd: number,
  canvasWidthPx: number,
  kind: SignalKind = 'analog',
): TraceBuildResult {
  const n = samples.length;
  if (
    n === 0 ||
    !Number.isFinite(viewStart) ||
    !Number.isFinite(viewEnd) ||
    !Number.isFinite(canvasWidthPx) ||
    viewEnd <= viewStart ||
    canvasWidthPx <= 0
  ) {
    return {
      vertices: [],
      jumpMarkers: [],
      decimated: false,
      rawVisibleCount: 0,
      kind,
    };
  }

  // Entire series lies strictly outside viewport
  if (samples[n - 1].time < viewStart || samples[0].time > viewEnd) {
    return {
      vertices: [],
      jumpMarkers: [],
      decimated: false,
      rawVisibleCount: 0,
      kind,
    };
  }

  // Left boundary anchor: last sample with time <= viewStart (Right preferred at equal timestamp)
  let leftAnchorIdx = upperBoundTime(samples, viewStart) - 1;
  if (
    leftAnchorIdx >= 0 &&
    samples[leftAnchorIdx].side === 'left' &&
    leftAnchorIdx + 1 < n &&
    samples[leftAnchorIdx + 1].time === samples[leftAnchorIdx].time &&
    samples[leftAnchorIdx + 1].side === 'right'
  ) {
    leftAnchorIdx += 1;
  }

  // Right boundary anchor: first sample with time >= viewEnd (Left preferred at equal timestamp)
  const lbEnd = lowerBoundTime(samples, viewEnd);
  let rightAnchorIdx = lbEnd < n ? lbEnd : -1;
  if (
    rightAnchorIdx > 0 &&
    samples[rightAnchorIdx].side === 'right' &&
    samples[rightAnchorIdx - 1].time === samples[rightAnchorIdx].time &&
    samples[rightAnchorIdx - 1].side === 'left'
  ) {
    rightAnchorIdx -= 1;
  }

  const startIdx = leftAnchorIdx >= 0 ? leftAnchorIdx : 0;
  const endIdx = rightAnchorIdx >= 0 ? rightAnchorIdx : n - 1;

  if (startIdx > endIdx) {
    return {
      vertices: [],
      jumpMarkers: [],
      decimated: false,
      rawVisibleCount: 0,
      kind,
    };
  }

  const rawVisibleCount = endIdx - startIdx + 1;
  const span = viewEnd - viewStart;
  const toPx = (t: number): number => ((t - viewStart) / span) * canvasWidthPx;

  const vertices: TraceVertex[] = [];
  const jumpMarkers: JumpMarker[] = [];

  const emitIndex = (idx: number): void => {
    const s = samples[idx];
    vertices.push({
      time: s.time,
      value: s.value,
      side: s.side,
      px: toPx(s.time),
    });
  };

  const decimationThreshold = Math.max(4 * Math.floor(canvasWidthPx), 4000);

  if (rawVisibleCount <= decimationThreshold) {
    for (let i = startIdx; i <= endIdx; i += 1) {
      emitIndex(i);
      if (
        i > startIdx &&
        samples[i - 1].time === samples[i].time &&
        samples[i - 1].side === 'left' &&
        samples[i].side === 'right'
      ) {
        jumpMarkers.push({
          time: samples[i].time,
          leftValue: samples[i - 1].value,
          rightValue: samples[i].value,
          px: toPx(samples[i].time),
        });
      }
    }
    return {
      vertices,
      jumpMarkers,
      decimated: false,
      rawVisibleCount,
      kind,
    };
  }

  // Jump-preserving Min-Max column decimation
  let bucket: ColumnBucket | null = null;

  const flushBucket = (): void => {
    if (!bucket) return;
    const rawIndices = [bucket.entryIdx, bucket.minIdx, bucket.maxIdx, bucket.exitIdx];
    rawIndices.sort((a, b) => a - b);
    let lastEmitted = -1;
    for (const idx of rawIndices) {
      if (idx !== lastEmitted) {
        emitIndex(idx);
        lastEmitted = idx;
      }
    }
    bucket = null;
  };

  let i = startIdx;
  while (i <= endIdx) {
    const isJumpPair =
      i + 1 <= endIdx &&
      samples[i].time === samples[i + 1].time &&
      samples[i].side === 'left' &&
      samples[i + 1].side === 'right';

    if (isJumpPair) {
      flushBucket();
      emitIndex(i);
      emitIndex(i + 1);
      jumpMarkers.push({
        time: samples[i].time,
        leftValue: samples[i].value,
        rightValue: samples[i + 1].value,
        px: toPx(samples[i].time),
      });
      i += 2;
      continue;
    }

    const col = Math.floor(toPx(samples[i].time));
    if (!bucket) {
      bucket = {
        col,
        entryIdx: i,
        minIdx: i,
        maxIdx: i,
        exitIdx: i,
      };
    } else if (bucket.col !== col) {
      flushBucket();
      bucket = {
        col,
        entryIdx: i,
        minIdx: i,
        maxIdx: i,
        exitIdx: i,
      };
    } else {
      if (samples[i].value < samples[bucket.minIdx].value) {
        bucket.minIdx = i;
      }
      if (samples[i].value > samples[bucket.maxIdx].value) {
        bucket.maxIdx = i;
      }
      bucket.exitIdx = i;
    }
    i += 1;
  }

  flushBucket();

  return {
    vertices,
    jumpMarkers,
    decimated: true,
    rawVisibleCount,
    kind,
  };
}
