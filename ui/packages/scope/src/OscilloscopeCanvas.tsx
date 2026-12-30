import React, { useEffect, useRef, useState } from 'react';
import { scheduleScopeFrame } from './scopeFrame.js';
import {
  eventRuler,
  panTarget,
  panVertical,
  scopeLayout,
  wheelTarget,
  zoomVertical,
  type VerticalRange,
  RULER as TOP_RULER_PX,
} from './scopeLayout.js';
import {
  DDEAENV1_BUCKET_FLOATS,
  DDEAENV1_JUMP_FLOATS,
  extractEnvelopeJumpSnapTargets,
} from './envelopeBuffer.js';
import {
  computeRulerDelta,
  formatSIValue,
  layoutVerticalLabels,
  probeSignalAtTime,
  resolveRulerPair,
  type ScopeRuler,
  type ScopeRulerPair,
} from './rulers.js';
import { buildTraceVertices } from './stepRender.js';
import {
  findSnapTarget,
  panViewByPixels,
  pixelToTime,
  timeToPixel,
  zoomViewAtCursor,
  type ViewBounds,
} from './transform.js';
import {
  OPEN_LOOP_REPLAY_LABEL,
  type DiscreteEventRecord,
  type EnvelopeSignalTrace,
  type ScopeRenderStats,
  type ScopeSelectionMode,
  type SignalSeries,
  type SnapEventLike,
  type TimeWindowRange,
  type TraceBuildResult,
} from './types.js';

export { formatSIValue };

export type SignalDisplayMode = 'stacked' | 'overlay';

export interface OscilloscopeCanvasProps {
  fixtureId: string;
  useSignalNames?: boolean;
  signals: readonly SignalSeries[];
  envelopeSignals?: readonly EnvelopeSignalTrace[];
  overlaySeries?: readonly SignalSeries[];
  overlayLabel?: string;
  events: readonly DiscreteEventRecord[];
  viewStart: number;
  viewEnd: number;
  bounds?: ViewBounds;
  cursor1: number | null;
  cursor2: number | null;
  activeCursor: 1 | 2;
  /** 可扩展测量标尺列表；传入后替代固定双游标渲染与拖拽。 */
  rulers?: readonly ScopeRuler[];
  activeRulerId?: string | null;
  /** 被选中用于计算时间差（Δt）的两条标尺 ID。 */
  deltaPair?: ScopeRulerPair | null;
  /** 是否在波形曲线与标尺交点处直接标注通道数值（默认开启）。 */
  showRulerValues?: boolean;
  displayMode?: SignalDisplayMode;
  selectionMode?: ScopeSelectionMode;
  selectedWindow?: TimeWindowRange | null;
  selectedEventSequence?: number | null;
  onViewChange: (viewStart: number, viewEnd: number) => void;
  verticalRanges?: ReadonlyMap<string, VerticalRange>;
  onVerticalChange?: (ranges: Map<string, VerticalRange>) => void;
  onCursorChange: (cursorIndex: 1 | 2, time: number, isDiscontinuity: boolean) => void;
  onRulerChange?: (rulerId: string, time: number, isDiscontinuity: boolean) => void;
  onSelectRuler?: (rulerId: string) => void;
  onWindowSelect?: (range: TimeWindowRange) => void;
  onSelectEvent?: (event: DiscreteEventRecord) => void;
  onResetView?: () => void;
  onPlotWidthChange?: (plotWidthPx: number) => void;
  onRendered?: (stats: ScopeRenderStats) => void;
}

export function computeTimeWindowFromDrag(
  startPx: number,
  endPx: number,
  plotWidthPx: number,
  viewStart: number,
  viewEnd: number,
  minDragPx = 6,
): TimeWindowRange | null {
  if (
    !Number.isFinite(startPx) ||
    !Number.isFinite(endPx) ||
    !Number.isFinite(plotWidthPx) ||
    plotWidthPx <= 0 ||
    !Number.isFinite(viewStart) ||
    !Number.isFinite(viewEnd) ||
    viewEnd <= viewStart
  ) {
    return null;
  }
  const clampedStart = Math.max(0, Math.min(plotWidthPx, startPx));
  const clampedEnd = Math.max(0, Math.min(plotWidthPx, endPx));
  if (Math.abs(clampedEnd - clampedStart) < minDragPx) {
    return null;
  }
  const tA = pixelToTime(Math.min(clampedStart, clampedEnd), viewStart, viewEnd, plotWidthPx);
  const tB = pixelToTime(Math.max(clampedStart, clampedEnd), viewStart, viewEnd, plotWidthPx);
  if (!(tB > tA)) return null;
  return { startTime: tA, endTime: tB };
}

const DEFAULT_PALETTE = [
  '#38bdf8',
  '#4ade80',
  '#facc15',
  '#f472b6',
  '#a78bfa',
  '#fb923c',
  '#2dd4bf',
];

const CURSOR_HIT_PX = 7;
const RULER_BADGE_HIT_PX = 15;
const SNAP_RADIUS_PX = 8;

function resolveCanvasRulers(
  rulers: readonly ScopeRuler[] | undefined,
  cursor1: number | null,
  cursor2: number | null,
): ScopeRuler[] {
  if (rulers !== undefined) {
    return rulers.filter((r) => Number.isFinite(r.time));
  }
  const derived: ScopeRuler[] = [];
  if (cursor1 !== null && Number.isFinite(cursor1)) {
    derived.push({ id: 'c1', label: 'C1', time: cursor1, color: '#38bdf8' });
  }
  if (cursor2 !== null && Number.isFinite(cursor2)) {
    derived.push({ id: 'c2', label: 'C2', time: cursor2, color: '#fb923c' });
  }
  return derived;
}

function formatTrackLabel(descriptor: SignalSeries['descriptor'], useName: boolean): string {
  return (useName && descriptor.name) || descriptor.id;
}

function normalizeYRange(minY: number, maxY: number): { minY: number; maxY: number } {
  if (!Number.isFinite(minY) || !Number.isFinite(maxY)) {
    return { minY: -1, maxY: 1 };
  }
  if (minY === maxY) {
    const pad = Math.max(Math.abs(minY) * 0.1, 0.5);
    return { minY: minY - pad, maxY: maxY + pad };
  }
  // 绘图时已有像素留白，避免再扩大量程，把 0/1 门极标成负值和超调。
  return { minY, maxY };
}

function computeSeriesYRange(trace: TraceBuildResult): { minY: number; maxY: number } {
  let minY = Infinity;
  let maxY = -Infinity;
  for (const v of trace.vertices) {
    if (v.value < minY) minY = v.value;
    if (v.value > maxY) maxY = v.value;
  }
  return normalizeYRange(minY, maxY);
}

function drawTrack(ctx: CanvasRenderingContext2D, left: number, width: number, top: number,
  height: number, color: string, descriptor: SignalSeries['descriptor'], min: number, max: number, useName = false) {
  const { id, unit } = descriptor;
  ctx.save();
  ctx.strokeStyle = '#243247';
  ctx.lineWidth = 1;
  ctx.strokeRect(left + 0.5, top + 0.5, width - 1, height - 1);
  ctx.strokeStyle = '#1c293b';
  ctx.beginPath();
  ctx.moveTo(left, top + height / 2);
  ctx.lineTo(left + width, top + height / 2);
  ctx.stroke();

  ctx.textAlign = 'right';
  ctx.textBaseline = 'middle';
  ctx.fillStyle = '#a9bbcf';
  ctx.font = '12px Consolas, monospace';
  const limit = Math.max(1, left - 16);
  const tick = (n: number) => !unit || unit === '1' ? String(Number(n.toPrecision(5))) : formatSIValue(n, unit);
  ctx.fillText(tick(max), left - 10, top + 10, limit);
  ctx.fillText(tick(min), left - 10, top + height - 10, limit);
  if (height >= 160) {
    for (const ratio of [0.25, 0.75]) {
      const y = top + 6 + ratio * (height - 12);
      ctx.fillText(tick(max - ratio * (max - min)), left - 10, y, limit);
      ctx.beginPath();
      ctx.moveTo(left, y);
      ctx.lineTo(left + width, y);
      ctx.stroke();
    }
  }
  ctx.fillStyle = color;
  ctx.font = 'bold 13px Consolas, monospace';
  const label = (useName && descriptor.name) || id;
  let name = label;
  if (ctx.measureText(name).width > limit) {
    let n = Math.min(label.length, 18);
    do {
      name = label.slice(0, Math.floor(n / 2)) + '…' + label.slice(-Math.ceil(n / 2));
    } while (--n > 1 && ctx.measureText(name).width > limit);
  }
  ctx.fillText(name, left - 10, top + height / 2, limit);
  ctx.restore();
}

function computeEnvelopeYRange(sig: EnvelopeSignalTrace): { minY: number; maxY: number } {
  let minY = Infinity;
  let maxY = -Infinity;
  const bf = sig.bucketFloats;
  for (let i = 0; i < sig.bucketCount; i += 1) {
    const base = i * DDEAENV1_BUCKET_FLOATS;
    const bMin = bf[base + 2];
    const bMax = bf[base + 3];
    if (bMin < minY) minY = bMin;
    if (bMax > maxY) maxY = bMax;
  }
  const jf = sig.jumpFloats;
  for (let i = 0; i < sig.jumpCount; i += 1) {
    const base = i * DDEAENV1_JUMP_FLOATS;
    const lv = jf[base + 1];
    const rv = jf[base + 2];
    if (lv < minY) minY = lv;
    if (rv < minY) minY = rv;
    if (lv > maxY) maxY = lv;
    if (rv > maxY) maxY = rv;
  }
  return normalizeYRange(minY, maxY);
}

function drawJumpGlyph(
  ctx: CanvasRenderingContext2D,
  jx: number,
  yLeft: number,
  yRight: number,
  color: string,
): void {
  ctx.strokeStyle = color;
  ctx.lineWidth = 2.2;
  ctx.beginPath();
  ctx.moveTo(jx, yLeft);
  ctx.lineTo(jx, yRight);
  ctx.stroke();

  // Open circle at t- (left limit)
  ctx.fillStyle = '#0b1018';
  ctx.strokeStyle = color;
  ctx.lineWidth = 1.5;
  ctx.beginPath();
  ctx.arc(jx, yLeft, 3, 0, Math.PI * 2);
  ctx.fill();
  ctx.stroke();

  // Solid circle at t+ (right limit)
  ctx.fillStyle = color;
  ctx.beginPath();
  ctx.arc(jx, yRight, 3, 0, Math.PI * 2);
  ctx.fill();
}

export const OscilloscopeCanvas: React.FC<OscilloscopeCanvasProps> = ({
  fixtureId,
  useSignalNames = false,
  signals,
  envelopeSignals,
  overlaySeries,
  overlayLabel,
  events,
  viewStart,
  viewEnd,
  bounds,
  cursor1,
  cursor2,
  activeCursor,
  rulers,
  activeRulerId,
  deltaPair,
  showRulerValues = true,
  displayMode = 'stacked',
  selectionMode = 'pan',
  selectedWindow = null,
  selectedEventSequence = null,
  onViewChange,
  verticalRanges,
  onVerticalChange,
  onCursorChange,
  onRulerChange,
  onSelectRuler,
  onWindowSelect,
  onSelectEvent,
  onResetView,
  onPlotWidthChange,
  onRendered,
}) => {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const cancelDrawRef = useRef<(() => void) | null>(null);
  const lastReportedRenderKeyRef = useRef<string>('');
  const [size, setSize] = useState({ width: 800, height: 480 });
  const signalMetaById = new Map(signals.map(s => [s.descriptor.id, s]));
  const visibleSignals = signals.filter(s => s.visible !== false);
  const visibleEnvSignals = envelopeSignals?.filter(s => s.visible !== false &&
    signalMetaById.get(s.descriptor.id)?.visible !== false);
  const usingEnvelope = !!envelopeSignals?.length;
  const tracks = usingEnvelope && visibleEnvSignals ? visibleEnvSignals : visibleSignals;
  const layout = scopeLayout(size.width, size.height, displayMode === 'stacked' ? tracks.length : 1);
  const [localRanges, setLocalRanges] = useState(new Map<string, VerticalRange>());
  const ranges = verticalRanges ?? localRanges;
  const drawnRanges = useRef(new Map<string, VerticalRange>());
  const effectiveRulers = resolveCanvasRulers(rulers, cursor1, cursor2);
  const effectiveActiveRulerId =
    activeRulerId !== undefined
      ? activeRulerId
      : activeCursor === 2
        ? 'c2'
        : 'c1';
  const effectiveDeltaPair =
    deltaPair !== undefined ? resolveRulerPair(effectiveRulers, deltaPair) : null;
  const frame = { size, layout, usingEnvelope, tracks, visibleSignals, visibleEnvSignals, signalMetaById, useSignalNames,
    ranges, changeRanges: onVerticalChange ?? setLocalRanges, effectiveRulers, effectiveActiveRulerId, effectiveDeltaPair,
    showRulerValues };

  const latestPropsRef = useRef({
    ...frame,
    fixtureId,
    signals,
    envelopeSignals,
    overlaySeries,
    overlayLabel,
    events,
    viewStart,
    viewEnd,
    bounds,
    cursor1,
    cursor2,
    activeCursor,
    rulers,
    activeRulerId,
    deltaPair,
    displayMode,
    selectionMode,
    selectedWindow,
    selectedEventSequence,
    onViewChange,
    onCursorChange,
    onRulerChange,
    onSelectRuler,
    onWindowSelect,
    onSelectEvent,
    onResetView,
    onPlotWidthChange,
    onRendered,
  });
  latestPropsRef.current = {
    ...frame,
    fixtureId,
    signals,
    envelopeSignals,
    overlaySeries,
    overlayLabel,
    events,
    viewStart,
    viewEnd,
    bounds,
    cursor1,
    cursor2,
    activeCursor,
    rulers,
    activeRulerId,
    deltaPair,
    displayMode,
    selectionMode,
    selectedWindow,
    selectedEventSequence,
    onViewChange,
    onCursorChange,
    onRulerChange,
    onSelectRuler,
    onWindowSelect,
    onSelectEvent,
    onResetView,
    onPlotWidthChange,
    onRendered,
  };

  const dragStateRef = useRef<
    | { mode: 'none' }
    | {
        mode: 'pan';
        startX: number;
        startY: number;
        startViewStart: number;
        startViewEnd: number;
        startRanges: Map<string, VerticalRange>;
        targetIds: string[];
        laneHeight: number;
        allowHorizontal: boolean;
        allowVertical: boolean;
        moved: boolean;
      }
    | { mode: 'ruler'; rulerId: string }
    | { mode: 'window'; startPx: number; currentPx: number }
  >({ mode: 'none' });

  const drawFrame = (): void => {
    cancelDrawRef.current = null;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const props = latestPropsRef.current;
    const { width, height } = props.size;
    // 初次挂载时子窗口可能尚无最终尺寸，隐藏状态下也可能没有 ResizeObserver 通知。
    const container = containerRef.current;
    if (container && container.clientWidth && container.clientHeight &&
        (container.clientWidth !== width || container.clientHeight !== height)) {
      setSize({ width: container.clientWidth, height: container.clientHeight });
      return;
    }
    const { usingEnvelope, tracks, visibleSignals, visibleEnvSignals, signalMetaById } = props;
    if (width <= 0 || height <= 0) return;

    const dpr = canvas.ownerDocument.defaultView?.devicePixelRatio || 1;
    const targetW = Math.max(1, Math.floor(width * dpr));
    const targetH = Math.max(1, Math.floor(height * dpr));
    if (canvas.width !== targetW || canvas.height !== targetH) {
      canvas.width = targetW;
      canvas.height = targetH;
    }

    ctx.save();
    ctx.scale(dpr, dpr);

    // Clear canvas
    ctx.fillStyle = '#0b1018';
    ctx.fillRect(0, 0, width, height);

    const { left: plotLeft, plotWidth, plotHeight, pitch, divisions: timeDivisions } = props.layout;
    const plotTop = TOP_RULER_PX;
    const scroll = Math.min(containerRef.current?.scrollTop ?? 0, props.layout.scrollHeight);
    const laneTopAt = (index: number) => plotTop + index * pitch - scroll;
    const laneH = props.displayMode === 'stacked' && tracks.length > 1 ? pitch - 4 : plotHeight;
    drawnRanges.current.clear();
    function scaleFor(id: string, automatic: () => VerticalRange) {
      const range = props.ranges.get(id) ?? automatic();
      drawnRanges.current.set(id, range);
      return range;
    }

    // Event ruler bar
    ctx.fillStyle = '#111827';
    ctx.fillRect(plotLeft, 0, plotWidth, TOP_RULER_PX);
    ctx.strokeStyle = '#1f2937';
    ctx.lineWidth = 1;
    ctx.strokeRect(plotLeft + 0.5, plotTop + 0.5, plotWidth - 1, plotHeight - 1);

    ctx.font = '12px Consolas, monospace';
    ctx.textBaseline = 'top';
    for (let i = 0; i <= timeDivisions; i += 1) {
      const frac = i / timeDivisions;
      const x = plotLeft + frac * plotWidth;
      ctx.strokeStyle = i === 0 || i === timeDivisions ? '#253245' : '#172030';
      ctx.beginPath();
      ctx.moveTo(x, plotTop);
      ctx.lineTo(x, plotTop + plotHeight);
      ctx.stroke();

      const tTick = props.viewStart + frac * (props.viewEnd - props.viewStart);
      ctx.fillStyle = '#b4c4d8';
      ctx.textAlign = 'center';
      const interval = (props.viewEnd - props.viewStart) / timeDivisions;
      // 器件短窗沿用 L1 的绝对时标；保留能区分相邻刻度的微秒小数。
      const tick = interval > 0 && interval < 1e-5 && Math.abs(tTick) >= 1e-4
        ? `${(tTick * 1e6).toFixed(Math.min(8, Math.max(1, 1 - Math.floor(Math.log10(interval * 1e6)))))} µs`
        : formatSIValue(tTick, 's');
      const half = Math.min(ctx.measureText(tick).width / 2, 43);
      ctx.fillText(tick, Math.min(x, width - half - 4), plotTop + plotHeight + 7, 86);
    }

    const { bins, selectedX } = eventRuler(props.events, props.viewStart, props.viewEnd,
      plotWidth, props.selectedEventSequence);
    ctx.fillStyle = '#8498af';
    for (const bin of bins.values()) {
      const h = Math.min(8, 3 + Math.floor(Math.log2(bin.count)));
      ctx.fillRect(plotLeft + Math.round(bin.x), plotTop - h - 2, 1, h);
    }
    if (selectedX !== null) {
      const x = plotLeft + selectedX;
      ctx.save();
      ctx.strokeStyle = 'rgba(250, 204, 21, 0.7)';
      ctx.lineWidth = 1;
      ctx.setLineDash([4, 4]);
      ctx.beginPath();
      ctx.moveTo(x, plotTop);
      ctx.lineTo(x, plotTop + plotHeight);
      ctx.stroke();
      ctx.restore();

      ctx.fillStyle = '#fde047';
      ctx.beginPath();
      ctx.moveTo(x, TOP_RULER_PX - 2);
      ctx.lineTo(x - 4.5, TOP_RULER_PX - 11);
      ctx.lineTo(x + 4.5, TOP_RULER_PX - 11);
      ctx.closePath();
      ctx.fill();
    }

    ctx.save();
    ctx.beginPath();
    ctx.rect(0, plotTop, width, plotHeight);
    ctx.clip();
    let totalRenderedVertices = 0;
    let totalRawSamples = 0;
    let visibleSignalCount = 0;
    let totalEnvelopeBuckets = 0;
    const drawnTracks: {
      id: string;
      label: string;
      color: string;
      signal: SignalSeries;
      envelope?: EnvelopeSignalTrace;
      laneTop: number;
      laneH: number;
      toCanvasY: (val: number) => number;
    }[] = [];

    for (const s of props.signals) {
      totalRawSamples += s.rawSampleCount ?? s.samples.length;
    }

    if (usingEnvelope && visibleEnvSignals) {
      visibleSignalCount = visibleEnvSignals.length;

      if (visibleEnvSignals.length === 0) {
        ctx.fillStyle = '#64748b';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(
          '未选择可见信号',
          plotLeft + plotWidth / 2,
          plotTop + plotHeight / 2,
        );
      } else {
        visibleEnvSignals.forEach((envSig, idx) => {
          const meta = signalMetaById.get(envSig.descriptor.id);
          const color = meta?.color ?? envSig.color ?? DEFAULT_PALETTE[idx % DEFAULT_PALETTE.length];
          const laneTop = props.displayMode === 'stacked' ? laneTopAt(idx) : plotTop;

          totalEnvelopeBuckets += envSig.bucketCount;
          totalRenderedVertices += envSig.bucketCount * 2 + envSig.jumpCount * 2;

          const { minY, maxY } = scaleFor(envSig.descriptor.id, () => computeEnvelopeYRange(envSig));
          const ySpan = Math.max(1e-18, maxY - minY);
          const toCanvasY = (val: number): number =>
            laneTop + laneH - ((val - minY) / ySpan) * (laneH - 12) - 6;

          drawnTracks.push({
            id: envSig.descriptor.id,
            label: formatTrackLabel(envSig.descriptor, props.useSignalNames),
            color,
            signal: meta ?? { descriptor: envSig.descriptor, samples: [], color, visible: true },
            envelope: envSig,
            laneTop,
            laneH,
            toCanvasY,
          });

          if (props.displayMode === 'stacked' || idx === 0) {
            drawTrack(ctx, plotLeft, plotWidth, laneTop, laneH, color, envSig.descriptor, minY, maxY, props.useSignalNames);
          }

          ctx.save();
          ctx.beginPath();
          ctx.rect(plotLeft, laneTop, plotWidth, laneH);
          ctx.clip();

          const bf = envSig.bucketFloats;
          const isStepKind =
            envSig.descriptor.kind === 'discrete' || envSig.descriptor.kind === 'register';

          // 1. Min-Max vertical envelope bands per bucket
          if (envSig.bucketCount > 0) {
            ctx.save();
            ctx.strokeStyle = color;
            ctx.globalAlpha = 0.38;
            ctx.lineWidth = 1.5;
            ctx.beginPath();
            for (let b = 0; b < envSig.bucketCount; b += 1) {
              const base = b * DDEAENV1_BUCKET_FLOATS;
              const tStart = bf[base];
              const tEnd = bf[base + 1];
              const vMin = bf[base + 2];
              const vMax = bf[base + 3];
              const xMid =
                plotLeft +
                timeToPixel(0.5 * (tStart + tEnd), props.viewStart, props.viewEnd, plotWidth);
              const yTop = toCanvasY(vMax);
              const yBot = toCanvasY(vMin);
              if (Math.abs(yBot - yTop) >= 0.5) {
                ctx.moveTo(xMid, yTop);
                ctx.lineTo(xMid, yBot);
              }
            }
            ctx.stroke();
            ctx.restore();

            // 2. Entry-to-exit polyline trace
            ctx.strokeStyle = color;
            ctx.lineWidth = isStepKind && envSig.bucketCount > plotWidth / 3 ? 1 : 1.6;
            ctx.lineJoin = 'miter';
            ctx.beginPath();
            let prevExitX = plotLeft + timeToPixel(bf[0], props.viewStart, props.viewEnd, plotWidth);
            let prevExitY = toCanvasY(bf[4]);
            let prevEndTime = bf[0];
            ctx.moveTo(prevExitX, prevExitY);

            const jf = envSig.jumpFloats;
            let jumpScanIdx = 0;

            for (let b = 0; b < envSig.bucketCount; b += 1) {
              const base = b * DDEAENV1_BUCKET_FLOATS;
              const tStart = bf[base];
              const tEnd = bf[base + 1];
              const vEntry = bf[base + 4];
              const vExit = bf[base + 5];

              const xStart = plotLeft + timeToPixel(tStart, props.viewStart, props.viewEnd, plotWidth);
              const yEntry = toCanvasY(vEntry);
              const xEnd = plotLeft + timeToPixel(tEnd, props.viewStart, props.viewEnd, plotWidth);
              const yExit = toCanvasY(vExit);

              // Check if a jump marker separates prevEndTime and tStart
              let separatedByJump = false;
              while (jumpScanIdx < envSig.jumpCount) {
                const jt = jf[jumpScanIdx * DDEAENV1_JUMP_FLOATS];
                if (jt < prevEndTime) {
                  jumpScanIdx += 1;
                  continue;
                }
                if (jt <= tStart) {
                  separatedByJump = true;
                  jumpScanIdx += 1;
                } else {
                  break;
                }
              }

              if (b > 0) {
                if (separatedByJump) {
                  ctx.moveTo(xStart, yEntry);
                } else if (isStepKind && tStart > prevEndTime) {
                  ctx.lineTo(xStart, prevExitY);
                  ctx.lineTo(xStart, yEntry);
                } else {
                  ctx.lineTo(xStart, yEntry);
                }
              }

              if (isStepKind && tEnd > tStart) {
                ctx.lineTo(xEnd, yEntry);
              }
              ctx.lineTo(xEnd, yExit);
              prevExitX = xEnd;
              prevExitY = yExit;
              prevEndTime = tEnd;
            }
            ctx.stroke();
          }

          // 3. Exact (Left, Right) jump markers
          if (envSig.jumpCount > 0 && envSig.jumpCount <= 250) {
            const jf = envSig.jumpFloats;
            for (let j = 0; j < envSig.jumpCount; j += 1) {
              const jBase = j * DDEAENV1_JUMP_FLOATS;
              const jt = jf[jBase];
              const lv = jf[jBase + 1];
              const rv = jf[jBase + 2];
              const jx = plotLeft + timeToPixel(jt, props.viewStart, props.viewEnd, plotWidth);
              drawJumpGlyph(ctx, jx, toCanvasY(lv), toCanvasY(rv), color);
            }
          }

          ctx.restore();
        });
      }
    } else {
      // Stage A1 inline samples rendering
      visibleSignalCount = visibleSignals.length;

      if (visibleSignals.length === 0) {
        ctx.fillStyle = '#64748b';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(
          '未选择可见信号',
          plotLeft + plotWidth / 2,
          plotTop + plotHeight / 2,
        );
      } else {
        visibleSignals.forEach((sig, idx) => {
          const color = sig.color ?? DEFAULT_PALETTE[idx % DEFAULT_PALETTE.length];
          const laneTop = props.displayMode === 'stacked' ? laneTopAt(idx) : plotTop;

          const trace = buildTraceVertices(
            sig.samples,
            props.viewStart,
            props.viewEnd,
            plotWidth,
            sig.descriptor.kind,
          );
          totalRenderedVertices += trace.vertices.length;

          const { minY, maxY } = scaleFor(sig.descriptor.id, () => computeSeriesYRange(trace));
          const ySpan = Math.max(1e-18, maxY - minY);
          const toCanvasY = (val: number): number =>
            laneTop + laneH - ((val - minY) / ySpan) * (laneH - 12) - 6;

          drawnTracks.push({
            id: sig.descriptor.id,
            label: formatTrackLabel(sig.descriptor, props.useSignalNames),
            color,
            signal: sig,
            laneTop,
            laneH,
            toCanvasY,
          });

          if (props.displayMode === 'stacked' || idx === 0) {
            drawTrack(ctx, plotLeft, plotWidth, laneTop, laneH, color, sig.descriptor, minY, maxY, props.useSignalNames);
          }

          ctx.save();
          ctx.beginPath();
          ctx.rect(plotLeft, laneTop, plotWidth, laneH);
          ctx.clip();

          if (trace.vertices.length > 0) {
            ctx.strokeStyle = color;
            ctx.lineWidth = 1.65;
            ctx.lineJoin = 'miter';
            ctx.beginPath();

            const isStepKind =
              sig.descriptor.kind === 'discrete' || sig.descriptor.kind === 'register';
            const v0 = trace.vertices[0];
            ctx.moveTo(plotLeft + v0.px, toCanvasY(v0.value));

            for (let i = 1; i < trace.vertices.length; i += 1) {
              const prev = trace.vertices[i - 1];
              const curr = trace.vertices[i];
              const x = plotLeft + curr.px;
              const y = toCanvasY(curr.value);
              if (
                isStepKind &&
                curr.time > prev.time &&
                prev.side !== 'left' &&
                curr.side !== 'left'
              ) {
                ctx.lineTo(x, toCanvasY(prev.value));
              }
              ctx.lineTo(x, y);
            }
            ctx.stroke();

            if (trace.jumpMarkers.length > 0 && trace.jumpMarkers.length <= 200) {
              for (const jm of trace.jumpMarkers) {
                const jx = plotLeft + jm.px;
                drawJumpGlyph(ctx, jx, toCanvasY(jm.leftValue), toCanvasY(jm.rightValue), color);
              }
            }
          }

          ctx.restore();
        });
      }
    }

    // Draw open-loop L2 overlay traces (time-aligned, never modifying L1 base series)
    const visibleOverlays = (props.overlaySeries ?? []).filter((s) => s.visible !== false);
    if (visibleOverlays.length > 0) {
      visibleOverlays.forEach((ovSig, ovIdx) => {
        const ovColor = ovSig.color ?? '#fb7185';
        const trace = buildTraceVertices(
          ovSig.samples,
          props.viewStart,
          props.viewEnd,
          plotWidth,
          ovSig.descriptor.kind,
        );
        if (trace.vertices.length === 0) return;

        // Match stacked lane if a base signal shares the same id or base prefix; else overlay full plot
        const matchIdx = tracks.findIndex(
          (b) =>
            b.descriptor.id === ovSig.descriptor.id ||
            ovSig.descriptor.id.endsWith(`_${b.descriptor.id}`),
        );
        const matched = props.displayMode === 'stacked' && matchIdx >= 0;
        const laneTop = matched ? laneTopAt(matchIdx) : plotTop;
        const overlayHeight = matched ? laneH : plotHeight;

        const { minY, maxY } = (matched && props.ranges.get(tracks[matchIdx].descriptor.id)) || computeSeriesYRange(trace);
        const ySpan = Math.max(1e-18, maxY - minY);
        const toCanvasY = (val: number): number =>
          laneTop + overlayHeight - ((val - minY) / ySpan) * (overlayHeight - 12) - 6;

        ctx.save();
        ctx.beginPath();
        ctx.rect(plotLeft, laneTop, plotWidth, overlayHeight);
        ctx.clip();

        ctx.strokeStyle = ovColor;
        ctx.lineWidth = 1.9;
        ctx.setLineDash([6, 3]);
        ctx.beginPath();
        ctx.moveTo(plotLeft + trace.vertices[0].px, toCanvasY(trace.vertices[0].value));
        for (let i = 1; i < trace.vertices.length; i += 1) {
          const curr = trace.vertices[i];
          ctx.lineTo(plotLeft + curr.px, toCanvasY(curr.value));
        }
        ctx.stroke();

        ctx.setLineDash([]);
        ctx.fillStyle = ovColor;
        ctx.textAlign = 'left';
        ctx.textBaseline = 'top';
        ctx.fillText(`L2:${ovSig.descriptor.id}`, plotLeft + 8, laneTop + 6 + ovIdx * 13);
        ctx.restore();
      });
    }

    ctx.restore();

    // Draw committed selectedWindow or active box-selection rectangle
    const drawWindowRect = (
      xStartPx: number,
      xEndPx: number,
      fillStyle: string,
      strokeStyle: string,
      labelText?: string,
    ): void => {
      const left = plotLeft + Math.max(0, Math.min(plotWidth, Math.min(xStartPx, xEndPx)));
      const right = plotLeft + Math.max(0, Math.min(plotWidth, Math.max(xStartPx, xEndPx)));
      const rectW = Math.max(1, right - left);
      ctx.save();
      ctx.fillStyle = fillStyle;
      ctx.fillRect(left, plotTop, rectW, plotHeight);
      ctx.strokeStyle = strokeStyle;
      ctx.lineWidth = 1.5;
      ctx.setLineDash([4, 3]);
      ctx.strokeRect(left + 0.5, plotTop + 0.5, rectW, plotHeight - 1);
      if (labelText) {
        ctx.setLineDash([]);
        ctx.fillStyle = strokeStyle;
        ctx.font = 'bold 10px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
        ctx.textAlign = 'left';
        ctx.textBaseline = 'top';
        ctx.fillText(labelText, left + 4, plotTop + 4);
      }
      ctx.restore();
    };

    if (
      props.selectedWindow &&
      Number.isFinite(props.selectedWindow.startTime) &&
      Number.isFinite(props.selectedWindow.endTime) &&
      props.selectedWindow.endTime > props.selectedWindow.startTime
    ) {
      const sx1 = timeToPixel(
        props.selectedWindow.startTime,
        props.viewStart,
        props.viewEnd,
        plotWidth,
      );
      const sx2 = timeToPixel(
        props.selectedWindow.endTime,
        props.viewStart,
        props.viewEnd,
        plotWidth,
      );
      if (sx2 >= 0 && sx1 <= plotWidth) {
        drawWindowRect(
          sx1,
          sx2,
          'rgba(250, 204, 21, 0.14)',
          '#facc15',
          `L2 短窗 Δ=${formatSIValue(props.selectedWindow.endTime - props.selectedWindow.startTime, 's')}`,
        );
      }
    }

    if (dragStateRef.current.mode === 'window') {
      const { startPx, currentPx } = dragStateRef.current;
      const preview = computeTimeWindowFromDrag(
        startPx,
        currentPx,
        plotWidth,
        props.viewStart,
        props.viewEnd,
        1,
      );
      drawWindowRect(
        startPx,
        currentPx,
        'rgba(56, 189, 248, 0.18)',
        '#38bdf8',
        preview ? `Δ=${formatSIValue(preview.endTime - preview.startTime, 's')}` : undefined,
      );
    }

    // 绘制选中双标尺之间的时间差高亮带与顶部 Δt 指示标签
    const deltaInfo = props.effectiveDeltaPair
      ? computeRulerDelta(props.effectiveRulers, props.effectiveDeltaPair)
      : null;
    const deltaIds = new Set(deltaInfo ? [deltaInfo.from.id, deltaInfo.to.id] : []);
    if (deltaInfo && Math.abs(deltaInfo.deltaT) > 0) {
      const xA = plotLeft + timeToPixel(deltaInfo.from.time, props.viewStart, props.viewEnd, plotWidth);
      const xB = plotLeft + timeToPixel(deltaInfo.to.time, props.viewStart, props.viewEnd, plotWidth);
      const leftX = Math.max(plotLeft, Math.min(xA, xB));
      const rightX = Math.min(plotLeft + plotWidth, Math.max(xA, xB));
      if (rightX > leftX) {
        ctx.save();
        ctx.fillStyle = 'rgba(56, 189, 248, 0.06)';
        ctx.fillRect(leftX, plotTop, rightX - leftX, plotHeight);

        const barY = plotTop + 10;
        ctx.strokeStyle = 'rgba(148, 163, 184, 0.75)';
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(leftX, barY);
        ctx.lineTo(rightX, barY);
        ctx.stroke();

        const sign = deltaInfo.deltaT > 0 ? '+' : '';
        const dtText = `${deltaInfo.from.label}→${deltaInfo.to.label} Δt=${sign}${formatSIValue(deltaInfo.deltaT, 's')}`;
        ctx.font = 'bold 10px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
        const pillW = ctx.measureText(dtText).width + 12;
        const pillH = 16;
        const midX = 0.5 * (leftX + rightX);
        const pillX = Math.max(plotLeft + 4, Math.min(plotLeft + plotWidth - pillW - 4, midX - pillW / 2));
        const pillY = plotTop + 2;
        ctx.fillStyle = 'rgba(15, 23, 42, 0.92)';
        ctx.strokeStyle = '#38bdf8';
        ctx.lineWidth = 1;
        ctx.fillRect(pillX, pillY, pillW, pillH);
        ctx.strokeRect(pillX + 0.5, pillY + 0.5, pillW - 1, pillH - 1);
        ctx.fillStyle = '#e0f2fe';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(dtText, pillX + pillW / 2, pillY + pillH / 2);
        ctx.restore();
      }
    }

    // 绘制多条测量标尺及其在每条通道曲线上的实时数值标注
    const visibleRulers = props.effectiveRulers
      .filter((r) => Number.isFinite(r.time) && r.time >= props.viewStart && r.time <= props.viewEnd)
      .map((r) => ({
        ruler: r,
        x: plotLeft + timeToPixel(r.time, props.viewStart, props.viewEnd, plotWidth),
      }));

    // 激活标尺最后绘制，避免被其他标尺徽章或数值标签遮挡
    const orderedRulers = [...visibleRulers].sort((a, b) => {
      const aAct = a.ruler.id === props.effectiveActiveRulerId ? 1 : 0;
      const bAct = b.ruler.id === props.effectiveActiveRulerId ? 1 : 0;
      return aAct - bAct;
    });

    const drawValuePill = (
      xPos: number,
      yTop: number,
      text: string,
      borderColor: string,
      dotColor?: string,
    ): { width: number; height: number } => {
      ctx.font = '11px Consolas, ui-monospace, monospace';
      const padX = 5;
      const dotW = dotColor ? 9 : 0;
      const pillW = Math.ceil(ctx.measureText(text).width) + padX * 2 + dotW;
      const pillH = 16;
      const clampedX = Math.max(plotLeft + 2, Math.min(plotLeft + plotWidth - pillW - 2, xPos));

      ctx.fillStyle = 'rgba(9, 16, 24, 0.88)';
      ctx.strokeStyle = borderColor;
      ctx.lineWidth = 1;
      ctx.fillRect(clampedX, yTop, pillW, pillH);
      ctx.strokeRect(clampedX + 0.5, yTop + 0.5, pillW - 1, pillH - 1);

      if (dotColor) {
        ctx.fillStyle = dotColor;
        ctx.beginPath();
        ctx.arc(clampedX + padX + 3, yTop + pillH / 2, 2.8, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.fillStyle = '#f1f5f9';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(text, clampedX + padX + dotW, yTop + pillH / 2);
      return { width: pillW, height: pillH };
    };

    for (const { ruler, x } of orderedRulers) {
      const isActive = ruler.id === props.effectiveActiveRulerId;
      const isDeltaMember = deltaIds.has(ruler.id);

      ctx.save();
      ctx.strokeStyle = ruler.color;
      ctx.lineWidth = isActive ? 1.8 : 1.4;
      if (!isActive && !isDeltaMember) {
        ctx.setLineDash([5, 3]);
      }
      ctx.beginPath();
      ctx.moveTo(x, TOP_RULER_PX);
      ctx.lineTo(x, plotTop + plotHeight);
      ctx.stroke();
      ctx.setLineDash([]);

      // 顶部标尺标签徽章
      ctx.font = 'bold 10px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
      const badgeW = Math.max(24, Math.ceil(ctx.measureText(ruler.label).width) + 10);
      const badgeX = Math.max(plotLeft + 1, Math.min(plotLeft + plotWidth - badgeW - 1, x - badgeW / 2));
      ctx.fillStyle = ruler.color;
      ctx.fillRect(badgeX, 3, badgeW, 15);
      if (isActive) {
        ctx.strokeStyle = '#f8fafc';
        ctx.lineWidth = 1.5;
        ctx.strokeRect(badgeX + 0.5, 3.5, badgeW - 1, 14);
      }
      ctx.fillStyle = '#091018';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(ruler.label, badgeX + badgeW / 2, 10.5);
      if (isDeltaMember) {
        ctx.fillStyle = ruler.color;
        ctx.beginPath();
        ctx.moveTo(x, 22);
        ctx.lineTo(x - 3.5, 18);
        ctx.lineTo(x + 3.5, 18);
        ctx.closePath();
        ctx.fill();
      }
      ctx.restore();

      if (!props.showRulerValues || drawnTracks.length === 0) continue;

      // 判断右侧附近是否有另一条标尺，若右侧拥挤且左侧空间更充足则优先把标签放在标尺左侧
      const crowdedRight = visibleRulers.some(
        (other) => other.ruler.id !== ruler.id && other.x > x && other.x - x < 84,
      );
      const crowdedLeft = visibleRulers.some(
        (other) => other.ruler.id !== ruler.id && other.x < x && x - other.x < 84,
      );
      const preferLeft = (crowdedRight && !crowdedLeft) || plotLeft + plotWidth - x < 86;

      ctx.save();
      ctx.beginPath();
      ctx.rect(plotLeft, plotTop, plotWidth, plotHeight);
      ctx.clip();

      if (props.displayMode === 'stacked' && drawnTracks.length > 1) {
        for (const track of drawnTracks) {
          if (track.laneTop + track.laneH <= plotTop || track.laneTop >= plotTop + plotHeight) {
            continue;
          }
          const reading = probeSignalAtTime(track.signal, track.envelope, ruler.time);
          if (!reading.inRange || reading.plotValue === null) continue;

          const visTop = Math.max(plotTop + 2, track.laneTop + 2);
          const visBot = Math.min(plotTop + plotHeight - 2, track.laneTop + track.laneH - 2);
          const ptY = track.toCanvasY(reading.plotValue);

          // 绘制交点标记（裁剪在单轨范围内）
          ctx.save();
          ctx.beginPath();
          ctx.rect(plotLeft, track.laneTop, plotWidth, track.laneH);
          ctx.clip();
          if (
            reading.atDiscontinuity &&
            reading.leftValue !== undefined &&
            reading.rightValue !== undefined
          ) {
            const yL = track.toCanvasY(reading.leftValue);
            const yR = track.toCanvasY(reading.rightValue);
            ctx.fillStyle = '#0b1018';
            ctx.strokeStyle = ruler.color;
            ctx.lineWidth = 1.6;
            ctx.beginPath();
            ctx.arc(x, yL, 3.5, 0, Math.PI * 2);
            ctx.fill();
            ctx.stroke();

            ctx.fillStyle = track.color;
            ctx.strokeStyle = ruler.color;
            ctx.beginPath();
            ctx.arc(x, yR, 3.5, 0, Math.PI * 2);
            ctx.fill();
            ctx.stroke();
          } else {
            if (reading.envelopeMin !== undefined && reading.envelopeMax !== undefined) {
              ctx.strokeStyle = ruler.color;
              ctx.lineWidth = 3;
              ctx.beginPath();
              ctx.moveTo(x, track.toCanvasY(reading.envelopeMax));
              ctx.lineTo(x, track.toCanvasY(reading.envelopeMin));
              ctx.stroke();
            }
            ctx.fillStyle = track.color;
            ctx.strokeStyle = ruler.color;
            ctx.lineWidth = 1.6;
            ctx.beginPath();
            ctx.arc(x, ptY, 3.5, 0, Math.PI * 2);
            ctx.fill();
            ctx.stroke();
          }
          ctx.restore();

          if (visBot - visTop < 16) continue;
          ctx.font = '11px Consolas, ui-monospace, monospace';
          const estW = Math.ceil(ctx.measureText(reading.compactText).width) + 10;
          const labelX = preferLeft ? x - 6 - estW : x + 6;
          const labelY = Math.max(visTop, Math.min(visBot - 16, ptY - 8));
          drawValuePill(labelX, labelY, reading.compactText, ruler.color);
        }
      } else {
        // 叠加模式或单轨模式：所有通道共用同一绘图区，交点先画，数值标签垂直避让防重叠
        const entries: {
          track: (typeof drawnTracks)[number];
          reading: ReturnType<typeof probeSignalAtTime>;
          ptY: number;
          text: string;
        }[] = [];

        for (const track of drawnTracks) {
          const reading = probeSignalAtTime(track.signal, track.envelope, ruler.time);
          if (!reading.inRange || reading.plotValue === null) continue;
          const ptY = track.toCanvasY(reading.plotValue);
          const text =
            drawnTracks.length > 1 ? `${track.label}: ${reading.compactText}` : reading.compactText;
          entries.push({ track, reading, ptY, text });

          if (
            reading.atDiscontinuity &&
            reading.leftValue !== undefined &&
            reading.rightValue !== undefined
          ) {
            const yL = track.toCanvasY(reading.leftValue);
            const yR = track.toCanvasY(reading.rightValue);
            ctx.fillStyle = '#0b1018';
            ctx.strokeStyle = ruler.color;
            ctx.lineWidth = 1.6;
            ctx.beginPath();
            ctx.arc(x, yL, 3.5, 0, Math.PI * 2);
            ctx.fill();
            ctx.stroke();

            ctx.fillStyle = track.color;
            ctx.strokeStyle = ruler.color;
            ctx.beginPath();
            ctx.arc(x, yR, 3.5, 0, Math.PI * 2);
            ctx.fill();
            ctx.stroke();
          } else {
            ctx.fillStyle = track.color;
            ctx.strokeStyle = ruler.color;
            ctx.lineWidth = 1.6;
            ctx.beginPath();
            ctx.arc(x, ptY, 3.5, 0, Math.PI * 2);
            ctx.fill();
            ctx.stroke();
          }
        }

        const pillH = 16;
        const topMargin = deltaInfo && Math.abs(deltaInfo.deltaT) > 0 ? plotTop + 22 : plotTop + 4;
        const placedYs = layoutVerticalLabels(
          entries.map((e) => ({ y: e.ptY, height: pillH })),
          topMargin,
          plotTop + plotHeight - 4,
          2,
        );
        ctx.font = '11px Consolas, ui-monospace, monospace';
        entries.forEach((entry, idx) => {
          const dotW = drawnTracks.length > 1 ? 9 : 0;
          const estW = Math.ceil(ctx.measureText(entry.text).width) + 10 + dotW;
          const labelX = preferLeft ? x - 8 - estW : x + 8;
          const yTop = placedYs[idx];
          const midY = yTop + pillH / 2;
          if (Math.abs(midY - entry.ptY) > 4 && entry.ptY >= plotTop && entry.ptY <= plotTop + plotHeight) {
            ctx.strokeStyle = entry.track.color;
            ctx.globalAlpha = 0.65;
            ctx.lineWidth = 1;
            ctx.beginPath();
            ctx.moveTo(x, entry.ptY);
            ctx.lineTo(preferLeft ? Math.max(plotLeft + 2, labelX + estW) : Math.min(plotLeft + plotWidth - 2, labelX), midY);
            ctx.stroke();
            ctx.globalAlpha = 1;
          }
          drawValuePill(
            labelX,
            yTop,
            entry.text,
            ruler.color,
            drawnTracks.length > 1 ? entry.track.color : undefined,
          );
        });
      }

      ctx.restore();
    }

    ctx.restore();
    canvas.dataset.drawnTracks = String(tracks.length);
    canvas.dataset.drawnWindow = JSON.stringify([props.viewStart, props.viewEnd]);
    canvas.dataset.drawnRanges = JSON.stringify([...drawnRanges.current.values()]);
    canvas.dataset.rulerCount = String(props.effectiveRulers.length);
    canvas.dataset.drawnRulers = JSON.stringify(
      props.effectiveRulers.map((r) => ({ id: r.id, label: r.label, time: r.time })),
    );

    if (props.onRendered) {
      const renderKey = `${props.fixtureId}|${visibleSignalCount}|${totalRenderedVertices}|${totalRawSamples}|${usingEnvelope ? 1 : 0}|${totalEnvelopeBuckets}`;
      if (lastReportedRenderKeyRef.current !== renderKey) {
        lastReportedRenderKeyRef.current = renderKey;
        props.onRendered({
          fixtureId: props.fixtureId,
          signalCount: visibleSignalCount,
          renderedVertexCount: totalRenderedVertices,
          rawSampleCount: totalRawSamples,
          sharedBufferReceived: usingEnvelope,
          envelopeSignalCount: usingEnvelope ? visibleSignalCount : 0,
          envelopeBucketCount: totalEnvelopeBuckets,
        });
      }
    }
  };

  const scheduleDraw = (): void => {
    if (cancelDrawRef.current) return;
    const host = containerRef.current?.ownerDocument.defaultView;
    if (host) cancelDrawRef.current = scheduleScopeFrame(host, drawFrame);
  };

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const updateSize = (): void => {
      const width = el.clientWidth, height = el.clientHeight;
      if (width && height) setSize(prev => prev.width === width && prev.height === height ? prev : { width, height });
    };
    updateSize();
    // 独立示波器由另一个窗口布局。等该窗口下一帧再更新画布，避免预览增减通道时反复触发布局。
    const host = el.ownerDocument.defaultView ?? window;
    let cancelResize: (() => void) | undefined;
    const resize = () => {
      if (cancelResize) return;
      cancelResize = scheduleScopeFrame(host, () => {
        cancelResize = undefined;
        updateSize();
        scheduleDraw();
      });
    };
    const ro = new host.ResizeObserver(resize);
    ro.observe(el);
    host.addEventListener('resize', resize);
    el.ownerDocument.addEventListener('visibilitychange', resize);
    el.addEventListener('wheel', handleWheel, { passive: false });
    return () => {
      el.removeEventListener('wheel', handleWheel);
      ro.disconnect();
      host.removeEventListener('resize', resize);
      el.ownerDocument.removeEventListener('visibilitychange', resize);
      cancelResize?.();
      cancelDrawRef.current?.();
      cancelDrawRef.current = null;
    };
  }, []);

  useEffect(() => {
    latestPropsRef.current.onPlotWidthChange?.(layout.plotWidth);
  }, [layout.plotWidth]);

  useEffect(() => {
    if (containerRef.current) containerRef.current.scrollTop = 0;
  }, [fixtureId, displayMode]);

  useEffect(() => {
    scheduleDraw();
  }, [
    ranges,
    size,
    fixtureId,
    signals,
    envelopeSignals,
    overlaySeries,
    overlayLabel,
    events,
    viewStart,
    viewEnd,
    cursor1,
    cursor2,
    rulers,
    activeRulerId,
    deltaPair,
    showRulerValues,
    displayMode,
    selectionMode,
    selectedWindow,
    selectedEventSequence,
  ]);

  const getPlotMetrics = () => ({ plotLeft: layout.left, plotWidth: layout.plotWidth });

  const getSnapEvents = (): readonly SnapEventLike[] => {
    const primarySamples = visibleSignals[0]?.samples ?? [];
    if (primarySamples.length > 0 || !visibleEnvSignals?.length) {
      return events;
    }
    return [...events, ...extractEnvelopeJumpSnapTargets(visibleEnvSignals[0])];
  };

  function handleWheel(e: WheelEvent) {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const current = latestPropsRef.current;
    const { layout, tracks, displayMode, viewStart, viewEnd, bounds, onViewChange } = current;
    const { left: plotLeft, plotWidth } = layout;
    if (!e.deltaY || e.shiftKey || e.clientX > rect.right) return;
    const hit = wheelTarget(layout, e.clientX - rect.left, e.clientY - rect.top,
      Math.min(containerRef.current?.scrollTop ?? 0, layout.scrollHeight));
    if (!hit.horizontal && !hit.vertical) return;
    e.preventDefault();
    const zoomFactor = e.deltaY < 0 ? 0.8 : 1.25;
    // 调整时间范围时固定画面上其余量程，避免重选样本后自动适配造成纵轴跳变。
    const updated = new Map(current.ranges);
    if (hit.horizontal) {
      for (const [id, range] of drawnRanges.current) if (!updated.has(id)) updated.set(id, range);
    }
    if (hit.vertical) {
      const height = displayMode === 'stacked' && tracks.length > 1 ? layout.pitch - 4 : layout.plotHeight;
      tracks.forEach(({ descriptor: { id } }, index) => {
        if (displayMode === 'stacked' && index !== hit.lane) return;
        const range = updated.get(id) ?? drawnRanges.current.get(id);
        if (range) updated.set(id, zoomVertical(range, hit.laneY, height, zoomFactor));
      });
    }
    current.changeRanges(updated);
    if (!hit.horizontal) return;
    const localX = Math.max(0, Math.min(plotWidth, e.clientX - rect.left - plotLeft));
    const cursorTime = pixelToTime(localX, viewStart, viewEnd, plotWidth);
    const next = zoomViewAtCursor(viewStart, viewEnd, cursorTime, zoomFactor, bounds);
    onViewChange(next.viewStart, next.viewEnd);
  }

  const emitRulerMove = (rulerId: string, time: number, isDiscontinuity: boolean): void => {
    const current = latestPropsRef.current;
    if (current.onRulerChange) {
      current.onRulerChange(rulerId, time, isDiscontinuity);
      return;
    }
    current.onCursorChange(rulerId === 'c2' ? 2 : 1, time, isDiscontinuity);
  };

  const hitTestRuler = (rawX: number, rawY: number): ScopeRuler | null => {
    const current = latestPropsRef.current;
    const { left: plotLeft, plotWidth, plotHeight } = current.layout;
    const px = rawX - plotLeft;
    if (px < -RULER_BADGE_HIT_PX || px > plotWidth + RULER_BADGE_HIT_PX) return null;
    const inHeader = rawY >= 0 && rawY <= TOP_RULER_PX;
    const inPlotY = rawY > TOP_RULER_PX && rawY <= TOP_RULER_PX + plotHeight;
    if (!inHeader && !inPlotY) return null;

    const tol = inHeader ? RULER_BADGE_HIT_PX : CURSOR_HIT_PX;
    // 优先检测激活标尺，方便重合标尺拖拽分离
    const ordered = [...current.effectiveRulers].sort((a, b) => {
      const aAct = a.id === current.effectiveActiveRulerId ? 0 : 1;
      const bAct = b.id === current.effectiveActiveRulerId ? 0 : 1;
      return aAct - bAct;
    });
    let best: ScopeRuler | null = null;
    let bestDist = tol;
    for (const ruler of ordered) {
      if (ruler.time < current.viewStart || ruler.time > current.viewEnd) continue;
      const rx = timeToPixel(ruler.time, current.viewStart, current.viewEnd, plotWidth);
      const dist = Math.abs(px - rx);
      if (dist <= bestDist) {
        bestDist = dist;
        best = ruler;
        if (ruler.id === current.effectiveActiveRulerId) return ruler;
      }
    }
    return best;
  };

  const updateHoverCursor = (canvas: HTMLCanvasElement, rawX: number, rawY: number): void => {
    const current = latestPropsRef.current;
    if (current.selectionMode === 'window') {
      canvas.style.cursor = 'col-resize';
      return;
    }
    if (hitTestRuler(rawX, rawY)) {
      canvas.style.cursor = 'ew-resize';
      return;
    }
    const scroll = Math.min(containerRef.current?.scrollTop ?? 0, current.layout.scrollHeight);
    const target = panTarget(current.layout, rawX, rawY, scroll);
    if (target.vertical && !target.horizontal) {
      canvas.style.cursor = 'ns-resize';
    } else if (target.horizontal && !target.vertical) {
      canvas.style.cursor = 'ew-resize';
    } else {
      canvas.style.cursor = 'crosshair';
    }
  };

  const handlePointerDown: React.PointerEventHandler<HTMLCanvasElement> = (e) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const { plotLeft, plotWidth } = getPlotMetrics();
    const rawX = e.clientX - rect.left;
    const rawY = e.clientY - rect.top;
    const px = rawX - plotLeft;
    const py = rawY;
    const inPlotX = px >= 0 && px <= plotWidth;
    const inPlotY = py >= TOP_RULER_PX && py <= TOP_RULER_PX + layout.plotHeight;

    // 1. 优先命中任意测量标尺（顶部徽章或竖线）
    if (e.button === 0) {
      const hitRuler = hitTestRuler(rawX, rawY);
      if (hitRuler) {
        onSelectRuler?.(hitRuler.id);
        dragStateRef.current = { mode: 'ruler', rulerId: hitRuler.id };
        canvas.setPointerCapture(e.pointerId);
        canvas.style.cursor = 'ew-resize';
        return;
      }
    }

    // 2. 顶部离散事件标尺点击
    if (e.button === 0 && inPlotX && py <= TOP_RULER_PX && events.length > 0 && onSelectEvent) {
      const span = viewEnd - viewStart;
      const hitTolS = (SNAP_RADIUS_PX / plotWidth) * span;
      const clickT = pixelToTime(px, viewStart, viewEnd, plotWidth);
      let closestEv: DiscreteEventRecord | null = null;
      let closestDist = hitTolS;
      for (const ev of events) {
        const d = Math.abs(ev.key.time - clickT);
        if (d <= closestDist) {
          closestDist = d;
          closestEv = ev;
        }
      }
      if (closestEv) {
        onSelectEvent(closestEv);
        const targetId = effectiveActiveRulerId ?? effectiveRulers[0]?.id ?? 'c1';
        emitRulerMove(targetId, closestEv.key.time, true);
        return;
      }
    }

    // 3. 框选 L2 短窗
    if (e.button === 0 && inPlotX && inPlotY && (selectionMode === 'window' || e.altKey)) {
      const clampedPx = Math.max(0, Math.min(plotWidth, px));
      dragStateRef.current = {
        mode: 'window',
        startPx: clampedPx,
        currentPx: clampedPx,
      };
      canvas.setPointerCapture(e.pointerId);
      scheduleDraw();
      return;
    }

    // 4. Shift+左键 或 右键直接定位标尺
    if (inPlotX && inPlotY && (e.shiftKey || e.button === 2)) {
      const rawT = pixelToTime(Math.max(0, Math.min(plotWidth, px)), viewStart, viewEnd, plotWidth);
      const snapTolS = (SNAP_RADIUS_PX / plotWidth) * (viewEnd - viewStart);
      const primarySamples = visibleSignals[0]?.samples ?? [];
      const snap = findSnapTarget(primarySamples, getSnapEvents(), rawT, snapTolS);
      const targetId =
        e.button === 2
          ? effectiveRulers.find((r) => r.id === 'c2')?.id ??
            effectiveRulers[1]?.id ??
            effectiveActiveRulerId ??
            'c2'
          : effectiveActiveRulerId ?? effectiveRulers[0]?.id ?? 'c1';
      emitRulerMove(targetId, snap.time, snap.isDiscontinuity);
      return;
    }

    if (e.button !== 0) return;

    // 5. 平移：绘图区支持横纵双向平移，纵轴区支持纯纵向平移，横轴区支持纯横向平移
    const scroll = Math.min(containerRef.current?.scrollTop ?? 0, layout.scrollHeight);
    const target = panTarget(layout, rawX, rawY, scroll);
    if (!target.horizontal && !target.vertical) return;

    const laneHeight =
      displayMode === 'stacked' && tracks.length > 1 ? layout.pitch - 4 : layout.plotHeight;
    const targetIds: string[] = [];
    if (target.vertical) {
      tracks.forEach(({ descriptor: { id } }, index) => {
        if (displayMode === 'stacked' && index !== target.lane) return;
        targetIds.push(id);
      });
    }
    const startRanges = new Map<string, VerticalRange>(drawnRanges.current);
    for (const [id, range] of ranges) {
      startRanges.set(id, range);
    }

    dragStateRef.current = {
      mode: 'pan',
      startX: e.clientX,
      startY: e.clientY,
      startViewStart: viewStart,
      startViewEnd: viewEnd,
      startRanges,
      targetIds,
      laneHeight,
      allowHorizontal: target.horizontal,
      allowVertical: target.vertical && targetIds.length > 0,
      moved: false,
    };
    canvas.setPointerCapture(e.pointerId);
  };

  const handlePointerMove: React.PointerEventHandler<HTMLCanvasElement> = (e) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const drag = dragStateRef.current;
    const rect = canvas.getBoundingClientRect();

    if (drag.mode === 'none') {
      updateHoverCursor(canvas, e.clientX - rect.left, e.clientY - rect.top);
      return;
    }

    const current = latestPropsRef.current;
    const { left: plotLeft, plotWidth } = current.layout;

    if (drag.mode === 'window') {
      drag.currentPx = Math.max(0, Math.min(plotWidth, e.clientX - rect.left - plotLeft));
      scheduleDraw();
      return;
    }

    if (drag.mode === 'ruler') {
      const px = Math.max(0, Math.min(plotWidth, e.clientX - rect.left - plotLeft));
      const rawT = pixelToTime(px, current.viewStart, current.viewEnd, plotWidth);
      const snapTolS = (SNAP_RADIUS_PX / plotWidth) * (current.viewEnd - current.viewStart);
      const primarySamples = current.visibleSignals[0]?.samples ?? [];
      const snap = findSnapTarget(primarySamples, getSnapEvents(), rawT, snapTolS);
      emitRulerMove(drag.rulerId, snap.time, snap.isDiscontinuity);
      return;
    }

    if (drag.mode === 'pan') {
      const dxTotal = e.clientX - drag.startX;
      const dyTotal = e.clientY - drag.startY;
      if (!drag.moved && (Math.abs(dxTotal) > 3 || Math.abs(dyTotal) > 3)) {
        drag.moved = true;
        canvas.style.cursor = 'grabbing';
      }
      if (!drag.moved) return;

      let didPanHorizontal = false;
      if (drag.allowHorizontal && dxTotal !== 0) {
        const next = panViewByPixels(
          drag.startViewStart,
          drag.startViewEnd,
          dxTotal,
          plotWidth,
          current.bounds,
        );
        if (next.viewStart !== current.viewStart || next.viewEnd !== current.viewEnd) {
          didPanHorizontal = true;
          current.onViewChange(next.viewStart, next.viewEnd);
        }
      }

      const willPanVertical = drag.allowVertical && dyTotal !== 0;
      if (willPanVertical || didPanHorizontal) {
        const updated = new Map(current.ranges);
        if (didPanHorizontal) {
          for (const [id, range] of drag.startRanges) {
            if (!updated.has(id)) updated.set(id, range);
          }
        }
        if (willPanVertical) {
          for (const id of drag.targetIds) {
            const base = drag.startRanges.get(id);
            if (base) updated.set(id, panVertical(base, dyTotal, drag.laneHeight));
          }
        }
        current.changeRanges(updated);
      }
    }
  };

  const handlePointerUp: React.PointerEventHandler<HTMLCanvasElement> = (e) => {
    const drag = dragStateRef.current;
    dragStateRef.current = { mode: 'none' };
    const canvas = canvasRef.current;
    if (canvas && canvas.hasPointerCapture(e.pointerId)) {
      canvas.releasePointerCapture(e.pointerId);
    }
    if (canvas) {
      const rect = canvas.getBoundingClientRect();
      updateHoverCursor(canvas, e.clientX - rect.left, e.clientY - rect.top);
    }

    if (drag.mode === 'window') {
      const rect = canvas?.getBoundingClientRect();
      const { plotLeft, plotWidth } = getPlotMetrics();
      const endPx = rect
        ? Math.max(0, Math.min(plotWidth, e.clientX - rect.left - plotLeft))
        : drag.currentPx;
      const win = computeTimeWindowFromDrag(drag.startPx, endPx, plotWidth, viewStart, viewEnd);
      scheduleDraw();
      if (win && onWindowSelect) {
        onWindowSelect(win);
      }
      return;
    }

    if (drag.mode === 'pan' && !drag.moved && drag.allowHorizontal && drag.allowVertical && canvas) {
      const rect = canvas.getBoundingClientRect();
      const { plotLeft, plotWidth } = getPlotMetrics();
      const px = Math.max(0, Math.min(plotWidth, e.clientX - rect.left - plotLeft));
      const rawT = pixelToTime(px, viewStart, viewEnd, plotWidth);
      const snapTolS = (SNAP_RADIUS_PX / plotWidth) * (viewEnd - viewStart);
      const primarySamples = visibleSignals[0]?.samples ?? [];
      const snap = findSnapTarget(primarySamples, getSnapEvents(), rawT, snapTolS);
      const targetId = effectiveActiveRulerId ?? effectiveRulers[0]?.id ?? 'c1';
      emitRulerMove(targetId, snap.time, snap.isDiscontinuity);
    }
  };

  const handlePointerCancel: React.PointerEventHandler<HTMLCanvasElement> = (e) => {
    dragStateRef.current = { mode: 'none' };
    const canvas = canvasRef.current;
    if (canvas && canvas.hasPointerCapture(e.pointerId)) {
      canvas.releasePointerCapture(e.pointerId);
    }
  };

  const hasOpenLoopOverlay = Boolean(overlaySeries && overlaySeries.some((s) => s.visible !== false));
  const resolvedOverlayLabel = overlayLabel?.trim() ? overlayLabel : OPEN_LOOP_REPLAY_LABEL;

  return (
    <div
      style={{
        position: 'relative',
        width: '100%',
        height: '100%',
        overflow: 'hidden',
        userSelect: 'none',
      }}
    >
      {hasOpenLoopOverlay && (
        <div
          data-testid="scope-open-loop-banner"
          style={{
            position: 'absolute',
            top: 34,
            right: 24,
            zIndex: 5,
            padding: '3px 9px',
            borderRadius: 4,
            background: 'rgba(124, 45, 18, 0.92)',
            border: '1px solid #f97316',
            color: '#ffedd5',
            fontSize: 11,
            fontWeight: 700,
            pointerEvents: 'none',
          }}
        >
          {resolvedOverlayLabel}
        </div>
      )}
      <div ref={containerRef} data-testid="scope-tracks" onScroll={scheduleDraw}
        style={{ height: '100%', overflowY: 'auto', overflowX: 'hidden', overscrollBehavior: 'contain' }}>
      <canvas
        ref={canvasRef}
        data-testid="scope-waveform"
        data-track-count={tracks.length}
        data-pitch={layout.pitch}
        data-plot-left={layout.left}
        data-event-count={events.length}
        data-envelope={usingEnvelope}
        data-ruler-count={effectiveRulers.length}
        aria-label="拖动可横纵平移，在纵轴拖动或滚动调整幅值，在横轴拖动或滚动调整时间，拖动标尺可测量通道数值，双击复位"
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerCancel}
        onDoubleClick={() => { frame.changeRanges(new Map()); onResetView?.(); }}
        onContextMenu={(e) => e.preventDefault()}
        style={{
          display: 'block',
          position: 'sticky',
          top: 0,
          width: '100%',
          height: '100%',
          cursor: selectionMode === 'window' ? 'col-resize' : 'crosshair',
        }}
      />
      <div aria-hidden="true" style={{ height: layout.scrollHeight }} />
      </div>
    </div>
  );
};
