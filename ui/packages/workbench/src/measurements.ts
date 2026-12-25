import {
  buckStage, ensureDocumentView, getComponentTypeDescriptor, isLocalSignalBlock,
  type CanvasCommand, type ComponentDecl, type ConnectionDecl, type SchematicDocument,
} from '@ddea/canvas';
import type { SignalSeries } from '@ddea/scope';
import { endpointId, measuredOutputs, sampleInstrumentGraph } from './signals.js';
import { activePwm, buckPwmId, compileDrive, dutySource, projectDrive, withDriveSource } from './buckDrive.js';
import { compileLoads, projectLoads, signalSources } from './resistance.js';
import { bindTerminals, projectTerminals } from './terminalLinks.js';
import { needsObservation, probeSeries, splitProbeWires, voltagePair, type VoltagePair } from './voltageProbe.js';

export { isLocalSignalDiagram } from './signals.js';
export { voltageProbeEnvelope } from './voltageProbe.js';

function nativeBuck(doc: SchematicDocument): boolean {
  return doc.kind === 'circuit' && (doc.experiment?.workload as { kind?: string } | undefined)?.kind === 'buck-g1';
}

// 外部文档的视图不能夹带原生器件和原生接线，避免下次编辑时写入求解模型。
function readInstruments(doc: SchematicDocument) {
  const stored = doc.view?.instruments;
  if (!nativeBuck(doc) || !Array.isArray(stored?.components) || !Array.isArray(stored?.connections)) return;
  const reserved = new Set(['self', buckPwmId, ...signalSources(doc).map(c => c.id),
    ...(doc.components ?? []).map(c => c.id), ...(doc.instances ?? []).map(i => i.instanceId)]);
  const components: ComponentDecl[] = [];
  for (const c of stored.components) {
    if (!c?.id || typeof c.id !== 'string' || reserved.has(c.id)) continue;
    // 不接受探针自带的 p/n 节点、伪造端口或驱动参数，仅保留身份。
    if (c.type === 'MeasurementProbe') components.push({ id: c.id, type: c.type });
    else if (isLocalSignalBlock(c.type)) components.push(c);
    else continue;
    reserved.add(c.id);
  }
  const ids = new Set(components.map(c => c.id));
  const connections = stored.connections.filter(w => w?.from && w.to && ids.has(endpointId(w.to)));
  const native = doc.components ?? [];
  const { remaining, observations } = splitProbeWires([...native, ...components], connections,
    new Set(native.map(c => c.id)), true);
  return { components, connections: [...remaining, ...observations] };
}

/** 仪器只在编辑图中展开一次；保存、校验与原生求解仍使用未经展开的文档。 */
export function instrumentDiagram(doc: SchematicDocument): SchematicDocument {
  if (nativeBuck(doc)) doc = projectTerminals(projectLoads(doc));
  const instruments = readInstruments(doc);
  if (!instruments || !doc.view) return withDriveSource(doc);
  const view = { ...doc.view };
  delete view.instruments;
  return withDriveSource({
    ...doc, view,
    components: [...(doc.components ?? []), ...instruments.components],
    connections: [...(doc.connections ?? []), ...instruments.connections],
  });
}

/** 只申请接入示波器且不在默认记录中的测点。同一对节点正反接共用一条原始差分轨迹。 */
function scopePlan(doc: SchematicDocument, scopeId?: string) {
  const diagram = instrumentDiagram(doc);
  const stage = buckStage(diagram);
  const pairs: VoltagePair[] = [];
  const signals = measuredOutputs(diagram, scopeId, endpoint => {
    if (!stage) return;
    const id = endpointId(endpoint), pin = endpoint.portId;
    if (id === activePwm(diagram) && pin === 'out') return 'vge';
    if (id === activePwm(diagram) && pin === 'gate') return 'gate';
    if (id === buckPwmId) throw new Error('该 PWM 未连接开关，请测量实际驱动开关的 PWM 输出。');
    if (pin === 'duty' || pin === 'vout') {
      if (pin === 'duty' && (diagram.experiment?.fixedDuty !== undefined || dutySource(diagram))) {
        throw new Error('开环时 PI 不输出占空比。请将示波器接到 PWM 的数值输入线上。');
      }
      if (id === 'self' && diagram.ports.some(p => p.kind === 'signal' && p.portId === pin)) return pin;
      if (diagram.instances?.some(i => i.instanceId === id && i.targetProjectId === 'buck-pi') &&
          diagram.connections?.some(({ from, to }) => from.portId === pin && to.portId === pin &&
            endpointId(from) === (pin === 'duty' ? id : 'self') && endpointId(to) === (pin === 'duty' ? 'self' : id))) return pin;
    }
    if (id === stage.gate.id && pin === 'drive' && stage.gate.drive) return 'vge';
    const component = diagram.components?.find(c => c.id === id);
    if (component?.type === 'MeasurementProbe' && pin === 'out' && nativeBuck(diagram)) {
      const pair = voltagePair(diagram, id);
      if (needsObservation(pair, stage.coil.n) && !pairs.some(({ p, n }) =>
          (p === pair.p && n === pair.n) || (p === pair.n && n === pair.p))) pairs.push(pair);
      return `${id}.out`;
    }
    if ((pin === 'p' || pin === 'n') && component?.[pin] === stage.coil.n) return 'vout';
  });
  const rows = 1 + Math.round(Number(doc.experiment?.endTime) * 1e7);
  if (pairs.length > 16 || pairs.length * rows > 10_000_001) {
    throw new Error('电压测点过多，请减少测点或缩短仿真时间。');
  }
  return { signals, pairs };
}

export function scopeSignalIds(doc: SchematicDocument, scopeId?: string): string[] {
  return scopePlan(doc, scopeId).signals;
}

export function voltageObservations(doc: SchematicDocument) {
  const instruments = doc.view?.instruments?.components;
  if (!nativeBuck(doc) || !Array.isArray(instruments) || !instruments.some(c => c?.type === 'MeasurementProbe')) return;
  const { pairs } = scopePlan(doc);
  if (pairs.length) return { version: 1 as const, pairs };
}

/** 未接到示波器的表笔也必须接完两端，不能将半接线状态当成已完成的正式工程。 */
export function incompleteWiring(doc: SchematicDocument): string | undefined {
  if (doc.view?.openNets?.length) return '电气线仍有断口，请先完成接线或另存草稿。';
  if (!nativeBuck(doc)) return;
  for (const part of doc.components ?? []) {
    if (part.p && part.n) continue;
    const missing = getComponentTypeDescriptor(part.type)?.ports?.find(p =>
      p.kind === 'physical' && (p.portId === 'p' || p.portId === 'n') && !part[p.portId]);
    if (missing) return `元件 ${part.id} 的${missing.portId === 'p' ? '正' : '负'}端尚未连接，请先完成接线或另存草稿。`;
  }
  const probes = readInstruments(doc)?.components.filter(c => c.type === 'MeasurementProbe');
  if (!probes?.length) return;
  const diagram = instrumentDiagram(doc);
  try {
    for (const probe of probes) voltagePair(diagram, probe.id);
  } catch (error) {
    return `${error instanceof Error ? error.message : '请检查电压表接线。'}可先另存草稿。`;
  }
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
    if (!source && wire.from.portId !== 'duty') throw new Error('独立 PWM 输入需要数值信号。');
    return;
  }
  throw new Error(`${target.id}.${wire.to.portId} 不是有效的仪器输入。`);
}

function applyInstrumentEdit(doc: SchematicDocument, command: CanvasCommand): SchematicDocument {
  const diagram = projectDrive(instrumentDiagram(doc));
  const applied = command.apply(diagram);
  if (applied === diagram) return doc;
  const candidate = ensureDocumentView(applied);
  const nativeIds = new Set(doc.components?.map(c => c.id));
  const { probes, remaining, observations } = splitProbeWires(candidate.components ?? [], candidate.connections ?? [], nativeIds);
  const compiled = compileDrive(doc, probes.size ? { ...candidate, connections: remaining } : candidate);
  const edited = compileLoads(doc, bindTerminals(doc, compiled));
  const used = new Set(['self', ...(edited.instances ?? []).map(i => i.instanceId)]);
  const local = new Map<string, ComponentDecl>();
  const components: ComponentDecl[] = [];
  for (const c of edited.components ?? []) {
    if (!c.id || used.has(c.id)) throw new Error(`元件标识「${c.id}」无效或重复。`);
    used.add(c.id);
    // 既有模型即便含同名类型也不能因为放入仪器而被挪到视图中。
    if (probes.has(c.id)) {
      local.set(c.id, { id: c.id, type: 'MeasurementProbe' });
    } else if (!isLocalSignalBlock(c.type) || nativeIds.has(c.id)) {
      components.push(c);
    } else {
      local.set(c.id, c);
    }
  }
  const connections: ConnectionDecl[] = [], wires: ConnectionDecl[] = [];
  const outputs = new Map(local);
  for (const source of compiled.components ?? []) {
    if (isLocalSignalBlock(source.type) && !nativeIds.has(source.id)) outputs.set(source.id, source);
  }
  for (const wire of edited.connections ?? []) {
    if (outputs.has(endpointId(wire.from)) || local.has(endpointId(wire.to))) {
      checkInstrumentWire(wire, outputs);
      wires.push(wire);
    } else {
      connections.push(wire);
    }
  }
  const view = edited.view!;
  const next: SchematicDocument = {
    ...edited,
    view: local.size ? { ...view, instruments: { components: [...local.values()], connections: [...wires, ...observations] } } : view,
    components, connections,
  };
  // 原生工程可能未声明空数组；不能因仪器编辑而补字段、改变模型摘要。
  if (!doc.connections && !connections.length) delete next.connections;
  if (!doc.components && !components.length) delete next.components;
  return next;
}

/** 先校验再提交历史。同一帧的独立命令仍须基于前一条命令的结果。 */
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
export function localInstrumentSignals(doc: SchematicDocument, stopTimeS: number, nativeSignals: readonly SignalSeries[] = [],
    run?: { runId?: string; expectedRunId?: string }): SignalSeries[] {
  if (run && (!run.runId || run.runId !== run.expectedRunId)) throw new Error('测量记录与请求的作业不匹配，请重新运行。');
  const instruments = readInstruments(doc);
  if (!instruments?.components.length) return [];
  const selected = scopeSignalIds(doc).filter(id => id.endsWith('.out'));
  if (!selected.length) return [];
  const diagram = instrumentDiagram(doc);
  const probes = new Set(instruments.components.filter(c => c.type === 'MeasurementProbe').map(c => c.id));
  const needed = new Set(selected.map(id => id.slice(0, -4)).filter(id => !probes.has(id)));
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
  const components = diagram.components!.filter(c => needed.has(c.id) && isLocalSignalBlock(c.type));
  const loadSignals = new Set(diagram.components!.filter(c => c.type === 'VariableResistor').map(c => c.resistanceSource));
  const local: SchematicDocument = {
    schemaVersion: doc.schemaVersion, interfaceVersion: doc.interfaceVersion, projectId: doc.projectId,
    kind: 'control', ports: [], components, connections,
  };
  const series = new Map((components.length ? sampleInstrumentGraph(local, stopTimeS) : []).map(s => [s.descriptor.id, s]));
  return selected.map(id => {
    const sourceId = id.slice(0, -4);
    if (probes.has(sourceId)) {
      return probeSeries(sourceId, voltagePair(diagram, sourceId), buckStage(diagram)?.coil.n, nativeSignals);
    }
    const signal = series.get(id);
    if (!signal) throw new Error(`本地仪器未生成信号 ${id}。`);
    const source = components.find(c => c.id === id.slice(0, -4));
    if (source) {
      if (loadSignals.has(source.id)) signal.descriptor = { ...signal.descriptor, quantity: 'other', unit: 'Ω' };
      // 占空比和阻值阶跃都保留精确边沿，不舍入到本地预览网格。
      const t = Number(source.stepTime);
      if (source.type === 'Step' && t > 0 && t <= stopTimeS && source.initialValue !== source.finalValue) {
        signal.samples = [
          { time: 0, side: 'continuous', value: Number(source.initialValue) },
          { time: t, side: 'left', value: Number(source.initialValue) },
          { time: t, side: 'right', value: Number(source.finalValue) },
        ];
        if (t < stopTimeS) signal.samples.push({ time: stopTimeS, side: 'continuous', value: Number(source.finalValue) });
      }
    }
    return signal;
  });
}
