import React, { useEffect, useRef } from 'react';
import { buildTraceVertices } from './stepRender.js';
import {
  findSnapTarget,
  panViewByPixels,
  pixelToTime,
  timeToPixel,
  zoomViewAtCursor,
  type ViewBounds,
} from './transform.js';
import type {
  DiscreteEventRecord,
  ScopeRenderStats,
  SignalSeries,
  TraceBuildResult,
} from './types.js';

export type SignalDisplayMode = 'stacked' | 'overlay';

export interface OscilloscopeCanvasProps {
  fixtureId: string;
  signals: readonly SignalSeries[];
  events: readonly DiscreteEventRecord[];
  viewStart: number;
  viewEnd: number;
  bounds?: ViewBounds;
  cursor1: number | null;
  cursor2: number | null;
  activeCursor: 1 | 2;
  displayMode?: SignalDisplayMode;
  selectedEventSequence?: number | null;
  onViewChange: (viewStart: number, viewEnd: number) => void;
  onCursorChange: (cursorIndex: 1 | 2, time: number, isDiscontinuity: boolean) => void;
  onSelectEvent?: (event: DiscreteEventRecord) => void;
  onResetView?: () => void;
  onRendered?: (stats: ScopeRenderStats) => void;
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

const LEFT_GUTTER_PX = 76;
const RIGHT_GUTTER_PX = 18;
const TOP_RULER_PX = 28;
const BOTTOM_AXIS_PX = 28;
const CURSOR_HIT_PX = 7;
const SNAP_RADIUS_PX = 8;

export function formatSIValue(value: number, unit: string): string {
  if (!Number.isFinite(value)) return 'NaN';
  if (value === 0) return unit ? `0 ${unit}` : '0';
  const abs = Math.abs(value);
  let prefix = '';
  let scale = 1;
  if (abs >= 1e6) {
    prefix = 'M';
    scale = 1e-6;
  } else if (abs >= 1e3) {
    prefix = 'k';
    scale = 1e-3;
  } else if (abs >= 1) {
    prefix = '';
    scale = 1;
  } else if (abs >= 1e-3) {
    prefix = 'm';
    scale = 1e3;
  } else if (abs >= 1e-6) {
    prefix = 'µ';
    scale = 1e6;
  } else if (abs >= 1e-9) {
    prefix = 'n';
    scale = 1e9;
  } else {
    prefix = 'p';
    scale = 1e12;
  }
  const scaled = value * scale;
  const digits = Math.abs(scaled) >= 100 ? 1 : Math.abs(scaled) >= 10 ? 2 : 3;
  return `${scaled.toFixed(digits)} ${prefix}${unit}`.trim();
}

function computeSeriesYRange(
  trace: TraceBuildResult,
): { minY: number; maxY: number } {
  let minY = Infinity;
  let maxY = -Infinity;
  for (const v of trace.vertices) {
    if (v.value < minY) minY = v.value;
    if (v.value > maxY) maxY = v.value;
  }
  if (!Number.isFinite(minY) || !Number.isFinite(maxY)) {
    return { minY: -1, maxY: 1 };
  }
  if (minY === maxY) {
    const pad = Math.max(Math.abs(minY) * 0.1, 0.5);
    return { minY: minY - pad, maxY: maxY + pad };
  }
  const span = maxY - minY;
  return { minY: minY - span * 0.08, maxY: maxY + span * 0.08 };
}

export const OscilloscopeCanvas: React.FC<OscilloscopeCanvasProps> = ({
  fixtureId,
  signals,
  events,
  viewStart,
  viewEnd,
  bounds,
  cursor1,
  cursor2,
  activeCursor,
  displayMode = 'stacked',
  selectedEventSequence = null,
  onViewChange,
  onCursorChange,
  onSelectEvent,
  onResetView,
  onRendered,
}) => {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const rafIdRef = useRef<number | null>(null);
  const lastReportedRenderKeyRef = useRef<string>('');
  const sizeRef = useRef<{ width: number; height: number }>({ width: 800, height: 480 });

  const latestPropsRef = useRef({
    fixtureId,
    signals,
    events,
    viewStart,
    viewEnd,
    bounds,
    cursor1,
    cursor2,
    activeCursor,
    displayMode,
    selectedEventSequence,
    onViewChange,
    onCursorChange,
    onSelectEvent,
    onResetView,
    onRendered,
  });
  latestPropsRef.current = {
    fixtureId,
    signals,
    events,
    viewStart,
    viewEnd,
    bounds,
    cursor1,
    cursor2,
    activeCursor,
    displayMode,
    selectedEventSequence,
    onViewChange,
    onCursorChange,
    onSelectEvent,
    onResetView,
    onRendered,
  };

  const dragStateRef = useRef<
    | { mode: 'none' }
    | { mode: 'pan'; startX: number; lastX: number; moved: boolean }
    | { mode: 'cursor'; cursorIndex: 1 | 2 }
  >({ mode: 'none' });

  const drawFrame = (): void => {
    rafIdRef.current = null;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const props = latestPropsRef.current;
    const { width, height } = sizeRef.current;
    if (width <= 0 || height <= 0) return;

    const dpr = typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1;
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

    const plotLeft = LEFT_GUTTER_PX;
    const plotTop = TOP_RULER_PX;
    const plotWidth = Math.max(40, width - LEFT_GUTTER_PX - RIGHT_GUTTER_PX);
    const plotHeight = Math.max(40, height - TOP_RULER_PX - BOTTOM_AXIS_PX);

    // Event ruler bar
    ctx.fillStyle = '#111827';
    ctx.fillRect(plotLeft, 0, plotWidth, TOP_RULER_PX);
    ctx.strokeStyle = '#1f2937';
    ctx.lineWidth = 1;
    ctx.strokeRect(plotLeft + 0.5, plotTop + 0.5, plotWidth - 1, plotHeight - 1);

    // Vertical time grid (8 divisions)
    const timeDivisions = 8;
    ctx.font = '11px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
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
      ctx.fillStyle = '#94a3b8';
      ctx.textAlign = i === 0 ? 'left' : i === timeDivisions ? 'right' : 'center';
      ctx.fillText(formatSIValue(tTick, 's'), x, plotTop + plotHeight + 7);
    }

    // Discrete event markers inside viewport
    for (const ev of props.events) {
      const t = ev.key.time;
      if (t < props.viewStart || t > props.viewEnd) continue;
      const x = plotLeft + timeToPixel(t, props.viewStart, props.viewEnd, plotWidth);
      const isSelected = props.selectedEventSequence !== null && ev.key.sequence === props.selectedEventSequence;
      ctx.save();
      ctx.strokeStyle = isSelected ? 'rgba(250, 204, 21, 0.85)' : 'rgba(250, 204, 21, 0.25)';
      ctx.lineWidth = isSelected ? 1.5 : 1;
      ctx.setLineDash([4, 4]);
      ctx.beginPath();
      ctx.moveTo(x, plotTop);
      ctx.lineTo(x, plotTop + plotHeight);
      ctx.stroke();
      ctx.restore();

      // Ruler triangle marker
      ctx.fillStyle = isSelected ? '#fde047' : '#ca8a04';
      ctx.beginPath();
      ctx.moveTo(x, TOP_RULER_PX - 2);
      ctx.lineTo(x - 4.5, TOP_RULER_PX - 11);
      ctx.lineTo(x + 4.5, TOP_RULER_PX - 11);
      ctx.closePath();
      ctx.fill();
    }

    const visibleSignals = props.signals.filter((s) => s.visible !== false);
    let totalRenderedVertices = 0;
    let totalRawSamples = 0;
    for (const s of props.signals) {
      totalRawSamples += s.samples.length;
    }

    if (visibleSignals.length === 0) {
      ctx.fillStyle = '#64748b';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText('No visible signals selected', plotLeft + plotWidth / 2, plotTop + plotHeight / 2);
    } else {
      const laneCount = props.displayMode === 'stacked' ? visibleSignals.length : 1;
      const laneGap = props.displayMode === 'stacked' && laneCount > 1 ? 8 : 0;
      const laneHeight = (plotHeight - laneGap * (laneCount - 1)) / laneCount;

      visibleSignals.forEach((sig, idx) => {
        const color = sig.color ?? DEFAULT_PALETTE[idx % DEFAULT_PALETTE.length];
        const laneTop = props.displayMode === 'stacked'
          ? plotTop + idx * (laneHeight + laneGap)
          : plotTop;
        const laneH = props.displayMode === 'stacked' ? laneHeight : plotHeight;

        const trace = buildTraceVertices(
          sig.samples,
          props.viewStart,
          props.viewEnd,
          plotWidth,
          sig.descriptor.kind,
        );
        totalRenderedVertices += trace.vertices.length;

        const { minY, maxY } = computeSeriesYRange(trace);
        const ySpan = Math.max(1e-18, maxY - minY);
        const toCanvasY = (val: number): number =>
          laneTop + laneH - ((val - minY) / ySpan) * (laneH - 12) - 6;

        if (props.displayMode === 'stacked') {
          ctx.strokeStyle = '#1b2638';
          ctx.lineWidth = 1;
          ctx.strokeRect(plotLeft + 0.5, laneTop + 0.5, plotWidth - 1, laneH - 1);

          // Horizontal mid-line & Y bounds
          ctx.strokeStyle = '#151e2c';
          ctx.beginPath();
          ctx.moveTo(plotLeft, laneTop + laneH / 2);
          ctx.lineTo(plotLeft + plotWidth, laneTop + laneH / 2);
          ctx.stroke();

          ctx.fillStyle = color;
          ctx.textAlign = 'right';
          ctx.textBaseline = 'top';
          ctx.fillText(formatSIValue(maxY, sig.descriptor.unit), plotLeft - 6, laneTop + 4);
          ctx.textBaseline = 'bottom';
          ctx.fillText(formatSIValue(minY, sig.descriptor.unit), plotLeft - 6, laneTop + laneH - 4);
          ctx.fillStyle = '#cbd5e1';
          ctx.textBaseline = 'middle';
          ctx.fillText(sig.descriptor.id, plotLeft - 6, laneTop + laneH / 2);
        } else if (idx === 0) {
          ctx.fillStyle = '#94a3b8';
          ctx.textAlign = 'left';
          ctx.textBaseline = 'top';
          ctx.fillText('Overlay (per-signal auto scale)', plotLeft + 8, plotTop + 6);
        }

        // Clip trace inside lane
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
            if (isStepKind && curr.time > prev.time && prev.side !== 'left' && curr.side !== 'left') {
              ctx.lineTo(x, toCanvasY(prev.value));
            }
            ctx.lineTo(x, y);
          }
          ctx.stroke();

          // Explicit left/right jump endpoint glyphs when zoomed in
          if (trace.jumpMarkers.length > 0 && trace.jumpMarkers.length <= 200) {
            for (const jm of trace.jumpMarkers) {
              const jx = plotLeft + jm.px;
              const yLeft = toCanvasY(jm.leftValue);
              const yRight = toCanvasY(jm.rightValue);

              // Highlight exact vertical step segment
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
          }
        }

        ctx.restore();
      });
    }

    // Draw dual cursors C1 & C2
    const drawCursor = (time: number | null, label: string, color: string): void => {
      if (time === null || !Number.isFinite(time)) return;
      if (time < props.viewStart || time > props.viewEnd) return;
      const x = plotLeft + timeToPixel(time, props.viewStart, props.viewEnd, plotWidth);

      ctx.save();
      ctx.strokeStyle = color;
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.moveTo(x, TOP_RULER_PX);
      ctx.lineTo(x, plotTop + plotHeight);
      ctx.stroke();

      ctx.fillStyle = color;
      ctx.fillRect(x - 12, 3, 24, 15);
      ctx.fillStyle = '#091018';
      ctx.font = 'bold 10px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(label, x, 10.5);
      ctx.restore();
    };

    drawCursor(props.cursor1, 'C1', '#38bdf8');
    drawCursor(props.cursor2, 'C2', '#fb923c');

    ctx.restore();

    if (props.onRendered) {
      const renderKey = `${props.fixtureId}|${visibleSignals.length}|${totalRenderedVertices}|${totalRawSamples}`;
      if (lastReportedRenderKeyRef.current !== renderKey) {
        lastReportedRenderKeyRef.current = renderKey;
        props.onRendered({
          fixtureId: props.fixtureId,
          signalCount: visibleSignals.length,
          renderedVertexCount: totalRenderedVertices,
          rawSampleCount: totalRawSamples,
        });
      }
    }
  };

  const scheduleDraw = (): void => {
    if (rafIdRef.current !== null) return;
    rafIdRef.current = requestAnimationFrame(drawFrame);
  };

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const updateSize = (): void => {
      const rect = el.getBoundingClientRect();
      sizeRef.current = {
        width: Math.max(100, Math.floor(rect.width)),
        height: Math.max(120, Math.floor(rect.height)),
      };
      scheduleDraw();
    };
    updateSize();
    const ro = new ResizeObserver(updateSize);
    ro.observe(el);
    return () => {
      ro.disconnect();
      if (rafIdRef.current !== null) {
        cancelAnimationFrame(rafIdRef.current);
        rafIdRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    scheduleDraw();
  }, [
    fixtureId,
    signals,
    events,
    viewStart,
    viewEnd,
    cursor1,
    cursor2,
    displayMode,
    selectedEventSequence,
  ]);

  const getPlotMetrics = () => {
    const plotWidth = Math.max(40, sizeRef.current.width - LEFT_GUTTER_PX - RIGHT_GUTTER_PX);
    return { plotLeft: LEFT_GUTTER_PX, plotWidth };
  };

  const handleWheel: React.WheelEventHandler<HTMLCanvasElement> = (e) => {
    e.preventDefault();
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const { plotLeft, plotWidth } = getPlotMetrics();
    const localX = Math.max(0, Math.min(plotWidth, e.clientX - rect.left - plotLeft));
    const cursorTime = pixelToTime(localX, viewStart, viewEnd, plotWidth);
    const zoomFactor = e.deltaY < 0 ? 0.8 : 1.25;
    const next = zoomViewAtCursor(viewStart, viewEnd, cursorTime, zoomFactor, bounds);
    onViewChange(next.viewStart, next.viewEnd);
  };

  const handlePointerDown: React.PointerEventHandler<HTMLCanvasElement> = (e) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const { plotLeft, plotWidth } = getPlotMetrics();
    const px = e.clientX - rect.left - plotLeft;
    const py = e.clientY - rect.top;

    // Check ruler event click
    if (py <= TOP_RULER_PX && events.length > 0 && onSelectEvent) {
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
        onCursorChange(activeCursor, closestEv.key.time, true);
        return;
      }
    }

    // Check cursor handle hit
    const c1Px = cursor1 !== null ? timeToPixel(cursor1, viewStart, viewEnd, plotWidth) : null;
    const c2Px = cursor2 !== null ? timeToPixel(cursor2, viewStart, viewEnd, plotWidth) : null;
    if (c1Px !== null && Math.abs(px - c1Px) <= CURSOR_HIT_PX) {
      dragStateRef.current = { mode: 'cursor', cursorIndex: 1 };
      canvas.setPointerCapture(e.pointerId);
      return;
    }
    if (c2Px !== null && Math.abs(px - c2Px) <= CURSOR_HIT_PX) {
      dragStateRef.current = { mode: 'cursor', cursorIndex: 2 };
      canvas.setPointerCapture(e.pointerId);
      return;
    }

    // Alt/Shift click places cursor directly, otherwise start pan (click without move places active cursor)
    if (e.shiftKey || e.button === 2) {
      const rawT = pixelToTime(Math.max(0, Math.min(plotWidth, px)), viewStart, viewEnd, plotWidth);
      const snapTolS = (SNAP_RADIUS_PX / plotWidth) * (viewEnd - viewStart);
      const primarySamples = signals[0]?.samples ?? [];
      const snap = findSnapTarget(primarySamples, events, rawT, snapTolS);
      onCursorChange(e.button === 2 ? 2 : activeCursor, snap.time, snap.isDiscontinuity);
      return;
    }

    dragStateRef.current = {
      mode: 'pan',
      startX: e.clientX,
      lastX: e.clientX,
      moved: false,
    };
    canvas.setPointerCapture(e.pointerId);
  };

  const handlePointerMove: React.PointerEventHandler<HTMLCanvasElement> = (e) => {
    const drag = dragStateRef.current;
    if (drag.mode === 'none') return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const { plotLeft, plotWidth } = getPlotMetrics();

    if (drag.mode === 'cursor') {
      const rect = canvas.getBoundingClientRect();
      const px = Math.max(0, Math.min(plotWidth, e.clientX - rect.left - plotLeft));
      const rawT = pixelToTime(px, viewStart, viewEnd, plotWidth);
      const snapTolS = (SNAP_RADIUS_PX / plotWidth) * (viewEnd - viewStart);
      const primarySamples = signals[0]?.samples ?? [];
      const snap = findSnapTarget(primarySamples, events, rawT, snapTolS);
      onCursorChange(drag.cursorIndex, snap.time, snap.isDiscontinuity);
      return;
    }

    if (drag.mode === 'pan') {
      const dx = e.clientX - drag.lastX;
      if (Math.abs(e.clientX - drag.startX) > 3) {
        drag.moved = true;
      }
      if (dx !== 0) {
        drag.lastX = e.clientX;
        const next = panViewByPixels(viewStart, viewEnd, dx, plotWidth, bounds);
        onViewChange(next.viewStart, next.viewEnd);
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

    if (drag.mode === 'pan' && !drag.moved && canvas) {
      const rect = canvas.getBoundingClientRect();
      const { plotLeft, plotWidth } = getPlotMetrics();
      const px = Math.max(0, Math.min(plotWidth, e.clientX - rect.left - plotLeft));
      const rawT = pixelToTime(px, viewStart, viewEnd, plotWidth);
      const snapTolS = (SNAP_RADIUS_PX / plotWidth) * (viewEnd - viewStart);
      const primarySamples = signals[0]?.samples ?? [];
      const snap = findSnapTarget(primarySamples, events, rawT, snapTolS);
      onCursorChange(activeCursor, snap.time, snap.isDiscontinuity);
    }
  };

  return (
    <div
      ref={containerRef}
      style={{
        position: 'relative',
        width: '100%',
        height: '100%',
        minHeight: 280,
        overflow: 'hidden',
        userSelect: 'none',
      }}
    >
      <canvas
        ref={canvasRef}
        onWheel={handleWheel}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onDoubleClick={() => onResetView?.()}
        onContextMenu={(e) => e.preventDefault()}
        style={{
          display: 'block',
          width: '100%',
          height: '100%',
          cursor: 'crosshair',
        }}
      />
    </div>
  );
};
