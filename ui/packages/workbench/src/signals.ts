import { isPwmTerminal, isLocalSignalBlock, isNumericSource, isScopeInput, sumInputCount, type ComponentDecl, type ConnectionEndpoint, type SchematicDocument } from '@ddea/canvas';
import type { SignalSeries, WaveformDataset } from '@ddea/scope';

export const defaultPwmFrequency = 100;
export const defaultGateVoltage = 15;
export const defaultThresholdVoltage = 5;
const periodic = { amplitude: 1, frequency: 2, phase: 0, bias: 0 };
const traceColors = ['#38bdf8', '#4ade80', '#facc15', '#f472b6', '#a78bfa', '#fb923c', '#2dd4bf', '#ef9b9b'];
const defaults: Record<string, Record<string, number>> = {
  Constant: { value: 1 },
  Step: { stepTime: 0.2, initialValue: 0, finalValue: 1 },
  Ramp: { startTime: 0, initialValue: 0, slope: 1 },
  SineWave: periodic,
  PulseGenerator: { amplitude: 1, period: 0.5, pulseWidth: 50, phaseDelay: 0 },
  TriangleWave: periodic,
  Sawtooth: periodic,
  Clock: {},
};

export const isSignalSource = (type: string): boolean => isNumericSource(type);

export function signalDefaults(type: string): Record<string, number> {
  if (type === 'PWM') return { switchFrequency: defaultPwmFrequency, gateVoltage: defaultGateVoltage };
  return isSignalSource(type) ? { ...defaults[type] } : {};
}

export function isLocalSignalDiagram(doc: SchematicDocument): boolean {
  if (doc.controlLinks !== undefined) return false;
  if (doc.experiment || doc.experimentRoot || doc.instances?.length || doc.ports?.length) return false;
  const components = doc.components ?? [];
  return doc.kind === 'control'
    ? !components.length || components.some(c => isLocalSignalBlock(c.type))
    : components.length > 0 && components.every(c => isLocalSignalBlock(c.type));
}

export function endpointId(endpoint: ConnectionEndpoint): string {
  return endpoint.componentId || endpoint.instanceId;
}

function outputPort(type: string, port: string): boolean {
  return type !== 'Scope' && (port === 'out' || (type === 'PWM' && port === 'gate'));
}

/** 记录层按源去重；查看单台时每个已接端口保留自己的位置。 */
export function measuredOutputs(
  doc: SchematicDocument, scopeId?: string, nativeSignal?: (endpoint: ConnectionEndpoint) => string | undefined,
): string[] {
  const components = new Map(doc.components?.map(c => [c.id, c]));
  const scopes = new Map<string, Map<string, string>>();
  for (const c of components.values()) {
    if (c.type === 'Scope' && (scopeId === undefined || c.id === scopeId)) scopes.set(c.id, new Map());
  }
  if (!scopes.size) {
    if (scopeId !== undefined) throw new Error(`找不到示波器 ${scopeId}。`);
    return [];
  }
  for (const wire of doc.connections ?? []) {
    if (!wire?.from || !wire.to) throw new Error('接线缺少源端口或目标端口。');
    const source = endpointId(wire.from), target = endpointId(wire.to);
    if (scopes.has(source)) throw new Error(`示波器 ${source} 只有输入端口，不能作为信号源。`);
    const inputs = scopes.get(target);
    if (!inputs) continue;
    const port = wire.to.portId;
    if (!isScopeInput(components.get(target), port)) throw new Error(`示波器 ${target} 的输入端口 ${port} 无效。`);
    if (inputs.has(port)) throw new Error(`示波器 ${target}.${port} 存在多个驱动。`);
    const component = components.get(source);
    const id = nativeSignal?.(wire.from) ?? (component && (doc.kind === 'control' || isLocalSignalBlock(component.type)) && outputPort(component.type, wire.from.portId)
      ? `${source}.out` : undefined);
    if (!id) throw new Error(`示波器 ${target}.${port} 不支持测量 ${source}.${wire.from.portId}，请选择可测信号。`);
    inputs.set(port, id);
  }
  const ids: string[] = [];
  for (const inputs of scopes.values()) {
    const ordered = [...inputs.keys()].sort((a, b) => Number(a.slice(2)) - Number(b.slice(2)));
    ids.push(...ordered.map(port => inputs.get(port)!));
  }
  if (scopeId !== undefined) return ids;
  return [...new Set(ids)];
}

function finite(value: unknown, field: string): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) throw new Error(`${field}必须为有限数值。`);
  return value;
}

function parameters(component: ComponentDecl): Record<string, number> {
  const p = signalDefaults(component.type);
  for (const key of Object.keys(p)) {
    if (component[key] !== undefined) p[key] = finite(component[key], `${component.id} 的参数 ${key} `);
  }
  if (p.stepTime < 0 || p.startTime < 0 || p.phaseDelay < 0) {
    throw new Error(`${component.id} 的阶跃时间、起始时间或延迟时间不能为负。`);
  }
  if (p.frequency <= 0) throw new Error(`${component.id} 的频率必须大于 0 Hz。`);
  if (p.switchFrequency <= 0) throw new Error(`${component.id} 的开关频率必须大于 0 Hz。`);
  if (p.gateVoltage < 0) throw new Error(`${component.id} 的高电平电压不能小于 0 V。`);
  if (p.period <= 0) throw new Error(`${component.id} 的周期必须大于 0 s。`);
  if (p.pulseWidth < 0 || p.pulseWidth > 100) throw new Error(`${component.id} 的脉宽必须在 0% 至 100% 之间。`);
  return p;
}

export function validateSignal(component: ComponentDecl): string | null {
  try {
    parameters(component);
    return null;
  } catch (error) {
    return error instanceof Error ? error.message : '信号源参数无效。';
  }
}

/** 数值信号源进入求解模型时只复制已注册参数，不夹带布局或任意字段。 */
export function freezeSource(component: ComponentDecl): ComponentDecl {
  if (!isSignalSource(component.type)) throw new Error(`${component.id} 不是可求值的数值信号源。`);
  return { id: component.id, type: component.type, ...parameters(component) };
}

// 整数拍和脉冲边沿可能因十进制时间相除而偏离几个浮点末位。
function snapInteger(x: number, scale = Math.abs(x)): number {
  const nearest = Math.round(x);
  return Math.abs(x - nearest) <= 4 * Number.EPSILON * Math.max(1, scale) ? nearest : x;
}

function sourceSampler(component: ComponentDecl): (t: number) => number {
  const p = parameters(component);
  const phase = (t: number) => {
    const cycles = snapInteger(t * p.frequency + p.phase / (2 * Math.PI));
    return cycles - Math.floor(cycles);
  };
  switch (component.type) {
    case 'Clock': return t => t;
    case 'Constant': return () => p.value;
    case 'Step': return t => t >= p.stepTime || snapInteger(t / p.stepTime) === 1 ? p.finalValue : p.initialValue;
    case 'Ramp': return t => p.initialValue + p.slope * Math.max(0, t - p.startTime);
    case 'SineWave': return t => p.bias + p.amplitude * Math.sin(2 * Math.PI * phase(t));
    case 'TriangleWave': return t => p.bias + p.amplitude * (1 - 4 * Math.abs(phase(t) - 0.5));
    case 'Sawtooth': return t => p.bias + p.amplitude * (2 * phase(t) - 1);
    case 'PulseGenerator': return t => {
      if (p.pulseWidth === 0 || (t < p.phaseDelay && snapInteger(t / p.phaseDelay) !== 1)) return 0;
      if (p.pulseWidth === 100) return p.amplitude;
      const cycles = (t - p.phaseDelay) / p.period;
      // 延迟远大于周期时，相减的舍入误差取决于绝对时间而不是已过周期数。
      const scale = t / p.period;
      if (!Number.isFinite(scale)) throw new Error(`${component.id} 的周期过小，无法计算脉冲。`);
      const start = Math.floor(snapInteger(cycles, scale));
      return Math.floor(snapInteger(cycles - p.pulseWidth / 100, scale)) < start ? p.amplitude : 0;
    };
    default: throw new Error(`${component.id}（${component.type}）不是支持的信号源。`);
  }
}

export function sampleSignal(component: ComponentDecl, timeS: number): number {
  if (!Number.isFinite(timeS) || timeS < 0) throw new Error('采样时间必须为非负有限秒数。');
  return finite(sourceSampler(component)(timeS), `${component.id} 的输出`);
}

interface Block {
  component: ComponentDecl;
  ports: string[];
  inputs: Block[];
  series: SignalSeries;
  values: [number, number];
  sample: (timeS: number, index: number) => number;
}

function compile(component: ComponentDecl, inputs: Block[], stepS: number): Block['sample'] {
  const { id, type } = component;
  const param = (key: string, fallback: number) =>
    component[key] === undefined ? fallback : finite(component[key], `${id} 的参数 ${key} `);
  // 数值块只读本拍或上一拍。未接示波器的中间信号不需要保留完整数组。
  const input = (index: number, port = 0) => inputs[port].values[index & 1];
  switch (type) {
    case 'PWM': {
      const { switchFrequency, gateVoltage } = parameters(component);
      if (stepS * switchFrequency > 0.5) throw new Error(`${id} 的 PWM 每周期至少需要两个采样点，请减小步长或降低开关频率。`);
      let lastCycle = -1, duty = 0;
      return (time, i) => {
        const cycles = time * switchFrequency;
        const cycle = Math.floor(snapInteger(cycles));
        if (cycle !== lastCycle) {
          // 连续数值源在周期起点直接求值，离散控制图使用该时刻最近一拍的保持值。
          const start = cycle / switchFrequency;
          const index = stepS ? Math.min(i, Math.floor(snapInteger(start / stepS))) : 0;
          duty = isSignalSource(inputs[0].component.type) ? inputs[0].sample(start, index) : input(index);
          if (!Number.isFinite(duty)) throw new Error(`${id} 在 ${start} s 的占空比不是有限数值。`);
          lastCycle = cycle;
        }
        if (duty <= 0) return 0;
        if (duty >= 1) return gateVoltage;
        return Math.floor(snapInteger(cycles - duty, cycles)) < cycle ? gateVoltage : 0;
      };
    }
    case 'Gain': {
      const gain = param('gain', 1);
      return (_, i) => gain * input(i);
    }
    case 'Sum': {
      const bias = param('bias', 0);
      const { weights, signs } = component;
      if (weights !== undefined && (!weights || typeof weights !== 'object' || Array.isArray(weights))) {
        throw new Error(`${id} 的权重须按输入端口指定。`);
      }
      if (signs !== undefined && !Array.isArray(signs)) throw new Error(`${id} 的求和符号须为数值数组。`);
      const count = sumInputCount(component);
      const gains = Array.from({ length: count }, (_, idx) => {
        const port = `in${idx + 1}`;
        const explicit = (weights as Record<string, unknown> | undefined)?.[port];
        const value = explicit === undefined ? signs?.[idx] : explicit;
        return value === undefined ? 1 : finite(value, `${id}.${port} 的权重`);
      });
      return (_, i) => gains.reduce((acc, gain, idx) => acc + gain * input(i, idx), bias);
    }
    case 'UnitDelay': {
      const initial = component.initialValue === undefined ? param('initial', 0) : param('initialValue', 0);
      return (_, i) => i === 0 ? initial : input(i - 1);
    }
    case 'Saturation': {
      const lower = param('lowerLimit', -1);
      const upper = param('upperLimit', 1);
      if (lower > upper) throw new Error(`${id} 的下限不能大于上限。`);
      return (_, i) => Math.max(lower, Math.min(upper, input(i)));
    }
    default:
      if (isSignalSource(type)) return sourceSampler(component);
      throw new Error(`本地信号仿真不支持 ${id}（${type}）。请新建控制图，使用信号源和受支持的控制块。`);
  }
}

function plan(doc: SchematicDocument, stepS: number): { blocks: Block[]; order: Block[] } {
  if ((doc.kind === 'circuit' && !isLocalSignalDiagram(doc)) || doc.experiment || doc.experimentRoot ||
      doc.instances?.length || doc.ports?.length || (doc.clocks?.length ?? 0) > 1) {
    throw new Error('本地信号仿真不支持电气元件、工程实验、子工程、工程端口或多时钟。请新建控制图后添加信号源。');
  }
  const clock = doc.clocks?.[0];
  if (clock && (!clock.clockId || !Number.isFinite(clock.period) || clock.period <= 0 || (clock.phase ?? 0) !== 0)) {
    throw new Error('本地信号仿真需要有效的单一时钟，周期必须为正且相位应为零。');
  }
  const byId = new Map<string, Block>();
  const scopes = new Set<string>();
  for (const component of doc.components ?? []) {
    const { id, type } = component;
    if (!id || id === 'self' || byId.has(id) || scopes.has(id)) throw new Error(`元件标识「${id}」无效或重复。`);
    if (type === 'Scope') {
      scopes.add(id);
      continue;
    }
    if (component.ports?.length || component.inputClockId || component.outputClockId ||
        (component.clockId && component.clockId !== (clock?.clockId ?? 'sample'))) {
      throw new Error(`本地信号仿真不支持 ${id} 的自定义端口或时钟。`);
    }
    const inputs: Block[] = [];
    const ports = isSignalSource(type)
      ? []
      : type === 'Sum'
        ? Array.from({ length: sumInputCount(component) }, (_, idx) => `in${idx + 1}`)
        : ['in'];
    const series: SignalSeries = {
      color: traceColors[byId.size % traceColors.length],
      descriptor: {
        id: `${id}.out`, name: id,
        quantity: type === 'PWM' ? 'voltage' : type === 'Clock' ? 'time' : 'dimensionless',
        unit: type === 'PWM' ? 'V' : type === 'Clock' ? 's' : '1',
        kind: ['Step', 'PulseGenerator', 'Constant', 'UnitDelay', 'PWM'].includes(type) ? 'discrete' : 'analog',
      },
      samples: [],
    };
    byId.set(id, { component, inputs, ports, series, values: [0, 0], sample: compile(component, inputs, stepS) });
  }
  for (const connection of doc.connections ?? []) {
    if (!connection?.from || !connection.to) throw new Error('接线缺少源端口或目标端口。');
    const { from, to } = connection;
    if (scopes.has(endpointId(to))) continue;
    const source = byId.get(endpointId(from));
    const target = byId.get(endpointId(to));
    if (!source || !target) throw new Error('接线引用了不存在的元件。');
    if (isPwmTerminal(source.component.type, from.portId) || (source.component.type === 'PWM' && from.portId === 'gate')) {
      throw new Error('PWM 的电气输出不能接入数值输入，请接电气端子或示波器。');
    }
    const port = target.component.type === 'PWM' && to.portId === 'duty' ? 0 : target.ports.indexOf(to.portId);
    if (!outputPort(source.component.type, from.portId) || port < 0) {
      throw new Error(`接线端口无效：${source.component.id}.${from.portId} → ${target.component.id}.${to.portId}。`);
    }
    if (target.inputs[port]) throw new Error(`${target.component.id}.${to.portId} 存在多个驱动。`);
    target.inputs[port] = source;
  }

  const blocks = [...byId.values()];
  const order: Block[] = [];
  const visiting = new Set<Block>();
  const done = new Set<Block>();
  function visit(block: Block): void {
    if (done.has(block)) return;
    const { component, inputs, ports, series } = block;
    if (visiting.has(block)) throw new Error(`${component.id} 存在代数环，请插入单位延迟。`);
    visiting.add(block);
    for (const [i, port] of ports.entries()) {
      if (!inputs[i]) throw new Error(`${component.id}.${port} 未连接，请连接输入信号。`);
      // 延迟块只读上一拍记录，同一拍内的反馈不形成直接依赖。
      if (component.type !== 'UnitDelay') visit(inputs[i]);
    }
    if (inputs.length && inputs.every(input => input.series.descriptor.kind === 'discrete')) {
      series.descriptor.kind = 'discrete';
    }
    visiting.delete(block);
    done.add(block);
    order.push(block);
  }
  blocks.forEach(visit);
  return { blocks, order };
}

const maxSteps = 100000, maxSamples = 500000;

function* sampleBatches(doc: SchematicDocument, stopTimeS: number, stepS: number, batchSize: number): Generator<SignalSeries[]> {
  const count = doc.components?.length ?? 0;
  if (!count) throw new Error('图中没有元件，请先添加信号源。');
  if (count > 128 || (doc.connections?.length ?? 0) > 256) {
    throw new Error('本地信号仿真最多支持 128 个元件和 256 条接线。');
  }
  const steps = stopTimeS === 0 ? 0 : snapInteger(stopTimeS / stepS);
  const last = Math.floor(steps);
  const measured = measuredOutputs(doc);
  const scoped = doc.components?.some(c => c.type === 'Scope');
  if (scoped && !measured.length) throw new Error('示波器未接入信号，请将线路接至输入端口。');
  const outputs = scoped ? measured.length : count;
  if (last > maxSteps || (last + 1) * outputs > maxSamples) {
    throw new Error('每路最多 100001 个采样点，总计最多 500000 点。请增大步长或缩短停止时间。');
  }
  const { blocks, order } = plan(doc, stepS);
  const series = new Map(blocks.map(block => [block.series.descriptor.id, block.series]));
  const selected = measured.length ? measured.map(id => series.get(id)!) : [...series.values()];
  const recorded = new Set(selected);
  for (let i = 0; i <= last; i++) {
    const time = i === steps ? stopTimeS : i * stepS;
    for (const block of order) {
      const value = block.sample(time, i);
      if (!Number.isFinite(value)) throw new Error(`${block.component.id} 在 ${time} s 的输出不是有限数值。`);
      block.values[i & 1] = value;
      if (recorded.has(block.series)) block.series.samples.push({ time, value, side: 'continuous' });
    }
    if (i === last || (i + 1) % batchSize === 0) yield selected;
  }
}

function sampleGraph(doc: SchematicDocument, stopTimeS: number, stepS: number): SignalSeries[] {
  return sampleBatches(doc, stopTimeS, stepS, Infinity).next().value;
}

/** 原生运行的独立仪器与原生记录同起止。零时刻暂停时只算初值，不预采下一拍。 */
export function sampleInstrumentGraph(doc: SchematicDocument, stopTimeS: number): SignalSeries[] {
  if (!Number.isFinite(stopTimeS) || stopTimeS < 0) throw new Error('仪器采样的停止时间须为非负有限秒数。');
  if (stopTimeS === 0) return sampleGraph(doc, 0, 0);
  const components = doc.components ?? [];
  let highest = 0;
  for (const c of components) {
    const p = parameters(c);
    highest = Math.max(highest, p.switchFrequency ?? p.frequency ?? (p.period ? 1 / p.period : 0));
  }
  // 默认至少千等分，每周期争取 20 点，并服从本地求解器的采样预算。
  const budget = Math.min(maxSteps, Math.floor(maxSamples / components.length) - 1);
  const steps = Math.min(budget, Math.max(1000, Math.ceil(stopTimeS * highest * 20)));
  if (stopTimeS * highest > steps / 2) throw new Error('仪器采样点不足，请缩短停止时间或降低本地信号频率。');
  return sampleGraph(doc, stopTimeS, stopTimeS / steps);
}

/** 本地单速率采样，步长即一拍，不调用原生求解器，也不修改工程时钟。 */
export function simulateSignals(doc: SchematicDocument, stopTimeS = 1, stepS = 0.001): WaveformDataset {
  return previewSignalBatches(doc, stopTimeS, stepS, Infinity).next().value;
}

/** 各批沿用同一组求解状态和只追加的样本数组。调度由工作台负责。 */
export function* previewSignalBatches(doc: SchematicDocument, stopTimeS: number, stepS: number, batchSize = 4096): Generator<WaveformDataset> {
  if (!Number.isFinite(stopTimeS) || !Number.isFinite(stepS) || stepS <= 0 || stopTimeS < stepS) {
    throw new Error('停止时间和步长须为正有限秒数，且步长不能超过停止时间。');
  }
  for (const signals of sampleBatches(doc, stopTimeS, stepS, batchSize)) yield {
    schemaVersion: '1.0', fixtureId: 'local-control', timescale: { timeUnit: 's', tickSeconds: stepS },
    signals: signals.map(s => ({ ...s })), events: [],
  };
}
