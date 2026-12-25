import { getComponentTypeDescriptor, type ComponentDecl, type ConnectionDecl, type SchematicDocument } from '@ddea/canvas';
import type { EnvelopeSignalTrace, SignalSeries } from '@ddea/scope';
import { endpointId } from './signals.js';

const polarity = (pin: string) => pin === 'p' || pin === 'n';

/** 探针只引用被测端子，不缓存节点名。改线、删件或重开后按当前端子重新解析。 */
function nodeAt(part: ComponentDecl | undefined, pin: string): string | undefined {
  if (part?.type === 'Ground' && pin === 'gnd') return '0';
  if (!part || !polarity(pin) || !getComponentTypeDescriptor(part.type)?.ports.some(p => p.portId === pin && p.kind === 'physical')) return;
  const node = part[pin];
  return typeof node === 'string' && node ? node : undefined;
}

/** 在原生驱动和电气支路编译之前拆出探针边，避免任一方向的接线改变被测网络。 */
export function splitProbeWires(
  parts: readonly ComponentDecl[], wires: readonly ConnectionDecl[], nativeIds: Set<string>, importing = false,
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
        byId.get(b)?.type === 'Scope' && /^in[1-4]$/.test(wire.to.portId)) {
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
      throw new Error(`电压表 ${probe} 的正负端只能接已有电气节点，输出只能接示波器输入。`);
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

/** 目前的 Buck 记录只提供输出端对参考地的电压，其他不同节点之间不能推算。 */
export function voltageFactor(diagram: SchematicDocument, id: string, output: string | undefined): Factor {
  const terminal = (pin: string) => {
    const wires = diagram.connections?.filter(w => endpointId(w.to) === id && w.to.portId === pin);
    const at = wires?.length === 1 ? wires[0].from : undefined;
    const node = at && nodeAt(diagram.components?.find(c => c.id === endpointId(at)), at.portId);
    if (!node) throw new Error(`电压表 ${id} 的${pin === 'p' ? '正' : '负'}端未接入有效电气节点。`);
    return node;
  };
  const p = terminal('p'), n = terminal('n');
  if (p === n) return 0;
  if (p === output && n === '0') return 1;
  if (p === '0' && n === output) return -1;
  throw new Error(`电压表 ${id} 缺少节点 ${p} 与 ${n} 的差分电压通道。当前只能测量输出端对地电压。`);
}

function scale(value: number, factor: Factor) {
  return factor === 0 || value === 0 ? 0 : value * factor;
}

/** 只对同次作业的真实采样或包络做极性变换，沿用原时间戳和跳变采样侧。 */
export function probeSeries(id: string, factor: Factor, signals: readonly SignalSeries[]): SignalSeries {
  const sources = signals.filter(s => s.descriptor.id === 'vout');
  const source = sources.length === 1 ? sources[0] : undefined;
  if (!source || source.descriptor.unit !== 'V' || source.descriptor.quantity !== 'voltage' ||
      (!source.samples.length && !(Number.isSafeInteger(source.rawSampleCount) && Number(source.rawSampleCount) > 0))) {
    throw new Error(`电压表 ${id} 未找到本次运行的有效输出电压记录。`);
  }
  const result = {
    ...source, voltageFactor: factor,
    descriptor: { ...source.descriptor, id: `${id}.out`, name: `电压表 ${id}` },
    samples: source.samples.map(s => ({ ...s, value: scale(s.value, factor) })),
  };
  return result;
}

/** 缩放后基于当前共享缓冲区的原生包络生成显示数据，不能直接修改共享内存。 */
export function voltageProbeEnvelope(signal: SignalSeries, envelope: readonly EnvelopeSignalTrace[]): EnvelopeSignalTrace | undefined {
  if (!('voltageFactor' in signal)) return;
  const factor = signal.voltageFactor;
  if (factor !== -1 && factor !== 0 && factor !== 1) return;
  const source = envelope.find(e => e.descriptor.id === 'vout' && e.descriptor.unit === 'V' && e.descriptor.quantity === 'voltage');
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
