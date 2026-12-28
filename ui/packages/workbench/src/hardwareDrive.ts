import type { SchematicDocument } from '@ddea/canvas';
import type { Measurement } from './coupling.js';

interface DrivePorts {
  id: string;
  dutyPort: string;
  enablePort?: string;
  frequency: number;
  initialDuty: number;
}

export type Protection = {
  direction: 'rising' | 'falling';
  threshold: number;
  release: number;
  latched: boolean;
} & ({ kind: 'voltage'; p: string; n: string } | { kind: 'current'; component: string; sign: 1 | -1 });

export interface HardwareDriver extends DrivePorts {
  mode: 'hardware';
  lowDrive?: string;
  tickSeconds: number;
  deadTicks: number;
  alignment: 'edge' | 'center';
  loadPoint: 'zero' | 'peak' | 'zeroAndPeak';
  adc: {
    portId: string; windowTicks: number; conversionTicks: number; bits: number;
    lower: number; upper: number; side: 'left' | 'right'; rounding: 'nearest' | 'floor';
  };
  isr: { writeDelayTicks: number; busy: 'drop' | 'coalesce' };
  periodWrites?: { tick: number; periodTicks: number; compareTicks: number }[];
  protection?: Protection;
}

export type JointDriver = (DrivePorts & { mode: 'ideal' | 'synchronous' }) | HardwareDriver;

export function gateNames(driver: JointDriver) {
  return driver.mode === 'hardware' && driver.lowDrive ? [driver.id, driver.lowDrive] : [driver.id];
}

/** 只有同一控制实例的电压或电流输入可以交给该驱动的 ADC。 */
export function adcInputs(doc: SchematicDocument, measurements: Measurement[], driver: JointDriver) {
  const instance = doc.connections?.find(c => c.to.instanceId === 'self' && c.to.portId === driver.dutyPort)?.from.instanceId;
  if (!instance) return [];
  const ids = new Set(doc.connections?.filter(c => c.to.instanceId === instance && c.from.instanceId === 'self')
    .map(c => c.from.portId));
  return measurements.filter(m => ids.has(m.portId) && (m.kind === 'current' || m.kind === 'voltage'));
}

/** 显式切换才填入可见默认值。恢复理想或同步模式时，去除外设专有字段。 */
export function switchDrive(driver: JointDriver, mode: JointDriver['mode'], inputs: Measurement[]): JointDriver {
  if (mode === driver.mode) return driver;
  const { id, dutyPort, enablePort, frequency, initialDuty } = driver;
  const base = { id, dutyPort, ...(enablePort && { enablePort }), frequency, initialDuty };
  if (mode !== 'hardware') return { ...base, mode };
  const selected = inputs.length === 1 ? inputs[0] : undefined;
  return {
    ...base, mode, tickSeconds: 1e-7, deadTicks: 0, alignment: 'edge', loadPoint: 'zero',
    adc: { portId: selected?.portId ?? '', windowTicks: 1, conversionTicks: 2, bits: 12,
      lower: selected?.kind === 'current' ? -10 : 0, upper: selected?.kind === 'current' ? 10 : 24,
      side: 'left', rounding: 'nearest' },
    isr: { writeDelayTicks: 8, busy: 'drop' },
  };
}

const count = (value: number) => Number.isInteger(value) && value >= 0 && value <= 0xffffffff;
const validRange = (d: HardwareDriver, period: number, compare: number) =>
  count(period) && period >= 2 && count(compare) &&
    (d.alignment === 'center' ? period % 2 === 0 && compare <= period / 2 : compare < period);

export function hardwarePeriod(d: HardwareDriver) {
  return Math.round(1 / (d.frequency * d.tickSeconds));
}

/** 与工程层 control_ticks 采用相同的皮秒表示和舍入裕量。 */
function picoseconds(seconds: number) {
  const raw = seconds * 1e12, ticks = Math.round(raw), restored = ticks / 1e12;
  if (Number.isSafeInteger(ticks) && ticks > 0 && (ticks - 1) / 1e12 < restored && restored < (ticks + 1) / 1e12 &&
      (seconds === restored || Math.abs(raw - ticks) <= Math.min(2 * Number.EPSILON * ticks, 0.125))) return ticks;
}

export function hardwareIssue(doc: SchematicDocument, d: HardwareDriver, measurements: Measurement[]): string | undefined {
  const { adc, isr, protection: p } = d;
  const period = hardwarePeriod(d);
  const tickPs = picoseconds(d.tickSeconds), cycle = picoseconds(1 / d.frequency);
  if (!tickPs || !cycle || cycle % tickPs) return '硬件时基必须是正整数皮秒，并能整除载波周期。';
  if (!['edge', 'center'].includes(d.alignment) || !['zero', 'peak', 'zeroAndPeak'].includes(d.loadPoint) ||
      (d.alignment === 'edge' && d.loadPoint !== 'zero')) return '边沿对齐只能在零点装载。';
  if (!validRange(d, period, Math.round(d.initialDuty * (d.alignment === 'center' ? period / 2 : period)))) {
    return '请检查初始周期和比较值。中心对齐周期须为偶数，边沿对齐比较值须低于周期。';
  }
  if (!count(d.deadTicks)) return '死区须为非负整数计数。';
  if (!adc || !isr) return '硬件模式必须同时设置 ADC 与 ISR。';
  const inputs = adcInputs(doc, measurements, d);
  if (inputs.length !== 1 || !adc.portId || inputs[0].portId !== adc.portId) {
    return '每个硬件控制实例须接入一路电压或电流作为 ADC 输入，其余输入使用激励。';
  }
  if (!count(adc.windowTicks) || !count(adc.conversionTicks) || !count(isr.writeDelayTicks)) {
    return '采样窗口、转换与写回延迟均须为非负整数计数。';
  }
  if (!count(adc.bits) || adc.bits < 1 || adc.bits > 32 || !Number.isFinite(adc.upper - adc.lower) || adc.upper <= adc.lower ||
      !['left', 'right'].includes(adc.side) || !['nearest', 'floor'].includes(adc.rounding)) {
    return '请检查 ADC 位数（1–32 位）、量程上下限、采样侧和量化方式。';
  }
  if (!['drop', 'coalesce'].includes(isr.busy)) return '请选择 ISR 忙时的处理方式。';
  const writes = d.periodWrites ?? [];
  if (!Array.isArray(writes) || writes.length > 10000 || writes.some((w, index) =>
    !w || !count(w.tick) || !validRange(d, w.periodTicks, w.compareTicks) || (index && writes[index - 1].tick >= w.tick) ||
    w.tick * tickPs >= Math.round(Number(doc.experiment?.endTime) * 1e12))) {
    return '请检查变频写入的周期、比较值与时刻。写入时刻必须严格递增且早于终点。';
  }
  if (p) {
    if (p.kind === 'current') {
      if (![1, -1].includes(p.sign) || !doc.components?.some(c => c.id === p.component && ['R', 'L'].includes(c.type))) {
        return '电流保护须选择实际电阻或电感支路以及电流方向。';
      }
    } else if (p.kind !== 'voltage' || !p.p || !p.n || p.p === p.n) return '电压保护须选择两个不同的测量节点。';
    if (!Number.isFinite(p.threshold) || !Number.isFinite(p.release) || typeof p.latched !== 'boolean' ||
        !(p.direction === 'rising' ? p.release < p.threshold : p.direction === 'falling' && p.release > p.threshold)) {
      return '保护上升触发时释放值须低于阈值，下降触发时须高于阈值。';
    }
  }
}
