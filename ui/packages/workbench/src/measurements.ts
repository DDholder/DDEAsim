import {
  buckStage, ensureDocumentView, isLocalSignalBlock,
  type CanvasCommand, type ComponentDecl, type ConnectionDecl, type SchematicDocument,
} from '@ddea/canvas';
import type { SignalSeries } from '@ddea/scope';
import { endpointId, measuredOutputs, sampleInstrumentGraph } from './signals.js';
import { buckPwmId, compileDrive, projectDrive, withFixedSource } from './buckDrive.js';

export { isLocalSignalDiagram } from './signals.js';

function nativeBuck(doc: SchematicDocument): boolean {
  return doc.kind === 'circuit' && (doc.experiment?.workload as { kind?: string } | undefined)?.kind === 'buck-g1';
}

// 外部文档的视图不能夹带原生器件和原生接线，避免下次编辑时写入求解模型。
function readInstruments(doc: SchematicDocument) {
  const stored = doc.view?.instruments;
  if (!nativeBuck(doc) || !Array.isArray(stored?.components) || !Array.isArray(stored?.connections)) return;
  const reserved = new Set(['self', buckPwmId, ...(doc.components ?? []).map(c => c.id), ...(doc.instances ?? []).map(i => i.instanceId)]);
  const components = stored.components.filter(c => c?.id && !reserved.has(c.id) && isLocalSignalBlock(c.type));
  const ids = new Set(components.map(c => c.id));
  const connections = stored.connections.filter(w => w?.from && w.to && ids.has(endpointId(w.to)));
  return { components, connections };
}

/** 仪器只在编辑图中展开一次；保存、校验与原生求解仍使用未经展开的文档。 */
export function instrumentDiagram(doc: SchematicDocument): SchematicDocument {
  const instruments = readInstruments(doc);
  if (!instruments || !doc.view) return withFixedSource(doc);
  const view = { ...doc.view };
  delete view.instruments;
  return withFixedSource({
    ...doc, view,
    components: [...(doc.components ?? []), ...instruments.components],
    connections: [...(doc.connections ?? []), ...instruments.connections],
  });
}

/** 仅映射求解器实际产出的通道，不把其它节点当作输出电压，也不把占空比当作门极。 */
export function scopeSignalIds(doc: SchematicDocument, scopeId?: string): string[] {
  const diagram = instrumentDiagram(doc);
  const stage = buckStage(diagram);
  return measuredOutputs(diagram, scopeId, endpoint => {
    if (!stage) return;
    const id = endpointId(endpoint), pin = endpoint.portId;
    if (id === buckPwmId && pin === 'out') return 'gate';
    if (pin === 'duty' || pin === 'vout') {
      if (pin === 'duty' && diagram.experiment?.fixedDuty !== undefined) {
        throw new Error('开环时 PI 不输出占空比。请将示波器接到驱动 PWM 的常量线上。');
      }
      if (id === 'self' && diagram.ports.some(p => p.kind === 'signal' && p.portId === pin)) return pin;
      if (diagram.instances?.some(i => i.instanceId === id && i.targetProjectId === 'buck-pi') &&
          diagram.connections?.some(({ from, to }) => from.portId === pin && to.portId === pin &&
            endpointId(from) === (pin === 'duty' ? id : 'self') && endpointId(to) === (pin === 'duty' ? 'self' : id))) return pin;
    }
    if (id === stage.gate.id && pin === 'drive' && stage.gate.drive) return 'gate';
    const component = diagram.components?.find(c => c.id === id);
    if ((pin === 'p' || pin === 'n') && component?.[pin] === stage.coil.n) return 'vout';
  });
}

function checkInstrumentWire(wire: ConnectionDecl, local: Map<string, ComponentDecl>): void {
  const source = local.get(endpointId(wire.from)), target = local.get(endpointId(wire.to));
  if (!target) throw new Error('本地仪器不能驱动原生电路或子工程输入，请改接示波器。');
  if (source && (source.type === 'Scope' || !(wire.from.portId === 'out' ||
      (source.type === 'PWM' && wire.from.portId === 'gate')))) {
    throw new Error(`${source.id}.${wire.from.portId} 不是有效的信号输出。`);
  }
  if (target.type === 'Scope' && /^in[1-4]$/.test(wire.to.portId)) return;
  if (target.type === 'PWM' && ['in', 'duty'].includes(wire.to.portId)) {
    if (!source) throw new Error('本地 PWM 的占空比只能接入独立的本地信号。');
    return;
  }
  throw new Error(`${target.id}.${wire.to.portId} 不是有效的仪器输入。`);
}

function applyInstrumentEdit(doc: SchematicDocument, command: CanvasCommand): SchematicDocument {
  const diagram = projectDrive(instrumentDiagram(doc));
  const edited = compileDrive(doc, ensureDocumentView(command.apply(diagram)));
  const nativeIds = new Set(doc.components?.map(c => c.id));
  const used = new Set(['self', ...(edited.instances ?? []).map(i => i.instanceId)]);
  const local = new Map<string, ComponentDecl>();
  const components: ComponentDecl[] = [];
  for (const c of edited.components ?? []) {
    if (!c.id || used.has(c.id)) throw new Error(`元件标识「${c.id}」无效或重复。`);
    used.add(c.id);
    // 既有模型即便含同名类型也不能因为放入仪器而被挪到视图中。
    if (!isLocalSignalBlock(c.type) || nativeIds.has(c.id)) {
      components.push(c);
    } else {
      local.set(c.id, c);
    }
  }
  const connections: ConnectionDecl[] = [], wires: ConnectionDecl[] = [];
  for (const wire of edited.connections ?? []) {
    if (local.has(endpointId(wire.from)) || local.has(endpointId(wire.to))) {
      checkInstrumentWire(wire, local);
      wires.push(wire);
    } else {
      connections.push(wire);
    }
  }
  const view = edited.view!;
  const next: SchematicDocument = {
    ...edited,
    view: local.size ? { ...view, instruments: { components: [...local.values()], connections: wires } } : view,
    components, connections,
  };
  // 原生工程可能未声明空数组；不能因仪器编辑而补字段、改变模型摘要。
  if (!doc.connections && !connections.length) delete next.connections;
  if (!doc.components && !components.length) delete next.components;
  return next;
}

/** 先校验再提交历史。框选删除会在同一帧发出多条命令，后续命令必须基于前一条的结果。 */
export function instrumentCommand(doc: SchematicDocument, command: CanvasCommand): CanvasCommand {
  if (!nativeBuck(doc) || command.category === 'view') return command;
  const next = applyInstrumentEdit(doc, command);
  let before = doc;
  return {
    ...command,
    apply(current) {
      before = current;
      return current === doc ? next : applyInstrumentEdit(current, command);
    },
    revert: () => before,
  };
}

/** 与原生结果共用时间范围，仅采样接到示波器的独立支路，不重算或补造任何原生通道。 */
export function localInstrumentSignals(doc: SchematicDocument, stopTimeS: number): SignalSeries[] {
  const instruments = readInstruments(doc);
  if (!instruments?.components.length) return [];
  const selected = scopeSignalIds(doc).filter(id => id.endsWith('.out'));
  if (!selected.length) return [];
  const needed = new Set(selected.map(id => id.slice(0, -4)));
  // 按反向依赖收集 PWM 的占空比输入；未接入的独立支路不影响原生仿真。
  const inputs = new Map<string, ConnectionDecl[]>();
  for (const wire of instruments.connections) {
    const target = endpointId(wire.to);
    if (!inputs.has(target)) inputs.set(target, []);
    inputs.get(target)!.push(wire);
  }
  const connections: ConnectionDecl[] = [];
  for (const id of needed) {
    for (const wire of inputs.get(id) ?? []) {
      connections.push(wire);
      needed.add(endpointId(wire.from));
    }
  }
  const components = instrumentDiagram(doc).components!.filter(c => needed.has(c.id) && isLocalSignalBlock(c.type));
  const local: SchematicDocument = {
    schemaVersion: doc.schemaVersion, interfaceVersion: doc.interfaceVersion, projectId: doc.projectId,
    kind: 'control', ports: [], components, connections,
  };
  const series = new Map(sampleInstrumentGraph(local, stopTimeS).map(s => [s.descriptor.id, s]));
  return selected.map(id => {
    const signal = series.get(id);
    if (!signal) throw new Error(`本地仪器未生成信号 ${id}。`);
    return signal;
  });
}
