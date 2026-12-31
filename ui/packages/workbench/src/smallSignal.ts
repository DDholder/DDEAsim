import type { SchematicDocument } from '@ddea/canvas';

export interface SmallSignalConfig {
  sourceId: string;
  outputId: string;
  frequenciesHz: number[];
  bias?: number;
  amplitude: number;
  warmupCycles: number;
  measureCycles: number;
  samplesPerCycle: number;
}

export interface SmallSignalPoint {
  frequencyHz: number;
  valid: boolean;
  gainDb: number | null;
  phaseDeg: number | null;
  relativeMismatch: number | null;
  settlingError: number | null;
  diagnostics: string[];
}

export interface SmallSignalResult {
  format: 'ddea.small-signal/1';
  method: 'L1_injection';
  modelDigest: string;
  planDigest: string;
  sourceId: string;
  outputId: string;
  inputUnit: string;
  outputUnit: string;
  bias: number;
  amplitude: number;
  points: SmallSignalPoint[];
}

export const defaultSmallSignal = {
  sourceId: '', outputId: '', bias: '', amplitude: '0.01', frequencies: '100, 300, 1000, 3000, 10000',
  warmupCycles: '4', measureCycles: '3', samplesPerCycle: '64',
};

export function smallSignalSources(doc: SchematicDocument) {
  const steps = doc.experiment?.sources;
  const bound = new Set(Array.isArray(steps) ? steps.map(s => s?.component) : []);
  return (doc.components ?? []).filter(c => (c.type === 'Voltage' || c.type === 'Current') &&
    c.signalControl === undefined && c.pwmDrive === undefined && !bound.has(c.id));
}

export function smallSignalConfig(form: typeof defaultSmallSignal): SmallSignalConfig | string {
  if (!form.sourceId) return '请接入独立直流电压源或电流源。';
  if (!form.outputId) return '请将待测电压或电流接入示波器，确保 L1 记录该通道。';
  const frequenciesHz = form.frequencies.trim().split(/[，,\s]+/).map(Number);
  if (frequenciesHz.length > 64 || frequenciesHz.some((n, i) =>
    !Number.isFinite(n) || n <= 0 || (i > 0 && n <= frequenciesHz[i - 1]))) {
    return '请填写 1 至 64 个递增的正频率，单位为 Hz。';
  }
  const amplitude = Number(form.amplitude), bias = Number(form.bias);
  if (!(amplitude / 2 > 0) || !Number.isFinite(amplitude)) return '注入峰值须为有限正数。';
  if (!Number.isFinite(bias)) return '直流工作点须为有限数，留空使用电源原值。';
  const warmupCycles = Number(form.warmupCycles), measureCycles = Number(form.measureCycles);
  const samplesPerCycle = Number(form.samplesPerCycle);
  if (!Number.isInteger(warmupCycles) || warmupCycles < 1 || warmupCycles > 128) return '预热周期数须为 1 至 128 的整数。';
  if (!Number.isInteger(measureCycles) || measureCycles < 2 || measureCycles > 128) return '测量周期数须为 2 至 128 的整数。';
  if (!Number.isInteger(samplesPerCycle) || samplesPerCycle < 16 || samplesPerCycle > 4096) return '每周期采样点数须为 16 至 4096 的整数。';
  return { sourceId: form.sourceId, outputId: form.outputId, frequenciesHz, amplitude,
    ...(form.bias.trim() && { bias }), warmupCycles, measureCycles, samplesPerCycle };
}

// 同一计划可以连续更换注入点和频率，只有本次请求的完整回执才能用于绘图。
export function isSmallSignalResult(value: unknown, digest: string, config: SmallSignalConfig): value is SmallSignalResult {
  const r = value as Partial<SmallSignalResult> | null;
  return r?.format === 'ddea.small-signal/1' && r.method === 'L1_injection' &&
    r.planDigest === digest && typeof r.modelDigest === 'string' && !!r.modelDigest &&
    r.sourceId === config.sourceId && r.outputId === config.outputId &&
    (r.inputUnit === 'V' || r.inputUnit === 'A') && (r.outputUnit === 'V' || r.outputUnit === 'A') &&
    r.amplitude === config.amplitude && Number.isFinite(r.bias) && (config.bias === undefined || r.bias === config.bias) &&
    Array.isArray(r.points) && r.points.length === config.frequenciesHz.length &&
    r.points.every((p, i) => p?.frequencyHz === config.frequenciesHz[i] && typeof p.valid === 'boolean' &&
      Array.isArray(p.diagnostics) && p.diagnostics.every(d => typeof d === 'string') &&
      [p.relativeMismatch, p.settlingError].every(n => n == null || Number.isFinite(n)) &&
      (!p.valid || (Number.isFinite(p.gainDb) && Number.isFinite(p.phaseDeg))));
}
