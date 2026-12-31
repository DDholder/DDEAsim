import { useId, useState } from 'react';
import {
  MAX_SUM_INPUTS,
  createBatchCommand,
  createRemoveConnectionCommand,
  createUpdateComponentPropsCommand,
  isPowerSwitch,
  isWiredSignalBlock,
  sumInputCount,
  type CanvasCommand,
  type ComponentDecl,
  type SchematicDocument,
} from '@ddea/canvas';
import { defaultThresholdVoltage, endpointId, isSignalSource, sampleSignal, signalDefaults, validateSignal } from '../signals.js';
import { resistanceError } from '../resistance.js';
import { controllerFrequencyIssue } from '../controllerWiring.js';
import {
  boundDevice, decimal, engineeringFields, parseTemperature, sameTemperatureTable, temperatureColumns,
  temperatureDraft, temperaturePreview,
} from '../engineeringParameters.js';
import {
  controlModelDraft, modelField, modelFieldVisible, modeOptions, parseControlModel,
} from '../controlModelParameters.js';

interface ParameterProps {
  component: ComponentDecl;
  connections?: SchematicDocument['connections'];
  wiringV2?: boolean;
  independentControl?: boolean;
  taskPeriod?: number;
  legacyCircuit?: boolean;
  fixedDrive?: boolean;
  synchronous?: boolean;
  sharedGateVoltage?: boolean;
  dynamicDrive?: boolean;
  endTime?: number;
  resistanceDrive?: boolean;
  readOnly: boolean;
  onExecuteCommand: (command: CanvasCommand) => void;
}

type Draft = Record<string, string>;
type Caption = [name: string, unit?: string];

const engineeringCaptions: Record<string, Caption> = {
  dcr: ['直流内阻 DCR', 'Ω'], esr: ['等效串联电阻 ESR', 'Ω'], esl: ['等效串联电感 ESL', 'H'],
  leakageResistance: ['漏电阻', 'Ω'], internalResistance: ['电源内阻', 'Ω'],
  saturationVoltage: ['饱和压降 VCE(sat)', 'V'], onResistance: ['导通电阻', 'Ω'],
  offConductance: ['关断电导', 'S'], forwardVoltage: ['正向压降', 'V'],
  bodyResistance: ['体二极管电阻', 'Ω'], temperatureC: ['固定工作温度', '℃'], temperatureCurve: ['温度表'],
};

const values: Record<string, Caption> = {
  R: ['电阻', 'Ω'], L: ['电感', 'H'], C: ['电容', 'F'],
  Voltage: ['电压', 'V'], Current: ['电流', 'A'], Constant: ['常量值'],
  VCCS: ['跨导', 'A/V'], VCVS: ['电压增益', 'V/V'], CCCS: ['电流增益', 'A/A'],
  CCVS: ['跨阻', 'Ω'], Mutual: ['互感', 'H'],
};

const captions: Record<string, Caption> = {
  lowVoltage: ['低电平电压', 'V'], deadTime: ['死区时间', 's'], tickPeriod: ['计数周期', 's'],
  inverted: ['脉冲极性'], sign: ['功率正方向'], unit: ['信号单位'], outputUnit: ['输出单位'],
  samplePeriod: ['采样周期', 's'], samplePhase: ['采样相位', 's'],
  windowTime: ['采样窗口', 's'], conversionTime: ['转换时长', 's'], writeDelay: ['写回延迟', 's'],
  bits: ['量化位数'],
  gateVoltage: ['高电平电压', 'V'], thresholdVoltage: ['栅射阈值 VGE(th)', 'V'],
  value: ['数值'], initialCurrent: ['初始电流', 'A'], initialVoltage: ['初始电压', 'V'],
  a: ['状态系数 a'], b: ['输入系数 b'], d: ['直通系数 d'],
  kp: ['比例增益 Kp'], ki: ['积分增益 Ki'], kd: ['微分增益 Kd'], filterRadS: ['微分滤波角频率', 'rad/s'],
  gain: ['增益'], tau: ['时间常数', 's'], bias: ['偏置'], initialIntegral: ['积分初值'],
  initialFilter: ['微分滤波初值'], nFilter: ['微分滤波角频率', 'rad/s'],
  min: ['输出下限'], max: ['输出上限'], target: ['目标值'], initial: ['初始值'],
  lowerLimit: ['限幅下限'], upperLimit: ['限幅上限'],
  vin: ['输入电压', 'V'], l: ['电感', 'H'], c: ['电容', 'F'], rLoad: ['负载电阻', 'Ω'],
  duty: ['占空比'], switchingHz: ['开关频率', 'Hz'], switchFrequency: ['开关频率', 'Hz'],
  stepTime: ['阶跃时刻', 's'], initialValue: ['初始值'], finalValue: ['终值'], startTime: ['起始时刻', 's'],
  slope: ['斜率', '1/s'], amplitude: ['幅值'], frequency: ['频率', 'Hz'], phase: ['初相位', 'rad'],
  period: ['周期', 's'], pulseWidth: ['脉冲宽度', '%'], phaseDelay: ['相位延迟', 's'],
  num: ['分子系数'], den: ['分母系数'], signs: ['输入符号'], weights: ['输入权重'],
  numerator: ['分子系数'], denominator: ['分母系数'], initialState: ['离散状态初值'],
  domain: ['模型形式'], realization: ['控制器实现'], method: ['离散化方法'], prewarpRadS: ['预畸变角频率', 'rad/s'],
};

const listKeys = new Set(['num', 'den', 'numerator', 'denominator', 'signs', 'weights']);
const continuousSource = (type: string) => ['Ramp', 'SineWave', 'TriangleWave', 'Clock'].includes(type);
const units = { '': '自动', '1': '无量纲', s: '时间（s）', V: '电压（V）', A: '电流（A）',
  Ω: '电阻（Ω）', W: '功率（W）', J: '能量（J）' };
const wiringOptions: Record<string, Record<string, string>> = {
  unit: units, outputUnit: units, inverted: { false: '正相', true: '反相' },
  sign: { '1': '吸收为正', '-1': '输出为正' },
};

function caption(type: string, key: string): Caption {
  if (key === 'forwardVoltage' && ['MOSFET', 'Mosfet'].includes(type)) return ['体二极管压降', 'V'];
  if (key === 'phase' && type === 'PWM') return ['载波相位', '周'];
  if (key === 'lowerLimit' && type === 'ADC') return ['量程下限'];
  if (key === 'upperLimit' && type === 'ADC') return ['量程上限'];
  if (key === 'thresholdVoltage' && ['MOSFET', 'Mosfet'].includes(type)) return ['栅源阈值 VGS(th)', 'V'];
  if (key === 'thresholdVoltage' && type === 'Switch') return ['开关阈值', 'V'];
  if (key === 'c' && type === 'StateSpace') return ['输出系数 c'];
  if (key === 'value' && Object.hasOwn(values, type)) return values[type];
  if (key === 'gain' && type === 'VCCS') return ['跨导', 'A/V'];
  return captions[key] ?? engineeringCaptions[key];
}

export function parameterDraft(component: ComponentDecl, independentControl = false, wiringV2 = false): Draft {
  const draft: Draft = {};
  if (isSignalSource(component.type) || component.type === 'PWM') {
    for (const [key, fallback] of Object.entries(signalDefaults(component.type))) {
      draft[key] = String(component[key] ?? fallback);
    }
  } else {
    for (const key of Object.keys(captions)) {
      const value = component[key];
      if (typeof value === 'number' && !listKeys.has(key) && !Object.hasOwn(wiringOptions, key)) draft[key] = String(value);
      if (Array.isArray(value) && (key === 'num' || key === 'den')) draft[key] = value.join(', ');
    }
    if (component.type === 'IGBT' || component.type === 'Switch') draft.thresholdVoltage ??= String(defaultThresholdVoltage);
    if (component.type === 'L') draft.initialCurrent ??= '0';
    if (component.type === 'C') draft.initialVoltage ??= '0';
    const fields = engineeringFields(component, wiringV2);
    if (fields.length) {
      draft.modelLevel = component.modelLevel ?? 'ideal';
      for (const key of fields) {
        draft[key] = String(component[key] ?? (key === 'leakageResistance' ? '' : 0));
      }
      const columns = temperatureColumns(component, wiringV2);
      if (columns.length) {
        draft.temperatureC = String(component.temperatureC ?? '');
        draft.temperatureCurve = temperatureDraft(component, columns);
      }
    }
    if (!wiringV2 && (component.type === 'R' || component.type === 'VariableResistor')) draft.powerRole = component.powerRole ?? 'load';
    // 独立实验显示内置缺省值。只提交实际编辑的字段，兼容旧实验及显式初值、限幅别名。
    if (independentControl && (component.type === 'PI' || component.type === 'PID')) {
      draft.kp ??= '0.01';
      draft.ki ??= '10';
      draft.bias ??= '0.5';
      if (!draft.initial) draft.initialIntegral ??= '0';
      if (!draft.lowerLimit) draft.min ??= '0.05';
      if (!draft.upperLimit) draft.max ??= '0.95';
      if (component.type === 'PID') {
        draft.kd ??= '0';
        if (!draft.nFilter) draft.filterRadS ??= '1000';
        draft.initialFilter ??= '0';
      }
    }
    if (independentControl && ['UnitDelay', 'Hold', 'ZOH'].includes(component.type) && !draft.initial) {
      draft.initialValue ??= '0';
    }
    if (component.type === 'Sum') {
      const weights = component.weights as Record<string, number> | undefined;
      const signs = Array.isArray(component.signs) ? component.signs : [];
      draft.bias ??= '0';
      const count = sumInputCount(component);
      draft[weights || independentControl ? 'weights' : 'signs'] = Array.from({ length: count }, (_, index) =>
        weights?.[`in${index + 1}`] ?? signs[index] ?? 1).join(', ');
    }
  }
  if (wiringV2) {
    const { type } = component;
    const defaults = (values: Record<string, string | number | boolean>) => {
      for (const [key, fallback] of Object.entries(values)) draft[key] = String(component[key] ?? fallback);
    };
    if (type === 'PWM') defaults({
      switchFrequency: 100000, gateVoltage: 15, lowVoltage: 0, phase: 0, deadTime: 0, tickPeriod: 0, inverted: false,
    });
    if (isPowerSwitch(type)) defaults({ thresholdVoltage: defaultThresholdVoltage });
    if (isSignalSource(type) && type !== 'Clock') defaults({ unit: '' });
    if (type === 'PowerMeter' || type === 'EnergyMeter') defaults({ sign: 1 });
    if (type === 'Gain') defaults({ gain: 1, bias: 0, outputUnit: '' });
    if (type === 'PI' || type === 'PID') defaults({
      kp: 0.01, ki: 10, ...(type === 'PID' ? { kd: 0 } : {}), bias: 0, initial: 0, min: 0, max: 1, outputUnit: '',
    });
    if (type === 'UnitDelay' || type === 'Hold') defaults({ initialValue: 0 });
    if (type === 'Saturation') defaults({ lowerLimit: -1, upperLimit: 1 });
    if (type === 'ADC') defaults({
      windowTime: 1e-7, conversionTime: 2e-7, initialValue: 0, bits: 0, lowerLimit: -10, upperLimit: 10,
    });
    if (type === 'ISR') defaults({ writeDelay: 8e-7, initialValue: 0 });
    if ((isWiredSignalBlock(type) && !['Scope', 'Constant', 'Step', 'PulseGenerator', 'ADC', 'ISR'].includes(type)) ||
        ['ControlledVoltage', 'ControlledCurrent', 'VariableResistor'].includes(type)) {
      defaults({ samplePeriod: continuousSource(type) ? 0 : 1e-5, samplePhase: 0 });
    }
    return draft;
  }
  return independentControl ? { ...draft, ...controlModelDraft(component) } : draft;
}

/** 支持输入逗号分隔的 1/-1（如 "1, -1, 1, -1"）或符号序列（如 "+-+-"、"+, -, +, -"）。 */
function parseSumSigns(text: string): number[] | null {
  const trimmed = text.trim();
  if (!trimmed) return null;
  const compact = trimmed.replace(/[\s,，]+/g, '');
  if (/^[+\-−]+$/.test(compact)) {
    return [...compact].map(ch => ch === '+' ? 1 : -1);
  }
  const list = trimmed.split(/[,，]/).map(token => {
    const t = token.trim();
    if (t === '+') return 1;
    if (t === '-' || t === '−') return -1;
    return decimal(t);
  });
  return list.every(v => Number.isFinite(v) && Math.abs(v) === 1) ? list : null;
}

// 只提交数值真正变化的字段，不能把兼容旧工程的显示默认值写回模型。
export function parameterChanges(initial: Draft, draft: Draft, parsed: Record<string, unknown>) {
  const patch: Record<string, unknown> = {};
  for (const key of Object.keys(initial)) {
    if (Object.hasOwn(engineeringCaptions, key) && draft.modelLevel === 'ideal') {
      if (initial.modelLevel === 'engineering') patch[key] = undefined;
      continue;
    }
    if (draft[key] === initial[key]) continue;
    if (key === 'temperatureCurve') {
      if (!sameTemperatureTable(initial[key], draft[key])) patch[key] = parsed[key];
      continue;
    }
    if (key === 'temperatureC' && !initial[key].trim() && !draft[key].trim()) continue;
    if (modelField(key, initial)) {
      if (key === 'prewarpRadS' || key === 'method') patch.method = parsed.method;
      else {
        patch[key] = parsed[key];
        if ((key === 'domain' || key === 'realization') && !modelFieldVisible('method', draft)) patch.method = undefined;
      }
      continue;
    }
    if (Object.hasOwn(wiringOptions, key)) {
      patch[key] = parsed[key];
      continue;
    }
    if (key === 'modelLevel' || key === 'powerRole') {
      patch[key] = parsed[key] === 'ideal' || parsed[key] === 'load' ? undefined : parsed[key];
      continue;
    }
    if (key === 'leakageResistance' && !initial[key].trim() && !draft[key].trim()) continue;
    if (key === 'signs') {
      const before = parseSumSigns(initial[key]);
      const after = parseSumSigns(draft[key]);
      if (!before || !after || before.length !== after.length || before.some((value, i) => value !== after[i])) {
        patch[key] = parsed[key];
      }
      continue;
    }
    const before = initial[key].split(/[,，]/).map(decimal);
    const after = draft[key].split(/[,，]/).map(decimal);
    if (before.length !== after.length || before.some((value, i) => value !== after[i])) patch[key] = parsed[key];
  }
  return patch;
}

type Parsed = { patch: Record<string, unknown> & Pick<ComponentDecl, 'temperatureC' | 'temperatureCurve'>; error: null }
  | { error: string; field?: string };

export function parseParameters(component: ComponentDecl, draft: Draft, period?: number, wiringV2 = false): Parsed {
  const patch: Record<string, number | number[]> = {};
  const options: Record<string, string | boolean | number | undefined> = {};
  const { type } = component;
  const fields = engineeringFields(component, wiringV2);
  if (draft.modelLevel !== undefined && (!fields.length || !['ideal', 'engineering'].includes(draft.modelLevel))) {
    return { field: 'modelLevel', error: '当前元件不支持所选 L1 模型。' };
  }
  const temperature = draft.modelLevel === 'ideal' ? { error: null, patch: {} }
    : parseTemperature(temperatureColumns(component, wiringV2), draft);
  if (temperature.error !== null) return temperature;
  const continuous = wiringV2 && continuousSource(type) && Number(draft.samplePeriod) === 0;
  for (const [key, text] of Object.entries(draft)) {
    if (key === 'modelLevel' || key === 'powerRole' || key === 'temperatureC' || key === 'temperatureCurve' || modelField(key, draft)) continue;
    if (continuous && (key === 'samplePeriod' || key === 'samplePhase')) {
      patch[key] = 0;
      continue;
    }
    if (Object.hasOwn(wiringOptions, key)) {
      if (!Object.hasOwn(wiringOptions[key], text)) return { field: key, error: `${caption(type, key)[0]}选项无效。` };
      options[key] = key === 'inverted' ? text === 'true' : key === 'sign' ? Number(text) : text || undefined;
      continue;
    }
    const engineering = Object.hasOwn(engineeringCaptions, key);
    if (engineering && !fields.includes(key)) return { field: key, error: '当前元件不支持该工程参数。' };
    if (engineering && draft.modelLevel !== 'engineering') continue;
    if (key === 'leakageResistance' && !text.trim()) continue;
    const [name] = caption(type, key);
    if (listKeys.has(key)) {
      if (key === 'signs') {
        const list = parseSumSigns(text);
        if (!list || list.length < 2 || list.length > MAX_SUM_INPUTS) {
          return { field: key, error: '请填写至少两个输入符号：1（相加）或 -1（相减），如 1, -1, 1, -1 或 +-+-。' };
        }
        patch[key] = list;
        continue;
      }
      const list = text.split(/[,，]/).map(decimal);
      if (!list.every(Number.isFinite)) return { field: key, error: `${name}须为逗号分隔的有限数值，不能留空。` };
      if (key === 'weights' && (list.length < 2 || list.length > MAX_SUM_INPUTS)) {
        return { field: key, error: '请填写至少两个输入的权重。' };
      }
      patch[key] = list;
    } else {
      const value = decimal(text);
      if (!Number.isFinite(value)) return { field: key, error: `${name}须为有限数值。` };
      if (key === 'bits' && (!Number.isInteger(value) || value < 0 || value > 32)) {
        return { field: key, error: '量化位数须为 0 到 32 的整数，填 0 表示理想采样。' };
      }
      if (['windowTime', 'conversionTime', 'writeDelay'].includes(key) && value < 0) {
        return { field: key, error: `${name}不能小于 0。` };
      }
      if (engineering && value < 0) return { field: key, error: `${name}不能小于 0。` };
      if (engineering && value > 0 && !Number.isFinite(1 / value)) {
        return { field: key, error: `${name}过小，倒数超出数值范围。` };
      }
      const positive = (key === 'value' && ['R', 'L', 'C'].includes(type))
        || key === 'leakageResistance'
        || (key === 'c' && type !== 'StateSpace')
        || ['filterRadS', 'nFilter', 'tau', 'l', 'rLoad', 'switchingHz', 'switchFrequency', 'thresholdVoltage', 'samplePeriod'].includes(key)
        || (type === 'BuckAveragePlant' && key === 'vin');
      if (positive && value <= 0) return { field: key, error: `${name}必须大于 0。` };
      if (key === 'duty' && type === 'BuckAveragePlant' && (value <= 0 || value >= 1)) {
        return { field: key, error: '平均模型的占空比必须大于 0 且小于 1。' };
      }
      patch[key] = value;
    }
  }
  if (!continuous && (Number(patch.samplePhase) < 0 || patch.samplePhase >= patch.samplePeriod)) {
    return { field: 'samplePhase', error: '采样相位须大于等于 0 且小于采样周期。' };
  }
  if (wiringV2 && type === 'PWM') {
    if (patch.gateVoltage <= patch.lowVoltage) return { field: 'gateVoltage', error: '高电平电压必须大于低电平电压。' };
    const frequency = Number(patch.switchFrequency), tickPeriod = Number(patch.tickPeriod);
    const phase = Number(patch.phase), deadTime = Number(patch.deadTime);
    if (phase < 0 || phase >= 1) return { field: 'phase', error: '载波相位须在 0 到 1 周之间，不含 1 周。' };
    if (deadTime < 0 || deadTime * frequency >= 1) return { field: 'deadTime', error: '死区时间须大于等于 0 且小于开关周期。' };
    if (tickPeriod !== 0) {
      const ticks = 1 / (frequency * tickPeriod);
      if (!Number.isFinite(ticks) || Math.round(ticks) < 2 || Math.round(ticks) > 1e12 ||
          Math.abs(ticks - Math.round(ticks)) > 16 * Number.EPSILON * ticks) {
        return { field: 'tickPeriod', error: '开关周期须为计数周期的整数倍，至少两拍。填 0 可关闭计数量化。' };
      }
    }
  }
  if (patch.min >= patch.max) {
    return { error: '下限必须小于上限。' };
  }
  if (type === 'ADC') {
    if (patch.bits && patch.lowerLimit >= patch.upperLimit) return { error: '量程上限须大于下限。' };
  } else if (patch.lowerLimit > patch.upperLimit) return { error: '限幅下限不能大于上限。' };
  const num = patch.numerator ?? patch.num, den = patch.denominator ?? patch.den;
  if (Array.isArray(den)) {
    if (den[0] === 0) return { field: patch.denominator ? 'denominator' : 'den', error: '分母最高次项系数不能为 0。' };
    if (Array.isArray(num) && num.slice(0, Math.max(0, num.length - den.length)).some(v => v !== 0)) {
      return { field: patch.numerator ? 'numerator' : 'num', error: '分子的阶数不能高于分母。' };
    }
  }
  if (Array.isArray(patch.weights)) {
    const weights = Object.fromEntries(patch.weights.map((weight, index) => [`in${index + 1}`, weight]));
    return { error: null, patch: { ...patch, weights } };
  }
  const error = wiringV2 && type === 'PWM' ? null : validateSignal({ ...component, ...patch });
  if (error) return { error };
  const model = parseControlModel(component, draft, patch, period);
  if (model.error !== null) return model;
  return { error: null, patch: {
    ...patch,
    ...options,
    ...model.patch,
    ...temperature.patch,
    ...(draft.modelLevel ? { modelLevel: draft.modelLevel } : {}),
    ...(draft.powerRole ? { powerRole: draft.powerRole } : {}),
  } };
}

function previewInterval(source: ComponentDecl): [number, number] {
  switch (source.type) {
    case 'Step': return [0, Number(source.stepTime) * 2 || 1];
    case 'Ramp': return [0, Number(source.startTime) * 2 || 1];
    case 'PulseGenerator': {
      const delay = Number(source.phaseDelay);
      const period = Number(source.period);
      return [Math.max(0, delay - period / 4), delay + 2 * period];
    }
    case 'SineWave': case 'TriangleWave': case 'Sawtooth': return [0, 2 / Number(source.frequency)];
    default: return [0, 1];
  }
}

function tick(value: number): string {
  const rounded = Number(value.toPrecision(4));
  return Number.isFinite(rounded) ? String(rounded) : value.toExponential(3);
}

function previewTimes(source: ComponentDecl, start: number, end: number): number[] {
  // 对齐边沿，避免等间隔采样遗漏极窄的脉冲。
  if (source.type === 'PulseGenerator') {
    const delay = Number(source.phaseDelay);
    const period = Number(source.period);
    const width = period * (Number(source.pulseWidth) / 100);
    return [start, delay, delay + width, delay + period, delay + period + width, end];
  }
  if (source.type === 'Step') return [start, Number(source.stepTime), end];
  if (source.type === 'Ramp') return [start, Number(source.startTime), end];
  if (source.type === 'Constant' || source.type === 'Clock') return [start, end];
  return Array.from({ length: 401 }, (_, i) => end * (i / 400));
}

function SignalPreview({ source }: { source: ComponentDecl }) {
  const [start, end] = previewInterval(source);
  const unavailable = <div className="parameter-note">数值超出波形预览范围。</div>;
  if (!Number.isFinite(end) || end <= start) return unavailable;
  const times = previewTimes(source, start, end);
  let samples: number[];
  try {
    samples = times.map((time, i) => {
      // 脉冲平台取区间中点，避免延迟时间远大于周期时边沿的舍入误差。
      const t = source.type === 'PulseGenerator' && i + 1 < times.length
        ? time + (times[i + 1] - time) / 2 : time;
      return sampleSignal(source, t);
    });
  } catch {
    return unavailable;
  }
  const low = Math.min(...samples);
  const high = Math.max(...samples);
  if (!Number.isFinite(high - low)) return unavailable;
  const stepped = source.type === 'Step' || source.type === 'PulseGenerator';
  const trace = samples.map((value, i) => {
    const x = 72 + (times[i] - start) / (end - start) * 460;
    const y = low === high ? 64 : 114 - (value - low) / (high - low) * 100;
    return `${i === 0 ? 'M' : stepped ? 'H' : 'L'}${x.toFixed(2)}${i && stepped ? 'V' : ' '}${y.toFixed(2)}`;
  }).join('');
  return (
    <figure className="parameter-preview">
      <figcaption>波形预览 <span>时间（s）</span></figcaption>
      <svg data-testid="signal-preview" role="img" aria-label={`信号波形，${tick(start)} 至 ${tick(end)} 秒`} viewBox="0 0 552 144">
        <path className="parameter-grid-lines" d="M72 14H532M72 64H532M72 114H532M72 14V114M187 14V114M302 14V114M417 14V114M532 14V114" />
        <g textAnchor="end">
          {low === high ? <text x="64" y="68">{tick(low)}</text> : <>
            <text x="64" y="18">{tick(high)}</text>
            <text x="64" y="118">{tick(low)}</text>
          </>}
        </g>
        <text x="72" y="136">{tick(start)}</text>
        <text x="302" y="136" textAnchor="middle">{tick(start + (end - start) / 2)}</text>
        <text x="532" y="136" textAnchor="end">{tick(end)}</text>
        <path className="parameter-trace" d={trace} />
      </svg>
    </figure>
  );
}

export function ComponentParameters(props: ParameterProps) {
  const { component, readOnly } = props;
  const initial = parameterDraft(component, props.independentControl, props.wiringV2);
  // 切换元件、撤销重做或进入只读时重建草稿；画布视图变化不应清空输入。
  const key = JSON.stringify([component.id, component.type, readOnly, initial]);
  return <ParameterForm key={key} {...props} initial={initial} />;
}

function ParameterForm({ component, connections, taskPeriod, legacyCircuit, wiringV2, fixedDrive, synchronous, sharedGateVoltage, dynamicDrive, endTime, resistanceDrive, readOnly, onExecuteCommand, initial }: ParameterProps & { initial: Draft }) {
  const [draft, setDraft] = useState(initial);
  const errorId = useId();
  const engineering = draft.modelLevel === 'engineering';
  const keys = Object.keys(initial).filter(key => {
    if (key === 'samplePhase' && wiringV2 && continuousSource(component.type) && Number(draft.samplePeriod) === 0) return false;
    if (component.type === 'ADC' && ['lowerLimit', 'upperLimit'].includes(key)) return Number(draft.bits) > 0;
    if (!modelFieldVisible(key, draft)) return false;
    if (key === 'modelLevel' || key === 'powerRole') return !legacyCircuit;
    return !Object.hasOwn(engineeringCaptions, key) || engineering;
  });
  const source = isSignalSource(component.type);
  const bound = wiringV2 && boundDevice(component);
  if (!keys.length && !source && !bound) return null;

  let parsed: Parsed = !wiringV2 && fixedDrive && (Number(draft.value) < 0 || Number(draft.value) > 1)
    ? { field: 'value', error: '占空比须在 0 至 1 之间，例如 0.4 表示 40%。' }
    : parseParameters(component, draft, taskPeriod, wiringV2);
  if (!wiringV2 && resistanceDrive && parsed.error === null) {
    const error = resistanceError({ ...component, ...parsed.patch }, endTime);
    if (error) parsed = { error };
  }
  if (!wiringV2 && synchronous && parsed.error === null) {
    const error = controllerFrequencyIssue(Number(draft.switchFrequency));
    if (error) parsed = { field: 'switchFrequency', error };
  }
  const edited = keys.filter(key => draft[key] !== initial[key]);
  const dirty = edited.length > 0;
  const patch = parsed.error === null ? parameterChanges(initial, draft, parsed.patch) : {};
  const columns = temperatureColumns(component, !!wiringV2);
  const preview = parsed.error === null && parsed.patch.temperatureCurve && parsed.patch.temperatureC !== undefined
    ? temperaturePreview(columns, parsed.patch.temperatureCurve, parsed.patch.temperatureC) : [];
  const nextSumCount = component.type === 'Sum' && parsed.error === null
    ? Array.isArray(patch.signs)
      ? patch.signs.length
      : patch.weights && typeof patch.weights === 'object'
        ? Object.keys(patch.weights as Record<string, unknown>).length
        : undefined
    : undefined;
  const removedSumWires = nextSumCount !== undefined && nextSumCount < sumInputCount(component)
    ? (connections ?? []).flatMap((wire, index) => {
        const match = endpointId(wire.to) === component.id ? /^in([1-9]\d*)$/.exec(wire.to.portId) : null;
        return match && Number(match[1]) > nextSumCount
          ? [{ index, description: `${endpointId(wire.from)}.${wire.from.portId} → ${wire.to.portId}` }]
          : [];
      })
    : [];
  const canApply = !readOnly && Object.keys(patch).length > 0;
  return (
    <form className="parameter-form" data-testid="component-parameters" onSubmit={event => {
      event.preventDefault();
      if (!canApply) return;
      const nextPatch: Record<string, unknown> =
        !wiringV2 && component.type === 'Switch' && 'thresholdVoltage' in patch
          ? { ...patch, type: 'IGBT' }
          : { ...patch };
      if (nextSumCount !== undefined && component.ports?.length) {
        nextPatch.ports = component.ports.filter(p => {
          const match = /^in([1-9]\d*)$/.exec(p.portId);
          return !match || Number(match[1]) <= nextSumCount;
        });
      }
      const updateCmd = createUpdateComponentPropsCommand(component.id, nextPatch);
      onExecuteCommand(removedSumWires.length
        ? createBatchCommand('调整求和器输入端口', [
            ...removedSumWires.slice().reverse().map(({ index }) => createRemoveConnectionCommand(index)),
            updateCmd,
          ])
        : updateCmd);
    }}>
      {bound && <div className="parameter-note" data-testid="component-card-binding">
        L1 导通参数来自已绑定的模型卡 <code>{component.model}</code>。保留绑定期间不能叠加元件工程参数或温度表。
      </div>}
      {keys.length > 0 && <div className="parameter-fields">
        {keys.map(key => {
          if (key === 'modelLevel' || key === 'powerRole') {
            const model = key === 'modelLevel';
            return <label key={key} className="parameter-list">
              <span>{model ? 'L1 元件模型' : '功率统计用途'}</span>
              <select className="a3-input" data-parameter={key} disabled={readOnly} value={draft[key]}
                data-testid={model ? 'component-model-level' : 'resistor-power-role'}
                onChange={event => setDraft({ ...draft, [key]: event.target.value })}>
                {model ? <><option value="ideal">理想模型</option><option value="engineering">工程模型</option></>
                  : <><option value="load">输出负载</option><option value="loss">内部损耗</option></>}
              </select>
            </label>;
          }
          const [name, originalUnit] = caption(component.type, key);
          if (Object.hasOwn(wiringOptions, key) || key in modeOptions) {
            const choices = wiringOptions[key] ?? modeOptions[key as keyof typeof modeOptions];
            return <label key={key} className="parameter-list"><span>{name}</span>
              <select className="a3-input" data-parameter={key} data-testid={`control-${key}`} value={draft[key]} disabled={readOnly}
                onChange={event => setDraft({ ...draft, [key]: event.target.value })}>
                {Object.entries(choices).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
              </select>
            </label>;
          }
          const unit = resistanceDrive && ['value', 'initialValue', 'finalValue', 'amplitude', 'bias'].includes(key) ? 'Ω'
            : resistanceDrive && key === 'slope' ? 'Ω/s' : originalUnit;
          const list = listKeys.has(key) || modelField(key, draft);
          const invalid = parsed.error !== null && (parsed.field ? parsed.field === key : edited.includes(key));
          if (key === 'temperatureCurve') {
            return <div key={key} className="parameter-list">
              <label>
                <span>{name}<small>可选，2～64 行</small></span>
                <div className="parameter-note">温度（℃）{columns.map(column => {
                  const [label, u] = caption(component.type, column);
                  return <span key={column}>，{label}（{u}）</span>;
                })}</div>
                <textarea className="a3-input" rows={4} style={{ width: '100%', height: 'auto', resize: 'vertical' }}
                  data-testid="component-temperature-curve" data-parameter={key} disabled={readOnly}
                  aria-invalid={invalid} aria-describedby={invalid ? errorId : undefined}
                  placeholder={'25, 0.01\n100, 0.016'}
                  value={draft[key]} onChange={event => setDraft({ ...draft, [key]: event.target.value })} />
              </label>
              <div className="parameter-note">按升温顺序粘贴数据，用逗号或制表符分列。不使用的列填 -，末尾可省略。
                固定工作温度与表格一起填写或清空。表内按温度线性插值，覆盖同名常量，不外推，不计算自热或热反馈。</div>
              {preview.length > 0 && <div data-testid="component-temperature-preview" aria-live="polite">
                <strong>{draft.temperatureC} ℃ 下的参数</strong>
                {preview.map(({ column, value }) => {
                  const [label, u] = caption(component.type, column);
                  return <div key={column}>{label} {Number(value.toPrecision(7))} {u}</div>;
                })}
              </div>}
            </div>;
          }
          return (
            <label key={key} className={list ? 'parameter-list' : undefined}>
              <span>{name}{unit && <small>{unit}</small>}</span>
              <input type="text" className="a3-input" data-parameter={key} disabled={readOnly}
                placeholder={key === 'temperatureC' ? '可选，不低于 −273.15 ℃' :
                  key === 'leakageResistance' ? '留空表示无穷大' : key === 'initialState' ? '留空表示全零' :
                  key === 'prewarpRadS' ? '留空表示不预畸变' : undefined}
                data-testid={key === 'switchFrequency' ? 'simulation-switch-frequency' : key === 'gateVoltage' ? 'pwm-gate-voltage' : undefined}
                aria-invalid={invalid} aria-describedby={invalid ? errorId : undefined}
                value={draft[key]} onChange={event => {
                  const value = event.target.value;
                  const resetPhase = key === 'samplePeriod' && wiringV2 && continuousSource(component.type) && Number(value) === 0;
                  setDraft({ ...draft, [key]: value, ...(resetPhase && { samplePhase: '0' }) });
                }} />
            </label>
          );
        })}
      </div>}
      {!wiringV2 && fixedDrive && <div className="parameter-note">此常量直接控制 PWM 占空比，0.4 表示 40%。</div>}
      {resistanceDrive && <div className="parameter-note">整个仿真过程中的阻值必须大于 0 Ω。</div>}
      {!wiringV2 && dynamicDrive && <div className="parameter-note">PWM 按载波周期采样，占空比限幅到 0～1。0.4 表示 40%。</div>}
      {!wiringV2 && dynamicDrive && endTime !== undefined && Number(draft.stepTime) >= endTime &&
        <div className="sev-error">阶跃时刻不早于停止时间（{endTime} s），请提前阶跃或延长仿真时间。</div>}
      {component.type === 'PWM' && <div className="parameter-note">{wiringV2
        ? '输入为占空比，正负端之间输出本元件设置的高低电平。计数周期填 0 时不量化占空比。'
        : '输入为占空比。理想电压源正负端之间输出 0 V 或设定的高电平电压。'}</div>}
      {component.type === 'PWM' && component.triggerMode === 'wired' &&
        <div className="parameter-note">D 接占空比。EN 可留空，接入 0 时立即关断脉冲。</div>}
      {wiringV2 && ['PWM', 'ControlledVoltage', 'ControlledCurrent', 'VariableResistor'].includes(component.type) &&
        <div className="parameter-note">采样周期和相位仅在直接接入测量信号时生效。</div>}
      {wiringV2 && continuousSource(component.type) &&
        <div className="parameter-note">直连受控源时，采样周期填 0 或留空可连续求解。设为正数则按指定周期采样。</div>}
      {wiringV2 && component.type === 'ADC' &&
        <div className="parameter-note">上端接采样触发，下端输出转换完成事件。量化位数填 0 时保留原始采样值。</div>}
      {wiringV2 && component.type === 'ISR' &&
        <div className="parameter-note">上端接转换完成事件，写回延迟从中断触发时刻开始计算。</div>}
      {!wiringV2 && sharedGateVoltage && <div className="parameter-note">此电路的各路 PWM 共用高电平电压，修改后将一起更新。</div>}
      {!wiringV2 && synchronous && <div className="parameter-note">此 PWM 与控制器同步，开关周期须为 100 ns 的整数倍。</div>}
      {initial.modelLevel === 'engineering' && !engineering &&
        <div className="parameter-note">应用理想模型后将清除工程参数，可通过撤销恢复。</div>}
      {engineering && component.type === 'L' && <div className="parameter-note">直流内阻与电感串联。50 mΩ 请填 0.05。</div>}
      {engineering && component.type === 'C' && <div className="parameter-note">10 nH 请填 1e-8。漏电阻留空表示不计漏电。</div>}
      {engineering && component.type === 'Voltage' && <div className="parameter-note">电源内阻与理想电压源串联。</div>}
      {engineering && ['MOSFET', 'Mosfet'].includes(component.type) && <div className="parameter-note">
        沟道和体二极管分别设置电阻。体二极管电阻默认 0 Ω，不沿用沟道电阻。
      </div>}
      {'thresholdVoltage' in draft && <div className="parameter-note">{['MOSFET', 'Mosfet'].includes(component.type)
        ? '按栅极 G 相对源极 S 的电压与阈值判断导通状态。'
        : '按栅极 G 相对发射极 E 的电压与阈值判断导通状态。'}{engineering && component.type === 'IGBT' && '导通压降等于饱和压降加上电流与导通电阻的乘积。'}{!wiringV2 && component.type === 'Switch' && '修改阈值后按 IGBT 保存。'}</div>}
      {('num' in draft || 'den' in draft || 'numerator' in draft) && <div className="parameter-note">按降幂排列，系数之间用逗号分隔。</div>}
      {draft.domain && <div className="parameter-note">初值用 JSON 向量填写，例如 [0, 0]。{component.type === 'StateSpace' &&
        'a 为方阵，例如 [[0,1],[-2,-3]]。b 和 c 为向量，例如 [0,1]。'}</div>}
      {'signs' in draft && <div className="parameter-note">按输入顺序填写至少两个符号：1（相加）或 -1（相减），如 1, -1, 1, -1 或 +-+-，端口数量自动匹配。</div>}
      {'weights' in draft && <div className="parameter-note">按输入顺序填写至少两个权重（用逗号分隔），端口数量自动匹配。</div>}
      {!!removedSumWires.length && <div role="alert" className="sev-error" data-testid="sum-removed-wires">将断开以下接线，可一次撤销
        {removedSumWires.map(item => <div key={item.index}>{item.description}</div>)}</div>}
      {parsed.error !== null && <div id={errorId} data-testid="parameters-error" role="alert">{parsed.error}</div>}
      {source && parsed.error === null && <SignalPreview source={{ ...component, ...parsed.patch }} />}
      {keys.length > 0 && <div className="parameter-actions">
        <span className="parameter-note">{readOnly ? '只读' : canApply ? '修改尚未应用' : '支持科学计数法'}</span>
        <button className="btn" type="button" data-testid="parameters-reset" disabled={readOnly || !dirty}
          onClick={() => setDraft(initial)}>还原</button>
        <button className="btn btn-primary" type="submit" data-testid="parameters-apply" disabled={!canApply}>
          {removedSumWires.length ? '确认断开并应用' : '应用'}
        </button>
      </div>}
    </form>
  );
}
