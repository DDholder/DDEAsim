import { classifyPort, isPowerSwitch } from './portRules.js';
import { instancePortList } from './instanceInterface.js';
import { isNetworkTag, isSignalTag } from './tagKind.js';
import type {
  ComponentDecl,
  InstanceDecl,
  PortDecl,
  PortDirection,
  PortDtype,
  PortKind,
  PortSide,
  ResolvedPortInstance,
  SchematicDocument,
} from './types.js';

export interface ComponentPortTemplate {
  portId: string;
  name: string;
  direction: PortDirection;
  kind: PortKind;
  dtype: PortDtype;
  width: number;
  unit: string;
  side: PortSide;
  /** Fraction [0..1] along the side edge */
  offsetRatio?: number;
  directFeedthrough?: boolean;
}

export interface ComponentTypeDescriptor {
  type: string;
  domain: 'circuit' | 'control' | 'bridge';
  width: number;
  height: number;
  ports: ComponentPortTemplate[];
  isIdealVoltageSource?: boolean;
  isGround?: boolean;
  isControlledSource?: boolean;
  isMeasurementProbe?: boolean;
  breaksAlgebraicLoop?: boolean;
  isIsr?: boolean;
  isNonlinear?: boolean;
  supportsL2Model?: boolean;
  l2Pins?: string[];
}

const resistorPins: ComponentPortTemplate[] = [
  { portId: 'p', name: '1', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'left' },
  { portId: 'n', name: '2', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'right' },
];

function transistor(type: 'Switch' | 'IGBT' | 'MOSFET'): ComponentTypeDescriptor {
  const mos = type === 'MOSFET';
  return {
    type, domain: 'circuit', width: 96, height: 68, isNonlinear: true, supportsL2Model: true,
    // Switch 沿用已有器件模型的 D/G/S 绑定，仅按 IGBT 符号显示。
    l2Pins: type === 'IGBT' ? ['C', 'G', 'E'] : ['D', 'G', 'S'],
    ports: [
      { portId: 'p', name: mos ? 'D' : 'C', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'left' },
      { portId: 'n', name: mos ? 'S' : 'E', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'right' },
      { portId: 'drive', name: 'G', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'bottom' },
    ],
  };
}

const controlledOutput: ComponentPortTemplate[] = [
  { portId: 'p', name: '+', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'top' },
  { portId: 'n', name: '−', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'bottom' },
];
const voltageControlledPins: ComponentPortTemplate[] = [
  ...controlledOutput,
  { ...controlledOutput[0], portId: 'controlP', name: '控制 +', side: 'left', offsetRatio: 0.25 },
  { ...controlledOutput[1], portId: 'controlN', name: '控制 −', side: 'left', offsetRatio: 0.75 },
];

function signalInput(portId: string, name: string, unit: string, offsetRatio = 0.5): ComponentPortTemplate {
  return { portId, name, unit, offsetRatio, direction: 'input', kind: 'signal', dtype: 'double', width: 1, side: 'left' };
}

const CIRCUIT_DESCRIPTORS: Record<string, ComponentTypeDescriptor> = {
  ControlledVoltage: {
    type: 'ControlledVoltage', domain: 'bridge', width: 108, height: 76,
    isControlledSource: true, isIdealVoltageSource: true,
    ports: [...controlledOutput, signalInput('in', '控制电压', 'V')],
  },
  ControlledCurrent: {
    type: 'ControlledCurrent', domain: 'bridge', width: 108, height: 76, isControlledSource: true,
    ports: [...controlledOutput, signalInput('in', '控制电流', 'A')],
  },
  PowerMeter: {
    type: 'PowerMeter', domain: 'bridge', width: 88, height: 48,
    ports: [
      signalInput('voltage', '电压', 'V', 0.25), signalInput('current', '电流', 'A', 0.75),
      { portId: 'out', name: '瞬时功率', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: 'W', side: 'right', directFeedthrough: true },
    ],
  },
  EnergyMeter: {
    type: 'EnergyMeter', domain: 'bridge', width: 88, height: 48,
    ports: [
      signalInput('power', '功率', 'W'),
      { portId: 'out', name: '累计能量', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: 'J', side: 'right' },
    ],
  },
  SystemAnalysis: {
    type: 'SystemAnalysis', domain: 'circuit', width: 116, height: 72,
    ports: [
      signalInput('input', '输入功率', 'W', 0.2), signalInput('load', '负载功率', 'W'),
      signalInput('loss', '损耗功率', 'W', 0.8),
    ],
  },
  CCVS: { type: 'CCVS', domain: 'circuit', width: 108, height: 76, isIdealVoltageSource: true, ports: controlledOutput },
  CCCS: { type: 'CCCS', domain: 'circuit', width: 108, height: 76, ports: controlledOutput },
  // 互感通过两条电感支路的标识引用同名端，无额外电气节点。
  Mutual: { type: 'Mutual', domain: 'circuit', width: 116, height: 66, ports: [] },
  Voltage: {
    type: 'Voltage',
    domain: 'circuit',
    width: 80,
    height: 70,
    isIdealVoltageSource: true,
    ports: [
      { portId: 'p', name: '+', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'top' },
      { portId: 'n', name: '-', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'bottom' },
    ],
  },
  Current: {
    type: 'Current',
    domain: 'circuit',
    width: 80,
    height: 70,
    ports: [
      { portId: 'p', name: '+', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'A', side: 'top' },
      { portId: 'n', name: '-', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'A', side: 'bottom' },
    ],
  },
  R: {
    type: 'R',
    domain: 'circuit',
    width: 88,
    height: 52,
    ports: resistorPins,
  },
  VariableResistor: {
    type: 'VariableResistor',
    domain: 'circuit',
    width: 88,
    height: 80,
    ports: [
      ...resistorPins,
      { portId: 'resistance', name: '电阻值', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: 'Ω', side: 'top' },
    ],
  },
  L: {
    type: 'L',
    domain: 'circuit',
    width: 88,
    height: 52,
    ports: [
      { portId: 'p', name: '1', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'left' },
      { portId: 'n', name: '2', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'right' },
    ],
  },
  C: {
    type: 'C',
    domain: 'circuit',
    width: 80,
    height: 68,
    ports: [
      { portId: 'p', name: '+', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'top' },
      { portId: 'n', name: '-', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'bottom' },
    ],
  },
  Diode: {
    type: 'Diode',
    domain: 'circuit',
    width: 80,
    height: 56,
    isNonlinear: true,
    supportsL2Model: true,
    l2Pins: ['A', 'K'],
    ports: [
      { portId: 'p', name: 'A', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'left' },
      { portId: 'n', name: 'K', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'right' },
    ],
  },
  Switch: transistor('Switch'),
  IGBT: transistor('IGBT'),
  MOSFET: transistor('MOSFET'),
  Ground: {
    type: 'Ground',
    domain: 'circuit',
    width: 56,
    height: 48,
    isGround: true,
    ports: [
      { portId: 'gnd', name: '0', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'top' },
    ],
  },
  ControlledSource: {
    type: 'ControlledSource',
    domain: 'bridge',
    width: 108,
    height: 76,
    isControlledSource: true,
    ports: [
      { portId: 'ctrl', name: 'Ctrl', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'p', name: '+', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'top' },
      { portId: 'n', name: '-', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'bottom' },
    ],
  },
  VCVS: {
    type: 'VCVS',
    domain: 'bridge',
    width: 108,
    height: 76,
    isControlledSource: true,
    isIdealVoltageSource: true,
    ports: [
      { portId: 'ctrl', name: 'Vctrl', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: 'V', side: 'left' },
      { portId: 'p', name: '+', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'top' },
      { portId: 'n', name: '-', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'bottom' },
    ],
  },
  VCCS: {
    type: 'VCCS',
    domain: 'bridge',
    width: 108,
    height: 76,
    isControlledSource: true,
    ports: [
      { portId: 'ctrl', name: 'Ictrl', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: 'A', side: 'left' },
      { portId: 'p', name: '+', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'top' },
      { portId: 'n', name: '-', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'bottom' },
    ],
  },
  MeasurementProbe: {
    type: 'MeasurementProbe',
    domain: 'bridge',
    width: 52,
    height: 40,
    isMeasurementProbe: true,
    ports: [
      { ...controlledOutput[0], side: 'left', offsetRatio: 0.25 },
      { ...controlledOutput[1], side: 'left', offsetRatio: 0.75 },
      { portId: 'out', name: '电压', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: 'V', side: 'right', directFeedthrough: true },
    ],
  },
  Ammeter: {
    type: 'Ammeter', domain: 'bridge', width: 52, height: 40,
    // 电流表参与电路求解，不能按高阻表笔移出网表。
    isIdealVoltageSource: true,
    ports: [
      { ...controlledOutput[0], side: 'left' },
      { ...controlledOutput[1], side: 'right' },
      { portId: 'out', name: '电流', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: 'A', side: 'top', directFeedthrough: true },
    ],
  },
};

// Clock 输出仿真时间数值；只有 ClockSource 产生离散触发事件。
export const COMPONENT_DRAG_TYPE = 'application/x-ddea-component';

// 与控制编译器共用标量通道编号。未设置时保留元件库默认的四个输入。
export const MAX_SCOPE_INPUTS = 256;
export function scopeInputCount(comp: ComponentDecl): number {
  const n = comp.inputCount ?? 4;
  return typeof n === 'number' && Number.isInteger(n) && n >= 1 && n <= MAX_SCOPE_INPUTS ? n : 4;
}

export function isScopeInput(comp: ComponentDecl | undefined, port: string): boolean {
  return comp?.type === 'Scope' && /^in[1-9]\d*$/.test(port) && Number(port.slice(2)) <= scopeInputCount(comp);
}

function scopeTemplates(count: number): ComponentPortTemplate[] {
  return Array.from({ length: count }, (_, i) => ({
    portId: `in${i + 1}`, name: `通道 ${i + 1}`, direction: 'input', kind: 'signal', dtype: 'double',
    width: 1, unit: '', side: 'left', offsetRatio: (i + 0.5) / count,
  }));
}
export const scopeInputPorts = (comp: ComponentDecl): ComponentPortTemplate[] => scopeTemplates(scopeInputCount(comp));

// 与示波器多端口上限一致，默认两路输入，按 signs 或 weights 自动识别两至多路输入。
export const MAX_SUM_INPUTS = 256;

function parseSumPortIndex(port: string): number | null {
  if (!/^in[1-9]\d*$/.test(port)) return null;
  const n = Number(port.slice(2));
  return Number.isInteger(n) && n >= 1 && n <= MAX_SUM_INPUTS ? n : null;
}

export function sumInputCount(comp: ComponentDecl): number {
  const weights = comp.weights && typeof comp.weights === 'object' && !Array.isArray(comp.weights)
    ? (comp.weights as Record<string, unknown>)
    : undefined;
  let weightMax = 0;
  if (weights) {
    for (const [key, value] of Object.entries(weights)) {
      if (value === undefined) continue;
      const idx = parseSumPortIndex(key);
      if (idx !== null && idx > weightMax) weightMax = idx;
    }
  }
  const signsLen = Array.isArray(comp.signs) ? comp.signs.length : 0;
  const explicit = weights ? weightMax : signsLen;
  return Math.max(2, Math.min(MAX_SUM_INPUTS, explicit));
}

export function isSumInput(comp: ComponentDecl | undefined, port: string): boolean {
  const idx = comp?.type === 'Sum' ? parseSumPortIndex(port) : null;
  return idx !== null && idx <= sumInputCount(comp!);
}

export function sumInputSigns(comp: ComponentDecl): number[] {
  const count = sumInputCount(comp);
  const weights = comp.weights && typeof comp.weights === 'object' && !Array.isArray(comp.weights)
    ? (comp.weights as Record<string, unknown>)
    : undefined;
  const signs = Array.isArray(comp.signs) ? comp.signs : [];
  return Array.from({ length: count }, (_, i) => {
    const raw = weights?.[`in${i + 1}`] ?? signs[i];
    return typeof raw === 'number' && Number.isFinite(raw) ? raw : 1;
  });
}

export function sumInputPorts(comp: ComponentDecl): ComponentPortTemplate[] {
  const signs = sumInputSigns(comp);
  const count = signs.length;
  return signs.map((sign, i) => ({
    portId: `in${i + 1}`,
    name: `${sign < 0 ? '−' : '+'}${i + 1}`,
    direction: 'input',
    kind: 'signal',
    dtype: 'double',
    width: 1,
    unit: '1',
    side: 'left',
    offsetRatio: count === 2 ? (i === 0 ? 0.32 : 0.68) : (i + 0.5) / count,
  }));
}

export const SIGNAL_SOURCE_TYPES: readonly string[] = [
  'Constant', 'Step', 'Ramp', 'SineWave', 'PulseGenerator', 'TriangleWave', 'Sawtooth', 'Clock',
];

function signalSource(type: string): ComponentTypeDescriptor {
  return {
    type,
    domain: 'control',
    width: 96,
    height: 60,
    ports: [
      { portId: 'out', name: '输出', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: false },
    ],
  };
}

const legacyPwmPorts: ComponentPortTemplate[] = [
  { portId: 'duty', name: '占空比', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
  { portId: 'gate', name: '门极', direction: 'output', kind: 'trigger', dtype: 'uint8_t', width: 1, unit: '1', side: 'right', directFeedthrough: true },
];

const CONTROL_DESCRIPTORS: Record<string, ComponentTypeDescriptor> = {
  ...Object.fromEntries(SIGNAL_SOURCE_TYPES.map(type => [type, signalSource(type)])),
  Scope: {
    type: 'Scope', domain: 'control', width: 120, height: 96,
    ports: scopeTemplates(4),
  },
  PI: {
    type: 'PI',
    domain: 'control',
    width: 120,
    height: 68,
    ports: [
      { portId: 'in', name: 'In', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: 'V', side: 'left' },
      { portId: 'out', name: 'Out', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: true },
    ],
  },
  PID: {
    type: 'PID',
    domain: 'control',
    width: 120,
    height: 68,
    ports: [
      { portId: 'in', name: 'In', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: 'Out', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: true },
    ],
  },
  Gain: {
    type: 'Gain',
    domain: 'control',
    width: 96,
    height: 58,
    ports: [
      { portId: 'in', name: 'u', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: 'y', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: true },
    ],
  },
  Sum: {
    type: 'Sum',
    domain: 'control',
    width: 72,
    height: 72,
    ports: [
      { portId: 'in1', name: '+1', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left', offsetRatio: 0.32 },
      { portId: 'in2', name: '+2', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left', offsetRatio: 0.68 },
      { portId: 'out', name: 'sum', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: true },
    ],
  },
  TransferFn: {
    type: 'TransferFn',
    domain: 'control',
    width: 128,
    height: 68,
    ports: [
      { portId: 'in', name: 'u', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: 'y', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: false },
    ],
  },
  StateSpace: {
    type: 'StateSpace',
    domain: 'control',
    width: 128,
    height: 72,
    ports: [
      { portId: 'in', name: 'u', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: 'y', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: false },
    ],
  },
  BuckAveragePlant: {
    type: 'BuckAveragePlant',
    domain: 'control',
    width: 144,
    height: 76,
    breaksAlgebraicLoop: true,
    ports: [
      { portId: 'duty', name: 'd', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'vout', name: 'Vout', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: 'V', side: 'right', directFeedthrough: false },
    ],
  },
  UnitDelay: {
    type: 'UnitDelay',
    domain: 'control',
    width: 96,
    height: 60,
    breaksAlgebraicLoop: true,
    ports: [
      { portId: 'in', name: 'u', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: 'z⁻¹', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: false },
    ],
  },
  Hold: {
    type: 'Hold',
    domain: 'control',
    width: 104,
    height: 62,
    breaksAlgebraicLoop: true,
    ports: [
      { portId: 'in', name: 'u', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: 'ZOH', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: false },
    ],
  },
  ZOH: {
    type: 'ZOH',
    domain: 'control',
    width: 104,
    height: 62,
    breaksAlgebraicLoop: true,
    ports: [
      { portId: 'in', name: 'u', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: 'ZOH', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: false },
    ],
  },
  CBlock: {
    type: 'CBlock',
    domain: 'control',
    width: 148,
    height: 84,
    ports: [
      { portId: 'in', name: 'u', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: 'y', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: true },
    ],
  },
  ISR: {
    type: 'ISR',
    domain: 'control',
    width: 120,
    height: 70,
    isIsr: true,
    ports: [
      { portId: 'trig', name: 'IRQ', direction: 'input', kind: 'trigger', dtype: 'uint8_t', width: 1, unit: '1', side: 'top' },
      { portId: 'in', name: 'u', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: 'y', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: true },
    ],
  },
  PWM: {
    type: 'PWM',
    domain: 'control',
    isIdealVoltageSource: true,
    width: 112,
    height: 66,
    ports: [
      { portId: 'in', name: '占空比', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: '正端（+）', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'right', offsetRatio: 0.25 },
      { portId: 'ref', name: '负端（−）', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', side: 'right', offsetRatio: 0.75 },
    ],
  },
  ADC: {
    type: 'ADC',
    domain: 'control',
    width: 112,
    height: 66,
    breaksAlgebraicLoop: true,
    ports: [
      { portId: 'in', name: 'vin', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: 'V', side: 'left' },
      { portId: 'out', name: 'raw', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: 'V', side: 'right', directFeedthrough: false },
    ],
  },
  ClockSource: {
    type: 'ClockSource',
    domain: 'control',
    width: 112,
    height: 56,
    breaksAlgebraicLoop: true,
    ports: [
      { portId: 'trig', name: 'CLK', direction: 'output', kind: 'trigger', dtype: 'uint8_t', width: 1, unit: '1', side: 'right', directFeedthrough: false },
    ],
  },
  Saturation: {
    type: 'Saturation',
    domain: 'control',
    width: 96,
    height: 58,
    isNonlinear: true,
    ports: [
      { portId: 'in', name: 'u', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left' },
      { portId: 'out', name: 'y', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'right', directFeedthrough: true },
    ],
  },
  Comparator: {
    type: 'Comparator',
    domain: 'control',
    width: 96,
    height: 64,
    isNonlinear: true,
    ports: [
      { portId: 'in1', name: '+', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left', offsetRatio: 0.32 },
      { portId: 'in2', name: '-', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: '1', side: 'left', offsetRatio: 0.68 },
      { portId: 'out', name: 'cmp', direction: 'output', kind: 'trigger', dtype: 'uint8_t', width: 1, unit: '1', side: 'right', directFeedthrough: true },
    ],
  },
};

const tagDescriptors = new Map<string, ComponentTypeDescriptor>();
export function getComponentTypeDescriptor(type: string): ComponentTypeDescriptor | undefined {
  if (isNetworkTag(type)) {
    const known = tagDescriptors.get(type);
    if (known) return known;
    const signal = isSignalTag(type);
    const output = type === 'From' || type === 'SignalInput';
    const descriptor: ComponentTypeDescriptor = {
      type, domain: signal ? 'control' : 'circuit', width: 114, height: 42,
      ports: [{
        portId: signal ? output ? 'out' : 'in' : 'node',
        name: signal ? output ? '输出' : '输入' : '电气端子',
        kind: signal ? 'signal' : 'physical', direction: signal ? output ? 'output' : 'input' : 'inout',
        dtype: 'double', width: 1, unit: signal ? '1' : 'V', side: output ? 'right' : 'left',
      }],
    };
    tagDescriptors.set(type, descriptor);
    return descriptor;
  }
  if (type === 'Mosfet') return CIRCUIT_DESCRIPTORS.MOSFET;
  if (Object.hasOwn(CIRCUIT_DESCRIPTORS, type)) return CIRCUIT_DESCRIPTORS[type];
  const key = type === 'TransferFunction' ? 'TransferFn' : type === 'Limit' ? 'Saturation' : type;
  return Object.hasOwn(CONTROL_DESCRIPTORS, key) ? CONTROL_DESCRIPTORS[key] : undefined;
}

/** 旧控制图的状态空间块和信号桥保留原端口。连续电气模型用两个只读端子感测控制电压。 */
export function hasControlVoltage(comp: ComponentDecl) {
  return (['VCVS', 'VCCS'].includes(comp.type) && comp.value !== undefined) ||
    (comp.type === 'StateSpace' && typeof comp.a === 'number') ||
    (['VCVS', 'VCCS', 'StateSpace'].includes(comp.type) && (comp.controlP !== undefined || comp.controlN !== undefined));
}

export function isLocalSignalBlock(type: string): boolean {
  return type === 'Scope' || type === 'PWM' || SIGNAL_SOURCE_TYPES.includes(type);
}

export function isWiredSignalBlock(type: string): boolean {
  return isLocalSignalBlock(type) ||
    ['Gain', 'Sum', 'Saturation', 'Comparator', 'PI', 'PID', 'UnitDelay', 'Hold', 'ClockSource', 'ADC', 'ISR'].includes(type);
}

export function isWiringV2(doc: SchematicDocument): boolean {
  return doc.experiment?.wiringVersion === 2;
}

/** 只为已声明的电气端子分配模型节点。电压表和网络标签各自保存接线，不额外分配节点。 */
export function physicalBindings(part: ComponentDecl, version2 = true): { portId: string; field: string }[] {
  const desc = getComponentTypeDescriptor(part.type);
  if (!desc || isMeasurementProbeComponent(part) || isNetworkTag(part.type)) return [];
  const templates = hasControlVoltage(part) ? voltageControlledPins : desc.ports;
  const bindings = [];
  for (const { portId, kind } of templates) {
    if (kind !== 'physical' ||
        (part.ports?.length && !part.ports.some(p => p.portId === portId && p.kind === 'physical'))) continue;
    let field = portId;
    if (part.type === 'PWM') {
      if (!version2) continue;
      field = portId === 'out' ? 'p' : 'n';
    } else if (isPowerSwitch(part.type) && portId === 'drive') {
      if (!version2) continue;
      field = 'gate';
    }
    bindings.push({ portId, field });
  }
  return bindings;
}

export function electricalField(part: ComponentDecl | undefined, portId: string, version2 = true): string | undefined {
  return part && physicalBindings(part, version2).find(b => b.portId === portId)?.field;
}

export function electricalNode(part: ComponentDecl | undefined, portId: string, version2 = true): string | undefined {
  const field = electricalField(part, portId, version2);
  if (!part || !field) return;
  const value = field === 'gnd' ? part.gnd || '0' : part[field];
  return typeof value === 'string' && value ? value : undefined;
}

export function powerTarget(part: ComponentDecl): boolean {
  return !!part.p && !!part.n && ['R', 'VariableResistor', 'Voltage', 'Current', 'L', 'C', 'Diode',
    'Switch', 'IGBT', 'MOSFET', 'Mosfet', 'VCVS', 'CCVS', 'VCCS', 'CCCS', 'StateSpace',
    'ControlledVoltage', 'ControlledCurrent', 'PWM'].includes(part.type);
}

/** 只列已有支路未知量、器件状态或电容的储能状态。串联寄生后电容端压需要额外测量。 */
export function solvedOutput(part?: ComponentDecl): ComponentPortTemplate | undefined {
  if (!part) return;
  const base = { direction: 'output', kind: 'signal', dtype: 'double', width: 1 } as const;
  if (part.type === 'PWM' && (part.switchFrequency !== undefined || part.p || part.n)) {
    return { ...base, portId: 'appliedDuty', name: '实际占空比', unit: '1', side: 'top' };
  }
  if (part.type === 'C' && !(part.modelLevel === 'engineering' && (Number(part.esr) > 0 || Number(part.esl) > 0))) {
    return { ...base, portId: 'voltage', name: '端电压', unit: 'V', side: 'right' };
  }
  if ((part.type === 'StateSpace' && hasControlVoltage(part)) ||
      ['L', 'Voltage', 'ControlledVoltage', 'VCVS', 'CCVS', 'Diode', 'Switch', 'IGBT', 'MOSFET', 'Mosfet'].includes(part.type)) {
    const side = ['Voltage', 'ControlledVoltage', 'VCVS', 'CCVS', 'StateSpace'].includes(part.type) ? 'right' : 'top';
    return { ...base, portId: 'current', name: '支路电流', unit: 'A', side };
  }
}

export function solvedOutputs(part?: ComponentDecl): ComponentPortTemplate[] {
  const first = solvedOutput(part);
  if (!first || !part) return [];
  const gate = { ...first, portId: 'gateState', name: '开关状态', unit: '1' };
  if (part.type === 'PWM') return [
    { ...first, portId: 'commandDuty', name: '指令占空比', offsetRatio: 0.2 },
    first, { ...gate, name: '脉冲状态', offsetRatio: 0.8 },
  ];
  if (isPowerSwitch(part.type)) return [{ ...first, offsetRatio: 0.3 }, { ...gate, offsetRatio: 0.7 }];
  return [first];
}

export function isResistanceInput(type: string | undefined, portId: string): boolean {
  return type === 'VariableResistor' && portId === 'resistance';
}

export function isNumericSource(type: string | undefined, portId = 'out'): boolean {
  return portId === 'out' && type !== undefined && SIGNAL_SOURCE_TYPES.includes(type);
}

export function isSwitchingDeviceType(type: string): boolean {
  const desc = getComponentTypeDescriptor(type);
  if (desc?.supportsL2Model) return true;
  const lower = type.toLowerCase();
  return lower === 'switch' || lower === 'diode' || lower === 'mosfet' || lower === 'igbt';
}

export function getDefaultL2Pins(type: string): string[] {
  const desc = getComponentTypeDescriptor(type);
  if (desc?.l2Pins) return [...desc.l2Pins];
  if (type.toLowerCase() === 'diode') return ['A', 'K'];
  return ['D', 'G', 'S'];
}

export function isIdealVoltageSourceType(type: string): boolean {
  const desc = getComponentTypeDescriptor(type);
  if (desc?.isIdealVoltageSource) return true;
  const upper = type.toUpperCase();
  return upper === 'VOLTAGE' || upper === 'VSOURCE' || upper === 'VCVS' || upper === 'CCVS';
}

export function isControlledSourceComponent(comp: ComponentDecl): boolean {
  const desc = getComponentTypeDescriptor(comp.type);
  if (desc?.isControlledSource) return true;
  const t = comp.type.toLowerCase();
  return t === 'controlledsource' || t === 'vcvs' || t === 'vccs' || t === 'ccvs' || t === 'cccs';
}

export function isMeasurementProbeComponent(comp: ComponentDecl): boolean {
  const desc = getComponentTypeDescriptor(comp.type);
  if (desc?.isMeasurementProbe) return true;
  const t = comp.type.toLowerCase();
  return t === 'measurementprobe' || t === 'voltageprobe' || t === 'currentprobe';
}

export function isGroundComponent(comp: ComponentDecl): boolean {
  return comp.type.toLowerCase() === 'ground' || comp.type.toLowerCase() === 'gnd';
}

export function isUnitDelayLike(comp: ComponentDecl): boolean {
  const t = comp.type.toLowerCase();
  if (t === 'unitdelay' || t === 'unit_delay' || t === 'zoh' || t === 'hold' || t === 'clocksource' || t === 'adc' || t === 'buckaverageplant') {
    return true;
  }
  if (t === 'transferfn' || t === 'transfer_fn' || t === 'transferfunction') {
    const num = Array.isArray(comp.num) ? comp.num : null;
    const den = Array.isArray(comp.den) ? comp.den : null;
    if (num && den) {
      return num.length < den.length;
    }
    return true;
  }
  if (t === 'statespace' || t === 'state_space') {
    const d = typeof comp.d === 'number' ? comp.d : typeof comp.D === 'number' ? comp.D : 0;
    return d === 0;
  }
  return false;
}

export function getComponentSize(comp: ComponentDecl): { width: number; height: number } {
  const desc = getComponentTypeDescriptor(comp.type);
  const baseW = desc?.width ?? 116;
  const baseH = desc?.height ?? 64;
  if (comp.type === 'Sum' && !comp.ports?.length) {
    const count = sumInputCount(comp);
    return { width: baseW, height: baseH + (count > 2 ? (count - 2) * 18 : 0) };
  }
  const portCount = comp.type === 'Scope' ? scopeInputCount(comp) : comp.type === 'CBlock' && comp.cblock
    ? (comp.cblock.inputs?.length ?? 0) + (comp.cblock.outputs?.length ?? 0)
    : comp.ports?.length || desc?.ports.length || 0;
  const extraH = portCount > 4 ? (portCount - 4) * 14 : 0;
  return { width: baseW, height: baseH + extraH };
}

export function getInstanceSize(inst: InstanceDecl): { width: number; height: number } {
  const ports = inst.ports ?? [];
  const physical = ports.filter(p => p.direction === 'inout').length;
  const leftCount = ports.filter((p) => p.direction === 'input').length;
  const rightCount = ports.filter((p) => p.direction !== 'input').length;
  const rows = Math.max(2, leftCount, rightCount);
  return {
    width: Math.max(168, (Math.ceil(physical / 2) + 1) * 54),
    height: Math.max(84, 34 + rows * 22),
  };
}

export function getProjectPortSize(): { width: number; height: number } {
  return { width: 92, height: 32 };
}

export function resolveComponentPorts(
  comp: ComponentDecl,
  defaultClockId = 'sample',
  connections?: SchematicDocument['connections'],
  showMeasurements = false,
): ResolvedPortInstance[] {
  const compClock = typeof comp.clockId === 'string' && comp.clockId ? comp.clockId : defaultClockId;

  // 1. Explicit CBlock specification
  if (comp.type === 'CBlock' && comp.cblock) {
    const inputs = (comp.cblock.inputs ?? []).map((entry): PortDecl => ({
      portId: entry.id,
      name: entry.id,
      direction: 'input',
      kind: 'signal',
      dtype: entry.dtype,
      width: entry.width,
      unit: entry.unit ?? '1',
      clockId: entry.clockId ?? compClock,
    }));
    const outputs = (comp.cblock.outputs ?? []).map((entry): PortDecl => ({
      portId: entry.id,
      name: entry.id,
      direction: 'output',
      kind: 'signal',
      dtype: entry.dtype,
      width: entry.width,
      unit: entry.unit ?? '1',
      clockId: entry.clockId ?? compClock,
      directInputs: entry.directInputs ?? inputs.map((i) => i.portId),
    }));
    return layoutPortList('component', comp.id, [...inputs, ...outputs], getComponentSize(comp));
  }

  // 2. Explicit ports[] on the component
  if (comp.type !== 'Scope' && Array.isArray(comp.ports) && comp.ports.length > 0) {
    return layoutPortList('component', comp.id, comp.ports, getComponentSize(comp), comp.type);
  }

  // 3. Built-in descriptor templates
  const desc = getComponentTypeDescriptor(comp.type);
  if (desc) {
    // 旧版 PWM 输出触发事件；编辑频率也不能破坏已保存的 duty/gate 接线。
    const legacy = comp.type === 'PWM' && comp.triggerMode !== 'wired' && ((!comp.p && !comp.n && comp.switchFrequency === undefined) || connections?.some(c =>
      ((c.from.componentId ?? c.from.instanceId) === comp.id && c.from.portId === 'gate') ||
      ((c.to.componentId ?? c.to.instanceId) === comp.id && c.to.portId === 'duty')));
    const base: ComponentPortTemplate[] = comp.type === 'Scope' ? scopeInputPorts(comp)
      : comp.type === 'Sum' ? [...sumInputPorts(comp), ...desc.ports.filter(p => p.direction !== 'input')]
      : comp.triggerMode === 'wired' && comp.type === 'ADC' ? [
        ...desc.ports,
        { ...CONTROL_DESCRIPTORS.ISR.ports[0], name: '采样触发' },
        { ...CONTROL_DESCRIPTORS.ClockSource.ports[0], portId: 'ready', name: '转换完成', side: 'bottom' },
      ]
      : comp.triggerMode === 'wired' && comp.type === 'PWM' ? [
        signalInput('in', '占空比', '1', 0.25), signalInput('enable', '使能', '1', 0.75), ...desc.ports.slice(1),
      ]
      : comp.controlMode === 'wired' && (comp.type === 'CCVS' || comp.type === 'CCCS')
        ? [...controlledOutput, signalInput('in', '控制支路电流', 'A')]
      : legacy ? legacyPwmPorts : hasControlVoltage(comp) ? voltageControlledPins
      : comp.type === 'Comparator' && comp.outputMode === 'numeric' ? desc.ports.map((p): ComponentPortTemplate =>
        p.portId === 'out' ? { ...p, name: '比较结果', kind: 'signal', dtype: 'double' } : p)
      : desc.ports;
    const templates = showMeasurements ? [...base, ...solvedOutputs(comp)] : base;
    const height = comp.type === 'Scope' || comp.type === 'Sum' ? getComponentSize(comp).height : desc.height;
    const inputIds = templates.filter((p) => p.direction === 'input').map((p) => p.portId);
    const hasExplicitDirect = Array.isArray(comp.directInputs);

    return templates.map((tpl) => {
      const portClock = tpl.kind === 'physical' ? 'continuous' : compClock;
      const directInputs =
        tpl.direction === 'output'
          ? hasExplicitDirect
            ? [...(comp.directInputs as string[])]
            : tpl.directFeedthrough && !isUnitDelayLike(comp)
              ? [...inputIds]
              : []
          : undefined;
      const specifiedUnit = isNumericSource(comp.type) ? comp.unit : comp.outputUnit;
      const unit = tpl.portId === 'out' && tpl.kind === 'signal'
        ? typeof specifiedUnit === 'string' && specifiedUnit ? specifiedUnit : tpl.unit
        : tpl.unit;
      const port: PortDecl = {
        portId: tpl.portId,
        name: tpl.name,
        direction: tpl.direction,
        kind: tpl.kind,
        dtype: tpl.dtype,
        width: tpl.width,
        unit,
        clockId: portClock,
        ...(directInputs !== undefined ? { directInputs } : {}),
      };
      const side = tpl.side;
      return {
        ...classifyPort(comp.type, port),
        ownerKind: 'component',
        ownerId: comp.id,
        port,
        side,
        localOffset: computeSideOffset(desc.width, height, side, tpl.offsetRatio ?? 0.5),
      };
    });
  }

  // 4. Fallback generic block
  const fallbackPorts: PortDecl[] = [
    {
      portId: 'in',
      name: 'in',
      direction: 'input',
      kind: 'signal',
      dtype: 'double',
      width: 1,
      unit: '1',
      clockId: compClock,
    },
    {
      portId: 'out',
      name: 'out',
      direction: 'output',
      kind: 'signal',
      dtype: 'double',
      width: 1,
      unit: '1',
      clockId: compClock,
      directInputs: Array.isArray(comp.directInputs) ? [...comp.directInputs] : ['in'],
    },
  ];
  return layoutPortList('component', comp.id, fallbackPorts, { width: 116, height: 64 });
}

export function resolveInstancePorts(inst: InstanceDecl, doc?: SchematicDocument): ResolvedPortInstance[] {
  const ports = instancePortList(inst, doc);
  const size = getInstanceSize(inst);
  return layoutPortList('instance', inst.instanceId, ports, size);
}

export function resolveProjectPort(port: PortDecl): ResolvedPortInstance {
  const size = getProjectPortSize();
  const side: PortSide = port.direction === 'input' ? 'right' : 'left';
  return {
    ...classifyPort(undefined, port),
    ownerKind: 'projectPort',
    ownerId: 'self',
    port,
    side,
    localOffset: computeSideOffset(size.width, size.height, side, 0.5),
  };
}

export function resolveAllPortsInDocument(doc: SchematicDocument): ResolvedPortInstance[] {
  const defaultClockId =
    doc.clocks && doc.clocks.length > 0 ? doc.clocks[0].clockId : 'sample';
  const result: ResolvedPortInstance[] = [];
  for (const p of doc.ports ?? []) {
    result.push(resolveProjectPort(p));
  }
  for (const c of doc.components ?? []) {
    result.push(...resolveComponentPorts(c, defaultClockId, doc.connections, doc.view?.components?.[c.id]?.showMeasurements));
  }
  for (const inst of doc.instances ?? []) {
    result.push(...resolveInstancePorts(inst, doc));
  }
  return result;
}

function layoutPortList(
  ownerKind: 'component' | 'instance',
  ownerId: string,
  ports: readonly PortDecl[],
  size: { width: number; height: number },
  type?: string,
): ResolvedPortInstance[] {
  const leftPorts = ports.filter((p) => p.direction === 'input');
  const rightPorts = ports.filter((p) => p.direction === 'output');
  const topBottomPorts = ports.filter((p) => p.direction === 'inout');

  const resolved: ResolvedPortInstance[] = [];
  leftPorts.forEach((port, idx) => {
    const ratio = (idx + 1) / (leftPorts.length + 1);
    resolved.push({
      ...classifyPort(type, port),
      ownerKind,
      ownerId,
      port,
      side: 'left',
      localOffset: computeSideOffset(size.width, size.height, 'left', ratio),
    });
  });
  rightPorts.forEach((port, idx) => {
    const ratio = (idx + 1) / (rightPorts.length + 1);
    resolved.push({
      ...classifyPort(type, port),
      ownerKind,
      ownerId,
      port,
      side: 'right',
      localOffset: computeSideOffset(size.width, size.height, 'right', ratio),
    });
  });
  topBottomPorts.forEach((port, idx) => {
    const side: PortSide = idx % 2 === 0 ? 'top' : 'bottom';
    const ratio =
      Math.floor(idx / 2 + 1) / (Math.ceil((topBottomPorts.length + (idx % 2 === 0 ? 1 : 0)) / 2) + 1);
    resolved.push({
      ...classifyPort(type, port),
      ownerKind,
      ownerId,
      port,
      side,
      localOffset: computeSideOffset(size.width, size.height, side, ratio),
    });
  });
  return resolved;
}

function computeSideOffset(
  width: number,
  height: number,
  side: PortSide,
  ratio: number,
): { x: number; y: number } {
  const hw = width / 2;
  const hh = height / 2;
  const t = Math.max(0.1, Math.min(0.9, ratio));
  switch (side) {
    case 'left':
      return { x: -hw, y: -hh + t * height };
    case 'right':
      return { x: hw, y: -hh + t * height };
    case 'top':
      return { x: -hw + t * width, y: -hh };
    case 'bottom':
      return { x: -hw + t * width, y: hh };
  }
}
