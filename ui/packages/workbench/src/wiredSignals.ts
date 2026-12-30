import {
  MAX_SUM_INPUTS, electricalField, isScopeInput, isWiredSignalBlock, powerTarget, solvedOutputs, sumInputCount,
  type ComponentDecl, type ConnectionDecl, type ConnectionEndpoint, type SchematicDocument,
} from '@ddea/canvas';
import { endpointId, freezeSource, isSignalSource } from './signals.js';
import { voltagePair, type VoltagePair } from './voltageProbe.js';
import { voltageId, type CircuitControl, type CircuitDrive } from './circuitExperiment.js';

type Branch = [id: string, sign: number, ...nodes: string[]];
type WiredControl = Pick<CircuitControl, 'id' | 'type' | 'inputs'> &
  Partial<Pick<CircuitControl, 'period' | 'phase'>> & Record<string, unknown>;
type Signal = {
  channel: string;
  block?: string;
  unit?: string;
  voltage?: VoltagePair;
  current?: string;
  branch?: Branch;
};
const output = (block: string, unit?: string): Signal => ({ block, unit, channel: 'Y' + JSON.stringify([block]) });
const voltage = (pair: VoltagePair): Signal => ({ channel: voltageId(pair), voltage: pair, unit: 'V' });
const current = (id: string): Signal => ({ channel: 'I' + JSON.stringify([id]), current: id, unit: 'A' });
const path = (pin: ConnectionEndpoint) => endpointId(pin) + '.' + pin.portId;
const portKey = (id: string, port: string) => JSON.stringify([id, port]);

function parameter(c: ComponentDecl, key: string, fallback: number): number {
  const value = c[key] === undefined ? fallback : c[key];
  if (typeof value !== 'number' || !Number.isFinite(value)) throw new Error(`元件 ${c.id} 的参数 ${key} 必须为有限数值。`);
  return value;
}

function meterSign(c: ComponentDecl) {
  const sign = parameter(c, 'sign', 1);
  if (sign !== 1 && sign !== -1) throw new Error(`仪表 ${c.id} 的方向必须为正向或反向。`);
  return sign;
}

/** 记录、反馈和整机分析共用同一条来源解析路径。电压和电流均来自物理端子时，交由积分器按接受子步测量。 */
function meterSignal(doc: SchematicDocument, c: ComponentDecl): Signal {
  const sign = meterSign(c);
  const unit = c.type === 'PowerMeter' ? 'W' : 'J';
  const source = (pin: string) => doc.connections?.find(w => endpointId(w.to) === c.id && w.to.portId === pin)?.from;
  let branch: Branch | undefined;
  if (unit === 'W') {
    const v = source('voltage'), i = source('current');
    if (!v || !i) throw new Error(`功率表 ${c.id}.${v ? 'current' : 'voltage'} 缺少输入信号。`);
    const pair = physicalSignal(doc, v)?.voltage;
    const id = physicalSignal(doc, i)?.current;
    if (pair && id) {
      const target = doc.components?.find(p => p.id === id);
      if (target && powerTarget(target) && pair.p === target.p && pair.n === target.n) branch = [id, sign];
      else if (target && powerTarget(target) && pair.n === target.p && pair.p === target.n) branch = [id, -sign];
      else branch = [id, sign, pair.p, pair.n];
    }
  } else {
    const power = source('power');
    if (!power) throw new Error(`能量表 ${c.id}.power 缺少输入信号。`);
    const meter = doc.components?.find(p => p.id === endpointId(power) && p.type === 'PowerMeter');
    const raw = meter && power.portId === 'out' && meterSignal(doc, meter).branch;
    if (raw) branch = [raw[0], sign * raw[1], ...raw.slice(2) as string[]];
  }
  return branch ? { channel: unit + JSON.stringify(branch), unit, branch } : output(c.id, unit);
}

function physicalSignal(doc: SchematicDocument, ep: ConnectionEndpoint): Signal | undefined {
  const id = endpointId(ep), pin = ep.portId;
  const c = doc.components?.find(p => p.id === id);
  if (!c) return;
  if (c.type === 'MeasurementProbe' && pin === 'out') return voltage(voltagePair(doc, id));
  if (c.type === 'Ammeter' && pin === 'out') return current(id);
  if (!solvedOutputs(c).some(p => p.portId === pin)) return;
  if (pin === 'current') return current(id);
  if (pin === 'voltage' && c.p && c.n) return voltage({ p: c.p, n: c.n });
  if (pin === 'gateState') return { channel: 'G' + JSON.stringify([id]), unit: '1' };
  if (pin === 'appliedDuty') return { channel: 'D' + JSON.stringify([id]), unit: '1' };
  if (pin === 'commandDuty') return output(id, '1');
}

/** 上一级看见的端口方向与子图内相反。本层只保存边界引用，实例路径由原生展平阶段解析。 */
function boundaryPort(doc: SchematicDocument, ep: ConnectionEndpoint, receiving: boolean) {
  const id = endpointId(ep);
  const ports = id === 'self' ? doc.ports : doc.instances?.find(i => i.instanceId === id)?.ports ?? doc.view?.instancePorts?.[id];
  const port = ports?.find(p => p.portId === ep.portId);
  if (port?.kind !== 'signal') return;
  const direction = receiving === (id === 'self') ? 'output' : 'input';
  if (port.direction !== direction || port.dtype !== 'double' || port.width !== 1) {
    throw new Error(`端口 ${path(ep)} 需要方向正确的单通道数值信号。`);
  }
  return port;
}

function resolveOutput(doc: SchematicDocument, ep: ConnectionEndpoint): Signal | undefined {
  const c = doc.components?.find(p => p.id === endpointId(ep));
  if (!c) {
    const port = boundaryPort(doc, ep, false);
    return port && { channel: 'B' + portKey(endpointId(ep), ep.portId), unit: port.unit };
  }
  if (ep.portId === 'out') {
    if (c.type === 'PowerMeter' || c.type === 'EnergyMeter') return meterSignal(doc, c);
    if (isWiredSignalBlock(c.type) && !['Scope', 'PWM', 'ClockSource'].includes(c.type)) return output(c.id);
  }
  return physicalSignal(doc, ep);
}

export function wiredSignalId(diagram: SchematicDocument, endpoint: ConnectionEndpoint): string | undefined {
  return resolveOutput(diagram, endpoint)?.channel;
}

/** 未指定单位的数值源由全部消费者共同约束。求和、保持与限幅不改变单位，显式增益或控制器可换算。 */
class Units {
  private readonly parent = new Map<string, string>();
  private readonly units = new Map<string, string>();

  private root(key: string): string {
    const parent = this.parent.get(key);
    if (parent === undefined) return key;
    const found = this.root(parent);
    this.parent.set(key, found);
    return found;
  }

  set(signal: Signal, unit: unknown, at: string) {
    if (unit === undefined || unit === '') return;
    if (typeof unit !== 'string' || !['1', 's', 'V', 'A', 'Ω', 'W', 'J'].includes(unit)) {
      throw new Error(`${at} 的信号单位无效。`);
    }
    const key = this.root(signal.channel), previous = this.units.get(key);
    if (previous && previous !== unit) {
      throw new Error(`${at} 信号单位冲突（${previous} 与 ${unit}），请使用增益块并指定输出单位。`);
    }
    this.units.set(key, unit);
  }

  join(a: Signal, b: Signal, at: string) {
    const left = this.root(a.channel), right = this.root(b.channel);
    if (left === right) return;
    this.set(a, this.units.get(right), at);
    this.parent.set(right, left);
  }

  get(id: string) {
    return this.units.get(this.root(output(id).channel)) ?? '1';
  }
}

function clock(c: ComponentDecl) {
  const period = parameter(c, 'samplePeriod', 1e-5), phase = parameter(c, 'samplePhase', 0);
  if (!(period > 0 && phase >= 0 && phase < period)) throw new Error(`元件 ${c.id} 的采样周期须为正数，相位须在一个周期内。`);
  return { period, phase };
}

/** 输入为已解析端子和标签的完整原理图。返回仅含物理网表、实例连接和由信号线生成的求解任务的副本。 */
export function compileWiredSignals(diagram: SchematicDocument): SchematicDocument {
  const parts = new Map<string, ComponentDecl>();
  for (const c of diagram.components ?? []) {
    if (!c.id?.trim() || parts.has(c.id)) throw new Error(`元件标识「${c.id}」无效或重复。`);
    parts.set(c.id, c);
  }
  const components: ComponentDecl[] = [], connections: ConnectionDecl[] = [];
  const controls = new Map<string, WiredControl>();
  const drives: (CircuitDrive & { tickPeriod?: number; enable?: string })[] = [];
  const triggeredBy = new Map<string, string>();
  const signalBindings: { instanceId: string; portId: string; source: string; unit: string }[] = [];
  const pairs = new Map<string, VoltagePair>();
  const wires = new Map<string, ConnectionDecl>();
  const units = new Units();
  const required = new Set<string>();
  const consumed = new Set<string>();

  for (const w of diagram.connections ?? []) {
    const a = parts.get(endpointId(w.from)), b = parts.get(endpointId(w.to));
    const boundary = !a && boundaryPort(diagram, w.from, false) || !b && boundaryPort(diagram, w.to, true);
    if ((!a || !b) && !boundary) {
      connections.push(w);
      continue;
    }
    if (electricalField(a, w.from.portId) && electricalField(b, w.to.portId)) continue;
    if (b?.type === 'MeasurementProbe' && ['p', 'n'].includes(w.to.portId)) continue;
    const key = portKey(endpointId(w.to), w.to.portId);
    if (wires.has(key)) throw new Error(`${path(w.to)} 存在多个信号驱动，请仅保留一个来源。`);
    wires.set(key, w);
  }

  function input(c: Pick<ComponentDecl, 'id'>, pin: string, expected?: string): Signal {
    const key = portKey(c.id, pin);
    let wire = wires.get(key);
    if (!wire) throw new Error(`${c.id}.${pin} 缺少输入信号，请完成接线。`);
    consumed.add(key);
    // 调制器指令端的控制依赖回溯到实际输入。示波器仍读取调制器自己的指令通道。
    const visited = new Set<string>();
    while (wire.from.portId === 'commandDuty' && parts.get(endpointId(wire.from))?.type === 'PWM') {
      const id = endpointId(wire.from);
      if (visited.has(id)) throw new Error(`PWM 指令接线形成直通环，涉及 ${id}.in。`);
      visited.add(id);
      wire = wires.get(portKey(id, 'in'));
      if (!wire) throw new Error(`${id}.in 缺少输入信号，请完成接线。`);
    }
    const s = resolveOutput(diagram, wire.from);
    if (!s) throw new Error(`${path(wire.from)} 不能作为 ${c.id}.${pin} 的信号来源。`);
    units.set(s, s.unit, path(wire.from));
    units.set(s, expected, c.id + '.' + pin);
    if (s.voltage) pairs.set(s.channel, s.voltage);
    return s;
  }

  function add(c: ComponentDecl, type: string, inputs: Signal[], params: Record<string, unknown> = {}) {
    controls.set(c.id, { id: c.id, type, ...clock(c), inputs: inputs.map(s => s.block ?? s.channel), ...params });
  }

  // 受控源、负载与 PWM 统一引用控制输出。物理反馈直接作为激励时，显式生成按接收端时钟采样的保持任务。
  function actuator(c: ComponentDecl, pin: string, unit: string) {
    const source = input(c, pin, unit);
    const id = source.block ?? '__sample_' + (pin === 'enable' ? 'enable_' : '') + c.id;
    if (!source.block) {
      if (parts.has(id)) throw new Error(`元件 ${id} 与采样任务重名。`);
      add({ ...c, id }, 'ZOH', [source]);
      units.set(output(id), unit, c.id + '.' + pin);
    }
    required.add(id);
    return id;
  }

  // ADC 的就绪边沿由时钟、采样窗和转换时间唯一决定。中断按接入的触发端锁存输入。
  function trigger(c: ComponentDecl): { period: number; phase: number } {
    const key = portKey(c.id, 'trig');
    const ep = wires.get(key)?.from;
    if (!ep) throw new Error(`${c.id}.trig 缺少触发信号。`);
    consumed.add(key);
    const source = parts.get(endpointId(ep));
    if (source?.type === 'ClockSource' && ep.portId === 'trig') return clock(source);
    if (c.type === 'ISR' && source?.type === 'ADC' && ep.portId === 'ready') {
      const { period, phase } = trigger(source);
      triggeredBy.set(c.id, source.id);
      return { period, phase: phase + parameter(source, 'windowTime', 1e-7) + parameter(source, 'conversionTime', 2e-7) };
    }
    throw new Error(`${c.id}.trig 不能由 ${path(ep)} 触发，请连接触发时钟${c.type === 'ISR' ? '或 ADC 就绪端' : ''}。`);
  }

  function analysis(c: ComponentDecl) {
    for (const pin of ['input', 'load', 'loss']) {
      if (pin === 'loss' && !wires.has(portKey(c.id, pin))) continue;
      const source = input(c, pin, 'W');
      if (!source.block) continue;
      const id = '__energy_' + source.block;
      if (parts.has(id)) throw new Error(`元件 ${id} 与整机分析积分任务重名。`);
      if (!controls.has(id)) {
        add({ id, type: 'Integrator' }, 'Integrator', [source]);
        units.set(output(id), 'J', c.id + '.' + pin);
      }
      required.add(id);
    }
  }

  for (const c of parts.values()) {
    const { id, type } = c;
    const out = output(id);
    const param = (key: string, fallback: number) => parameter(c, key, fallback);
    if (isSignalSource(type)) {
      const source = freezeSource(c);
      units.set(out, type === 'Clock' ? 's' : c.unit, id + '.out');
      if (['Ramp', 'SineWave', 'TriangleWave', 'Clock'].includes(type) && param('samplePeriod', 0) === 0) {
        if (param('samplePhase', 0) !== 0) throw new Error(`连续源 ${id} 不能设置采样相位。`);
        controls.set(id, { id, type: 'Source', inputs: [], source });
      } else if (type === 'Constant') add(c, type, [], { value: source.value });
      else add(c, 'Source', [], { source });
      continue;
    }
    switch (type) {
      case 'Scope':
        for (const wire of wires.values()) {
          if (endpointId(wire.to) !== id) continue;
          if (!isScopeInput(c, wire.to.portId)) throw new Error(`示波器 ${path(wire.to)} 的通道不存在。`);
          const signal = input(c, wire.to.portId);
          if (signal.block) required.add(signal.block);
        }
        break;
      case 'MeasurementProbe': {
        const pair = voltagePair(diagram, id);
        pairs.set(voltageId(pair), pair);
        break;
      }
      case 'PowerMeter':
      case 'EnergyMeter': {
        const signal = meterSignal(diagram, c);
        units.set(signal, signal.unit, id + '.out');
        if (type === 'PowerMeter' && wires.has(portKey(id, 'voltage'))) {
          const v = input(c, 'voltage', 'V'), i = input(c, 'current', 'A');
          if (signal.block) add(c, 'Product', [v, i], { gain: meterSign(c) });
        } else if (type === 'EnergyMeter' && wires.has(portKey(id, 'power'))) {
          const w = input(c, 'power', 'W');
          if (signal.block) add(c, 'Integrator', [w], { gain: meterSign(c) });
        }
        break;
      }
      case 'SystemAnalysis':
        analysis(c);
        break;
      case 'ClockSource':
        clock(c);
        break;
      case 'ADC':
      case 'ISR': {
        const u = input(c, 'in');
        units.join(out, u, id + '.in');
        const { period, phase } = trigger(c);
        const initial = param('initialValue', 0);
        const window = type === 'ADC' ? param('windowTime', 1e-7) : 0;
        const latency = type === 'ADC' ? param('conversionTime', 2e-7) : param('writeDelay', 8e-7);
        if (!(window >= 0 && latency >= 0 && window + latency < period)) {
          throw new Error(`${id} 的采样窗与处理延迟须为非负数，总时长须小于触发周期。`);
        }
        const bits = type === 'ADC' ? param('bits', 0) : 0;
        const min = param('lowerLimit', -10), max = param('upperLimit', 10);
        if (!Number.isInteger(bits) || bits < 0 || bits > 32 || (bits && !(min < max))) {
          throw new Error(`ADC ${id} 的量化位数或测量范围无效。`);
        }
        add(c, type, [u], { period, phase, initial, latency, ...(type === 'ADC' && { window, bits, ...(bits && { min, max }) }) });
        break;
      }
      case 'Comparator': {
        const a = input(c, 'in1'), b = input(c, 'in2');
        units.join(a, b, id + '.in2');
        units.set(out, '1', id + '.out');
        add(c, type, [a, b]);
        break;
      }
      case 'Sum': {
        const signs = c.signs;
        if (signs !== undefined && (!Array.isArray(signs) || signs.length < 2 || signs.length > MAX_SUM_INPUTS || !signs.every(Number.isFinite))) {
          throw new Error(`求和器 ${id} 至少需要两个有限的输入权重。`);
        }
        const weightsObj = c.weights && typeof c.weights === 'object' && !Array.isArray(c.weights)
          ? (c.weights as Record<string, unknown>)
          : undefined;
        const count = sumInputCount(c);
        const weights = Array.from({ length: count }, (_, idx) => {
          const w = weightsObj?.[`in${idx + 1}`] ?? signs?.[idx] ?? 1;
          if (typeof w !== 'number' || !Number.isFinite(w)) {
            throw new Error(`求和器 ${id} 的第 ${idx + 1} 路输入权重无效。`);
          }
          return w;
        });
        const ins = Array.from({ length: count }, (_, idx) => input(c, `in${idx + 1}`));
        for (let idx = 1; idx < ins.length; idx++) {
          units.join(ins[0], ins[idx], `${id}.in${idx + 1}`);
        }
        units.join(out, ins[0], id + '.out');
        add(c, type, ins, { weights, bias: param('bias', 0) });
        break;
      }
      case 'Gain':
      case 'Saturation':
      case 'PI':
      case 'PID':
      case 'UnitDelay':
      case 'Hold': {
        const u = input(c, 'in');
        if (type === 'PI' || type === 'PID') {
          units.set(out, c.outputUnit || '1', id + '.out');
          add(c, type, [u], { kp: param('kp', 0.01), ki: param('ki', 10), ...(type === 'PID' && { kd: param('kd', 0) }),
            initial: param('initial', 0), bias: param('bias', 0), min: param('min', 0), max: param('max', 1) });
        } else {
          if (type === 'Gain' && c.outputUnit) units.set(out, c.outputUnit, id + '.out');
          else units.join(out, u, id + '.in');
          if (type === 'Gain') add(c, type, [u], { gain: param('gain', 1), bias: param('bias', 0) });
          else if (type === 'Saturation') add(c, 'Limit', [u], { min: param('lowerLimit', -1), max: param('upperLimit', 1) });
          else add(c, type === 'Hold' ? 'ZOH' : type, [u], { initial: param('initialValue', 0) });
        }
        break;
      }
      case 'PWM': {
        const control = actuator(c, 'in', '1');
        const enable = wires.has(portKey(id, 'enable')) ? actuator(c, 'enable', '1') : undefined;
        const frequency = param('switchFrequency', 100000), phase = param('phase', 0);
        const deadTime = param('deadTime', 0), tickPeriod = param('tickPeriod', 0);
        if (!(frequency > 0 && phase >= 0 && phase < 1 && deadTime >= 0 && deadTime < 1 / frequency && tickPeriod >= 0)) {
          throw new Error(`PWM ${id} 的载波频率、相位、死区或时钟周期无效。`);
        }
        const value = param('gateVoltage', 15), lowVoltage = param('lowVoltage', 0);
        if (!(value > lowVoltage)) throw new Error(`PWM ${id} 的高电平电压必须大于低电平电压。`);
        drives.push({ id, control, frequency, phase, deadTime, inverted: c.inverted === true,
          ...(tickPeriod > 0 && { tickPeriod }), ...(enable && { enable }) });
        components.push({ id, type: 'Voltage', p: c.p, n: c.n, pwmDrive: id, value, lowVoltage });
        break;
      }
      case 'VariableResistor':
      case 'ControlledVoltage':
      case 'ControlledCurrent': {
        const load = type === 'VariableResistor';
        const signalControl = actuator(c, load ? 'resistance' : 'in', load ? 'Ω' : type === 'ControlledVoltage' ? 'V' : 'A');
        components.push({ id, type: load ? type : type === 'ControlledVoltage' ? 'Voltage' : 'Current',
          p: c.p, n: c.n, signalControl, ...(load && c.powerRole && { powerRole: c.powerRole }) });
        break;
      }
      case 'CCVS':
      case 'CCCS': {
        const signal = input(c, 'in', 'A');
        const source = signal.current && parts.get(signal.current);
        if (!source || !['Ammeter', 'L', 'Voltage', 'ControlledVoltage', 'VCVS', 'CCVS', 'StateSpace'].includes(source.type)) {
          throw new Error(`${id}.in 需要连续支路电流，请接入串联电流表或已有的支路电流输出。`);
        }
        components.push({ id, type, p: c.p, n: c.n, value: param('value', 1), controlBranch: source.id });
        break;
      }
      case 'ControlledSource':
        throw new Error(`元件 ${id} 缺少输出量，请放置信号控制电压源或信号控制电流源。`);
      default:
        components.push(c);
    }
  }

  for (const [key, w] of wires) {
    const instanceId = endpointId(w.to);
    if (!parts.has(instanceId)) {
      const port = boundaryPort(diagram, w.to, true);
      if (!port) throw new Error(`信号目标端口 ${path(w.to)} 不存在。`);
      const source = input({ id: instanceId }, port.portId, port.unit);
      if (source.block) required.add(source.block);
      signalBindings.push({ instanceId, portId: port.portId, source: source.channel, unit: port.unit });
    }
    if (!consumed.has(key)) throw new Error(`接线 ${path(w.from)} → ${path(w.to)} 没有有效的信号输入端。`);
  }

  // 从执行器和记录需求反向追踪。分支复用同一输出，未使用的功率和能量不创建计算任务。
  for (const id of required) {
    const trigger = triggeredBy.get(id);
    if (trigger) required.add(trigger);
    const block = controls.get(id);
    if (!block) throw new Error(`信号 ${id} 的计算来源不存在。`);
    for (const dep of block.inputs) if (controls.has(dep)) required.add(dep);
  }
  const active = [...controls.values()].filter(c => required.has(c.id)).map(c => ({ ...c, unit: units.get(c.id) }));
  const experiment = { ...diagram.experiment };
  for (const key of ['step', 'faults', 'fixedDuty', 'feedback', 'signals', 'sources', 'dutySource', 'gateVoltage',
    'switchFrequency', 'coupling', 'observations', 'signalBindings']) {
    delete experiment[key];
  }
  experiment.controls = active;
  experiment.drives = drives;
  if (signalBindings.length) experiment.signalBindings = signalBindings;
  if (pairs.size) experiment.observations = { version: 1, pairs: [...pairs.values()] };
  return { ...diagram, components, connections, experiment };
}
