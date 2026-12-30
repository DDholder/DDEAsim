import { sampleEnvelopeAtTime } from './envelopeBuffer.js';
import { sampleAtTime } from './transform.js';
import type { EnvelopeSignalTrace, SignalSeries } from './types.js';

export interface ScopeRuler {
  id: string;
  label: string;
  time: number;
  color: string;
}

export type ScopeRulerPair = readonly [string, string];

export interface ScopeRulerDelta {
  from: ScopeRuler;
  to: ScopeRuler;
  deltaT: number;
  frequencyHz: number | null;
}

export interface RulerChannelReading {
  inRange: boolean;
  text: string;
  compactText: string;
  atDiscontinuity: boolean;
  /** 用于在画布上标注交点圆点与计算差值的标量值（跳变点取 t⁺，包络取区间中值）。 */
  plotValue: number | null;
  leftValue?: number;
  rightValue?: number;
  envelopeMin?: number;
  envelopeMax?: number;
}

export const RULER_PALETTE = [
  '#38bdf8',
  '#fb923c',
  '#4ade80',
  '#e879f9',
  '#facc15',
  '#2dd4bf',
  '#f87171',
  '#a78bfa',
] as const;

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

export function formatRulerTime(time: number, viewSpan?: number): string {
  if (!Number.isFinite(time)) return '—';
  if (viewSpan !== undefined && viewSpan > 0 && viewSpan < 1e-5 && Math.abs(time) >= 1e-4) {
    const decimals = Math.min(8, Math.max(1, 2 - Math.floor(Math.log10((viewSpan / 8) * 1e6))));
    return `${(time * 1e6).toFixed(decimals)} µs`;
  }
  return formatSIValue(time, 's');
}

export function rulerColorForIndex(index1Based: number): string {
  const safe = Math.max(1, Math.floor(index1Based));
  return RULER_PALETTE[(safe - 1) % RULER_PALETTE.length];
}

export function createDefaultRulers(start: number, end: number): ScopeRuler[] {
  const safeStart = Number.isFinite(start) ? start : 0;
  const safeEnd = Number.isFinite(end) && end > safeStart ? end : safeStart + 1e-3;
  const span = safeEnd - safeStart;
  return [
    { id: 'c1', label: 'C1', time: safeStart + span * 0.25, color: rulerColorForIndex(1) },
    { id: 'c2', label: 'C2', time: safeStart + span * 0.75, color: rulerColorForIndex(2) },
  ];
}

/** 在当前可视时间窗内选择与现有标尺最不拥挤的放置位置。 */
export function pickNextRulerTime(
  existing: readonly ScopeRuler[],
  viewStart: number,
  viewEnd: number,
): number {
  const safeStart = Number.isFinite(viewStart) ? viewStart : 0;
  const safeEnd = Number.isFinite(viewEnd) && viewEnd > safeStart ? viewEnd : safeStart + 1e-3;
  const visibleTimes = existing
    .map((r) => r.time)
    .filter((t) => Number.isFinite(t) && t > safeStart && t < safeEnd)
    .sort((a, b) => a - b);

  if (visibleTimes.length === 0) {
    return safeStart + 0.5 * (safeEnd - safeStart);
  }

  const points = [safeStart, ...visibleTimes, safeEnd];
  let bestScore = -1;
  let bestMid = safeStart + 0.5 * (safeEnd - safeStart);
  for (let i = 0; i + 1 < points.length; i += 1) {
    const gap = points[i + 1] - points[i];
    if (gap <= 0) continue;
    const isEdge = i === 0 || i + 2 === points.length;
    // 略微偏向已有标尺之间的内部空隙，避免新增标尺贴近画布最边缘。
    const score = gap * (isEdge ? 0.95 : 1);
    if (score > bestScore) {
      bestScore = score;
      bestMid = 0.5 * (points[i] + points[i + 1]);
    }
  }
  return bestMid;
}

export function createNextRuler(
  existing: readonly ScopeRuler[],
  viewStart: number,
  viewEnd: number,
  explicitTime?: number,
): ScopeRuler {
  const used = new Set(existing.map((r) => r.id));
  let index = 1;
  while (used.has(`c${index}`)) {
    index += 1;
  }
  const time =
    explicitTime !== undefined && Number.isFinite(explicitTime)
      ? explicitTime
      : pickNextRulerTime(existing, viewStart, viewEnd);
  return {
    id: `c${index}`,
    label: `C${index}`,
    time,
    color: rulerColorForIndex(index),
  };
}

export function resolveRulerPair(
  rulers: readonly ScopeRuler[],
  preferred?: ScopeRulerPair | null,
): ScopeRulerPair | null {
  if (rulers.length < 2) return null;
  const ids = new Set(rulers.map((r) => r.id));
  if (preferred) {
    const [fromId, toId] = preferred;
    const hasFrom = ids.has(fromId);
    const hasTo = ids.has(toId);
    if (hasFrom && hasTo && fromId !== toId) {
      return [fromId, toId];
    }
    if (hasFrom) {
      const other = rulers.find((r) => r.id !== fromId);
      if (other) return [fromId, other.id];
    }
    if (hasTo) {
      const other = rulers.find((r) => r.id !== toId);
      if (other) return [other.id, toId];
    }
  }
  return [rulers[0].id, rulers[1].id];
}

export function updateRulerPairSelection(
  rulers: readonly ScopeRuler[],
  current: ScopeRulerPair | null | undefined,
  slot: 'from' | 'to',
  nextId: string,
): ScopeRulerPair | null {
  const resolved = resolveRulerPair(rulers, current);
  if (!resolved) return null;
  if (!rulers.some((r) => r.id === nextId)) return resolved;
  const [fromId, toId] = resolved;
  if (slot === 'from') {
    if (nextId === toId) return [toId, fromId];
    return [nextId, toId];
  }
  if (nextId === fromId) return [toId, fromId];
  return [fromId, nextId];
}

export function computeRulerDelta(
  rulers: readonly ScopeRuler[],
  pair?: ScopeRulerPair | null,
): ScopeRulerDelta | null {
  const resolved = resolveRulerPair(rulers, pair);
  if (!resolved) return null;
  const from = rulers.find((r) => r.id === resolved[0]);
  const to = rulers.find((r) => r.id === resolved[1]);
  if (!from || !to) return null;
  const deltaT = to.time - from.time;
  const absDt = Math.abs(deltaT);
  return {
    from,
    to,
    deltaT,
    frequencyHz: absDt > 1e-18 ? 1 / absDt : null,
  };
}

function formatSignalScalar(value: number, unit: string): string {
  if (!unit || unit === '1') {
    if (!Number.isFinite(value)) return 'NaN';
    return String(Number(value.toPrecision(5)));
  }
  return formatSIValue(value, unit);
}

/** 统一采样通道在指定时刻的数值（同时兼容原始样本与共享缓冲包络数据）。 */
export function probeSignalAtTime(
  signal: SignalSeries,
  envelope: EnvelopeSignalTrace | undefined,
  time: number,
): RulerChannelReading {
  const unit = signal.descriptor.unit;
  if (!Number.isFinite(time)) {
    return {
      inRange: false,
      text: '—',
      compactText: '—',
      atDiscontinuity: false,
      plotValue: null,
    };
  }

  if (signal.samples.length > 0) {
    const probe = sampleAtTime(signal.samples, time, signal.descriptor.kind);
    if (!probe.inRange || probe.value === null) {
      return {
        inRange: false,
        text: '超出范围',
        compactText: '超出范围',
        atDiscontinuity: false,
        plotValue: null,
      };
    }
    if (
      probe.atDiscontinuity &&
      probe.leftValue !== undefined &&
      probe.rightValue !== undefined
    ) {
      const leftText = formatSIValue(probe.leftValue, unit);
      const rightText = formatSIValue(probe.rightValue, unit);
      return {
        inRange: true,
        text: `t⁻=${leftText} | t⁺=${rightText}`,
        compactText: `${formatSignalScalar(probe.leftValue, unit)}→${formatSignalScalar(probe.rightValue, unit)}`,
        atDiscontinuity: true,
        plotValue: probe.rightValue,
        leftValue: probe.leftValue,
        rightValue: probe.rightValue,
      };
    }
    return {
      inRange: true,
      text: formatSIValue(probe.value, unit),
      compactText: formatSignalScalar(probe.value, unit),
      atDiscontinuity: false,
      plotValue: probe.value,
    };
  }

  if (envelope) {
    const ep = sampleEnvelopeAtTime(envelope, time);
    if (!ep.inRange || ep.vMin === null || ep.vMax === null) {
      return {
        inRange: false,
        text: '超出范围',
        compactText: '超出范围',
        atDiscontinuity: false,
        plotValue: null,
      };
    }
    if (ep.atDiscontinuity && ep.leftValue !== undefined && ep.rightValue !== undefined) {
      const leftText = formatSIValue(ep.leftValue, unit);
      const rightText = formatSIValue(ep.rightValue, unit);
      return {
        inRange: true,
        text: `t⁻=${leftText} | t⁺=${rightText}`,
        compactText: `${formatSignalScalar(ep.leftValue, unit)}→${formatSignalScalar(ep.rightValue, unit)}`,
        atDiscontinuity: true,
        plotValue: ep.rightValue,
        leftValue: ep.leftValue,
        rightValue: ep.rightValue,
      };
    }
    if (Math.abs(ep.vMax - ep.vMin) <= 1e-12 * Math.max(1, Math.abs(ep.vMax))) {
      return {
        inRange: true,
        text: formatSIValue(ep.vMin, unit),
        compactText: formatSignalScalar(ep.vMin, unit),
        atDiscontinuity: false,
        plotValue: ep.vMin,
      };
    }
    const mid = 0.5 * (ep.vMin + ep.vMax);
    return {
      inRange: true,
      text: `[${formatSIValue(ep.vMin, unit)}, ${formatSIValue(ep.vMax, unit)}]`,
      compactText: `[${formatSignalScalar(ep.vMin, unit)}, ${formatSignalScalar(ep.vMax, unit)}]`,
      atDiscontinuity: false,
      plotValue: mid,
      envelopeMin: ep.vMin,
      envelopeMax: ep.vMax,
    };
  }

  return {
    inRange: false,
    text: '—',
    compactText: '—',
    atDiscontinuity: false,
    plotValue: null,
  };
}

export function formatChannelDelta(
  from: RulerChannelReading,
  to: RulerChannelReading,
  unit: string,
): string {
  if (!from.inRange || !to.inRange || from.plotValue === null || to.plotValue === null) {
    return '—';
  }
  const diff = to.plotValue - from.plotValue;
  const formatted = formatSIValue(diff, unit);
  return diff > 0 ? `+${formatted}` : formatted;
}

/** 将同一条竖向标尺上重叠的多个通道数值标签沿纵轴避让，并限制在 [minY, maxY] 内。 */
export function layoutVerticalLabels(
  items: readonly { y: number; height: number }[],
  minY: number,
  maxY: number,
  gap = 2,
): number[] {
  if (items.length === 0) return [];
  const indexed = items.map((item, idx) => ({
    idx,
    y: Math.max(minY, Math.min(maxY - item.height, item.y - item.height / 2)),
    height: item.height,
  }));
  indexed.sort((a, b) => a.y - b.y);

  // 从上往下推开重叠项
  for (let i = 1; i < indexed.length; i += 1) {
    const minAllowed = indexed[i - 1].y + indexed[i - 1].height + gap;
    if (indexed[i].y < minAllowed) {
      indexed[i].y = minAllowed;
    }
  }
  // 若最底部超出 maxY，再从下往上回推
  const last = indexed[indexed.length - 1];
  if (last.y + last.height > maxY) {
    last.y = maxY - last.height;
    for (let i = indexed.length - 2; i >= 0; i -= 1) {
      const maxAllowed = indexed[i + 1].y - indexed[i].height - gap;
      if (indexed[i].y > maxAllowed) {
        indexed[i].y = maxAllowed;
      }
    }
  }
  // 最终顶部钳位
  for (const item of indexed) {
    item.y = Math.max(minY, Math.min(maxY - item.height, item.y));
  }

  const result = new Array<number>(items.length);
  for (const item of indexed) {
    result[item.idx] = item.y;
  }
  return result;
}
