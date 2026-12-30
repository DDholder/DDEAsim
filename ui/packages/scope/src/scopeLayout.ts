import type { DiscreteEventRecord } from './types.js';
import { timeToPixel } from './transform.js';

export const RULER = 30;
export const AXIS = 28;
const MIN_PITCH = 60;

export type VerticalRange = { minY: number; maxY: number };

/** 与绘图时的上下 6 像素留白一致，保证指针指向的幅值不动。 */
export function zoomVertical(range: VerticalRange, y: number, height: number, factor: number) {
  const { minY, maxY } = range;
  const ratio = Math.max(0, Math.min(1, (y - 6) / Math.max(1, height - 12)));
  const anchor = maxY - ratio * (maxY - minY);
  const lo = anchor + (minY - anchor) * factor;
  const hi = anchor + (maxY - anchor) * factor;
  return Number.isFinite(hi - lo) && hi - lo >= 1e-18 ? { minY: lo, maxY: hi } : range;
}

/** 与绘图时的上下 6 像素留白一致，使波形随指针纵向平移 deltaPx 像素。 */
export function panVertical(range: VerticalRange, deltaPx: number, height: number): VerticalRange {
  const { minY, maxY } = range;
  const span = maxY - minY;
  if (!Number.isFinite(deltaPx) || !Number.isFinite(span) || span <= 0 || deltaPx === 0) return range;
  const usable = Math.max(1, height - 12);
  const shift = (deltaPx / usable) * span;
  const lo = minY + shift;
  const hi = maxY + shift;
  return Number.isFinite(lo) && Number.isFinite(hi) ? { minY: lo, maxY: hi } : range;
}

export function panTarget(layout: ReturnType<typeof scopeLayout>, x: number, y: number, scroll: number) {
  const inPlotX = x >= layout.left && x <= layout.left + layout.plotWidth;
  const inYAxisX = x >= 0 && x < layout.left;
  const inLaneY = y >= RULER && y < RULER + layout.plotHeight;
  const inXAxisY = y >= RULER + layout.plotHeight;
  const offset = y + scroll - RULER;
  return {
    horizontal: inPlotX && (inLaneY || inXAxisY),
    vertical: (inPlotX || inYAxisX) && inLaneY,
    lane: Math.floor(offset / layout.pitch),
  };
}

export function wheelTarget(layout: ReturnType<typeof scopeLayout>, x: number, y: number, scroll: number) {
  const inLane = y >= RULER && y < RULER + layout.plotHeight;
  const offset = y + scroll - RULER;
  return { horizontal: x >= layout.left, vertical: inLane,
    lane: Math.floor(offset / layout.pitch), laneY: offset % layout.pitch };
}

export function scopeLayout(width: number, height: number, tracks: number) {
  const left = Math.min(136, Math.floor(width * 0.36));
  const plotWidth = Math.max(1, width - left - 16);
  const plotHeight = Math.max(1, height - RULER - AXIS);
  // 首屏尽量只展示完整轨道，不在时间轴上方露出半行文字。
  const rows = Math.max(1, Math.min(tracks, Math.floor(plotHeight / MIN_PITCH)));
  const pitch = Math.max(MIN_PITCH, plotHeight / rows);
  return {
    left, plotWidth, plotHeight, pitch,
    divisions: Math.max(1, Math.min(8, Math.floor(plotWidth / 102))),
    scrollHeight: Math.max(0, tracks * pitch - plotHeight),
  };
}

// 仅合并尺上的标记；命中检测和游标仍以完整事件序列为准。
export function eventRuler(events: readonly DiscreteEventRecord[], start: number, end: number,
  width: number, selected: number | null) {
  const bins = new Map<number, { x: number; count: number }>();
  let selectedX: number | null = null;
  for (const { key } of events) {
    if (key.time < start || key.time > end) continue;
    const x = timeToPixel(key.time, start, end, width);
    if (key.sequence === selected) selectedX = x;
    const column = Math.floor(x / 5);
    const bin = bins.get(column);
    if (bin) bin.count++;
    else bins.set(column, { x, count: 1 });
  }
  return { bins, selectedX };
}
