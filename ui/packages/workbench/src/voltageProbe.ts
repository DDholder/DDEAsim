import { getComponentTypeDescriptor, hasControlVoltage, type ComponentDecl, type ConnectionDecl, type LegacyControllerInterface, type SchematicDocument } from '@ddea/canvas';
import type { EnvelopeSignalTrace, SignalSeries } from '@ddea/scope';
import { endpointId } from './signals.js';

const polarity = (pin: string) => pin === 'p' || pin === 'n';

/** 探针只引用被测端子，不缓存节点名。改线、删件或重开后按当前端子重新解析。 */
export function nodeAt(part: ComponentDecl | undefined, pin: string): string | undefined {
  if (part?.type === 'Ground' && pin === 'gnd') return '0';
  if (!part || !(hasControlVoltage(part) && ['p', 'n', 'controlP', 'controlN'].includes(pin)) &&
      (!polarity(pin) || !getComponentTypeDescriptor(part.type)?.ports.some(p => p.portId === pin && p.kind === 'physical'))) return;
  const node = part[pin];
  return typeof node === 'string' && node ? node : undefined;
}

/** 在原生驱动和电气支路编译之前拆出探针边，避免任一方向的接线改变被测网络。 */
export function splitProbeWires(
  parts: readonly ComponentDecl[], wires: readonly ConnectionDecl[], nativeIds: Set<string>, importing = false, controller?: LegacyControllerInterface,
) {
  const probes = new Set(parts.filter(c => c.type === 'MeasurementProbe' && !nativeIds.has(c.id)).map(c => c.id));
  const remaining: ConnectionDecl[] = [], observations: ConnectionDecl[] = [];
  const byId = new Map(parts.map(c => [c.id, c]));
  const occupied = new Map<string, ConnectionDecl | undefined>();
  for (const wire of wires) {
    const a = endpointId(wire.from), b = endpointId(wire.to);
    if (!probes.has(a) && !probes.has(b)) {
      remaining.push(wire);
      continue;
    }
    if (probes.has(a) && wire.from.portId === 'out' && !nativeIds.has(b) &&
        ((byId.get(b)?.type === 'Scope' && /^in[1-4]$/.test(wire.to.portId)) ||
          (controller && b === controller.id && wire.to.portId === controller.input))) {
      observations.push(wire);
      continue;
    }
    const reverse = probes.has(a);
    const from = reverse ? wire.to : wire.from;
    const to = reverse ? wire.from : wire.to;
    const probe = endpointId(to), target = endpointId(from);
    const key = `${probe}.${to.portId}`;
    if (!polarity(to.portId) || !nativeIds.has(target) || !nodeAt(byId.get(target), from.portId)) {
      if (importing) continue;
      throw new Error(`电压表 ${probe} 的正负端只能接已有电气节点，输出只能接示波器或控制器的电压输入。`);
    }
    if (occupied.has(key)) {
      // 外部文件同一端子绑定多个节点时，整组失效，不能按数组顺序猜测。
      if (importing) {
        occupied.set(key, undefined);
        continue;
      }
      throw new Error(`电压表 ${key} 已接线，请先断开原线。`);
    }
    occupied.set(key, reverse ? { ...wire, from, to } : wire);
  }
  for (const wire of occupied.values()) if (wire) observations.push(wire);
  return { probes, remaining, observations };
}

type Factor = -1 | 0 | 1;
export type VoltagePair = { p: string; n: string };

/** 只从端子的实际连接读取两端，不把节点名解释为已有的通道名。 */
export function voltagePair(diagram: SchematicDocument, id: string): VoltagePair {
  const terminal = (pin: string) => {
    const wires = diagram.connections?.filter(w => endpointId(w.to) === id && w.to.portId === pin);
    const at = wires?.length === 1 ? wires[0].from : undefined;
    const node = at && nodeAt(diagram.components?.find(c => c.id === endpointId(at)), at.portId);
    if (!node) throw new Error(`电压表 ${id} 的${pin === 'p' ? '正' : '负'}端未接入有效电气节点。`);
    return node;
  };
  return { p: terminal('p'), n: terminal('n') };
}

export function needsObservation({ p, n }: VoltagePair, output?: string) {
  return p !== n && !(p === output && n === '0') && !(p === '0' && n === output);
}

function scale(value: number, factor: Factor) {
  return factor === 0 || value === 0 ? 0 : value * factor;
}

function endpoints(channel: string, output?: string): VoltagePair | undefined {
  if (channel === 'vout' && output) return { p: output, n: '0' };
  if (!channel.startsWith('V[')) return;
  try {
    const pair: unknown = JSON.parse(channel.slice(1));
    if (Array.isArray(pair) && pair.length === 2 && pair.every(node => typeof node === 'string' && node)) {
      return { p: pair[0], n: pair[1] };
    }
  } catch { /* 非测量通道 */ }
}

type Reading = { source: SignalSeries; factor: Factor };

/** 只使用同次作业的通道。优先取求解器逐拍生成的差分电压，再尝试对齐具有共同参考点的原始采样。 */
export function probeSeries(id: string, { p, n }: VoltagePair, output: string | undefined,
    signals: readonly SignalSeries[]): SignalSeries {
  const positive = new Map<string, Reading>(), negative = new Map<string, Reading>();
  const seen = new Set<string>();
  for (const source of signals) {
    const pair = endpoints(source.descriptor.id, output);
    if (!pair) continue;
    if (seen.has(source.descriptor.id)) throw new Error(`电压表 ${id} 的记录存在重复电压通道。`);
    seen.add(source.descriptor.id);
    if (source.descriptor.unit !== 'V' || source.descriptor.quantity !== 'voltage' ||
        (!source.samples.length && !(Number.isSafeInteger(source.rawSampleCount) && Number(source.rawSampleCount) > 0))) continue;
    for (const [node, refs] of [[p, positive], [n, negative]] as const) {
      if (pair.p === node && !refs.has(pair.n)) refs.set(pair.n, { source, factor: 1 });
      if (pair.n === node && !refs.has(pair.p)) refs.set(pair.p, { source, factor: -1 });
    }
    if (p === n && source.descriptor.id === 'vout') positive.set(n, { source, factor: 0 });
  }
  const descriptor = { id: `${id}.out`, name: `电压表 ${id}`, quantity: 'voltage', unit: 'V', kind: 'analog' } as const;
  const direct = positive.get(n);
  if (direct) {
    const { source, factor } = direct;
    const result = {
      ...source, descriptor, voltageFactor: factor, voltageSource: source.descriptor.id,
      samples: source.samples.map(s => ({ ...s, value: scale(s.value, factor) })),
    };
    return result;
  }
  for (const [reference, a] of positive) {
    const b = negative.get(reference);
    if (!b || !a.source.samples.length || !b.source.samples.length) continue;
    if (a.source.samples.length !== b.source.samples.length) throw new Error(`电压表 ${id} 的采样数量不一致。`);
    const samples = a.source.samples.map((left, i) => {
      const right = b.source.samples[i];
      if (left.time !== right.time || left.side !== right.side) throw new Error(`电压表 ${id} 的时间或采样侧不一致。`);
      const value = left.value * a.factor - right.value * b.factor;
      if (!Number.isFinite(value)) throw new Error(`电压表 ${id} 的差分电压无效。`);
      return { ...left, value };
    });
    return { descriptor, samples };
  }
  if (!needsObservation({ p, n }, output)) throw new Error(`电压表 ${id} 未找到本次运行的有效输出电压记录。`);
  throw new Error(`电压表 ${id} 缺少节点 ${p} 与 ${n} 的同步电压通道，请重新运行。`);
}

/** 缩放后基于当前共享缓冲区的原生包络生成显示数据，不能直接修改共享内存。 */
export function voltageProbeEnvelope(signal: SignalSeries, envelope: readonly EnvelopeSignalTrace[]): EnvelopeSignalTrace | undefined {
  if (!('voltageFactor' in signal) || !('voltageSource' in signal)) return;
  const factor = signal.voltageFactor;
  if (factor !== -1 && factor !== 0 && factor !== 1) return;
  const source = envelope.find(e => e.descriptor.id === signal.voltageSource && e.descriptor.unit === 'V' && e.descriptor.quantity === 'voltage');
  if (!source) return;
  const descriptor = signal.descriptor;
  if (factor === 1) return { ...source, descriptor };
  const bucketFloats = source.bucketFloats.slice();
  for (let i = 0; i < bucketFloats.length; i += 6) {
    const min = bucketFloats[i + 2], max = bucketFloats[i + 3];
    bucketFloats[i + 2] = scale(max, factor);
    bucketFloats[i + 3] = scale(min, factor);
    bucketFloats[i + 4] = scale(bucketFloats[i + 4], factor);
    bucketFloats[i + 5] = scale(bucketFloats[i + 5], factor);
  }
  const jumpFloats = factor === 0 ? new Float64Array() : source.jumpFloats.slice();
  for (let i = 0; i < jumpFloats.length; i += 3) {
    jumpFloats[i + 1] = scale(jumpFloats[i + 1], factor);
    jumpFloats[i + 2] = scale(jumpFloats[i + 2], factor);
  }
  return { ...source, descriptor, bucketFloats, jumpFloats, jumpCount: jumpFloats.length / 3 };
}
