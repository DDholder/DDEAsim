import {
  buckStage, ensureDocumentView, isWiringV2, getComponentTypeDescriptor, isLocalSignalBlock, isScopeInput, legacyControllerInterface,
  powerTarget, solvedOutput,
  type CanvasCommand, type ComponentDecl, type ConnectionDecl, type SchematicDocument,
} from '@ddea/canvas';
import type { SignalSeries } from '@ddea/scope';
import { endpointId, measuredOutputs, sampleInstrumentGraph } from './signals.js';
import { compileController, controllerPwmId, driveError, importController, projectDrive, syncFeedback } from './controllerWiring.js';
import { compileLoads, projectLoads, signalSources } from './resistance.js';
import { bindTerminals, projectTerminals } from './terminalLinks.js';
import { circuitTarget, isCircuitL1, isLegacyCircuit, syncObservations, voltageId } from './circuitExperiment.js';
import { circuitPwmIssue, compileCircuitPwm, projectCircuitPwm } from './circuitPwm.js';
import { referenceIssue } from './circuitReferences.js';
import { controlCommand, controlDiagram, isUnifiedControl } from './controlInspection.js';
import { coupledChannel, isCoupled } from './coupling.js';
import { needsObservation, probeSeries, splitProbeWires, voltagePair, type VoltagePair } from './voltageProbe.js';

import { editWired, freezeWired, refreshWired, wiredDiagram, wiredScopeIds } from './wiredCircuit.js';

export { isLocalSignalDiagram } from './signals.js';
export { voltageProbeEnvelope } from './voltageProbe.js';

const branchMeter = (type: string) => type === 'PowerMeter' || type === 'EnergyMeter';
const instrument = (type: string) => isLocalSignalBlock(type) || branchMeter(type) || type === 'SystemAnalysis';

function nativeBuck(doc: SchematicDocument): boolean {
  return doc.kind === 'circuit' && (doc.experiment?.workload as { kind?: string } | undefined)?.kind === 'buck-g1';
}

/** 旧工程打开时即进入通用电路编辑，保留子工程接口，断线草稿不自动接回。 */
export function resolveCircuitDocument(doc: SchematicDocument, previous?: SchematicDocument): SchematicDocument {
  if (isWiringV2(doc)) return refreshWired(doc);
  const next = importController(isLegacyCircuit(doc) ? circuitTarget(doc, previous) : doc);
  return refreshPlan(next === doc ? doc : syncObservations(next, instrumentDiagram(next)));
}

// 外部文档的视图不能夹带原生器件和原生接线，避免下次编辑时写入求解模型。
function readInstruments(doc: SchematicDocument) {
  const stored = doc.view?.instruments;
  if ((!nativeBuck(doc) && !isCircuitL1(doc)) || !Array.isArray(stored?.components) || !Array.isArray(stored?.connections)) return;
  const reserved = new Set(['self', ...signalSources(doc).map(c => c.id),
    ...(doc.components ?? []).map(c => c.id), ...(doc.instances ?? []).map(i => i.instanceId)]);
  const components: ComponentDecl[] = [];
  for (const c of stored.components) {
    if (!c?.id || typeof c.id !== 'string' || reserved.has(c.id)) continue;
    // 不接受探针自带的 p/n 节点、伪造端口或驱动参数，仅保留身份。
    if (c.type === 'MeasurementProbe') components.push({ id: c.id, type: c.type });
    else if (instrument(c.type)) components.push(c);
    else continue;
    reserved.add(c.id);
  }
  const ids = new Set(components.map(c => c.id));
  const controller = legacyControllerInterface(doc);
  const connections = stored.connections.filter(w => w?.from && w.to && (ids.has(endpointId(w.to)) ||
    (controller && endpointId(w.to) === controller.id && w.to.portId === controller.input &&
      components.some(c => c.id === endpointId(w.from) && c.type === 'MeasurementProbe'))));
  const native = doc.components ?? [];
  const { remaining, observations } = splitProbeWires([...native, ...components], connections,
    new Set(native.map(c => c.id)), true, controller);
  return { components, connections: [...remaining, ...observations] };
}

/** 仪器只在编辑图中展开一次；保存、校验与原生求解仍使用未经展开的文档。 */
export function instrumentDiagram(doc: SchematicDocument): SchematicDocument {
  if (doc.kind === 'control') return controlDiagram(doc);
  if (isWiringV2(doc)) return wiredDiagram(doc);
  doc = importController(doc);
  if (nativeBuck(doc) || isCircuitL1(doc)) doc = projectTerminals(projectLoads(doc));
  const instruments = readInstruments(doc);
  if (!instruments || !doc.view) return doc;
  const view = { ...doc.view };
  delete view.instruments;
  const expanded = {
    ...doc, view,
    components: [...(doc.components ?? []), ...instruments.components],
    connections: [...(doc.connections ?? []), ...instruments.connections],
  };
  return projectDrive(projectCircuitPwm(expanded));
}

/** 只申请接入示波器且不在默认记录中的测点。同一对节点正反接共用一条原始差分轨迹。 */
function scopePlan(doc: SchematicDocument, scopeId?: string) {
  const diagram = instrumentDiagram(doc);
  const stage = buckStage(diagram);
  const controller = legacyControllerInterface(diagram);
  const external = doc.experiment?.fixedDuty !== undefined || doc.experiment?.dutySource !== undefined;
  const pairs: VoltagePair[] = [];
  const signals = measuredOutputs(diagram, scopeId, endpoint => {
    const id = endpointId(endpoint), pin = endpoint.portId;
    const part = diagram.components?.find(c => c.id === id);
    if (isCoupled(doc)) {
      const channel = coupledChannel(doc, endpoint);
      if (channel) return channel;
    }
    if (doc.kind === 'control' && (isUnifiedControl(doc) || Array.isArray(doc.controlLinks)) &&
        part?.ports?.some(p => p.portId === pin && p.direction === 'output')) return `${id}.${pin}`;
    if (doc.kind === 'control' && part?.type === 'BuckAveragePlant' && pin === 'vout') return `${id}.vout`;
    const gate = part?.type === 'PWM' && pin === 'out' && diagram.connections?.find(w =>
      endpointId(w.from) === id && w.from.portId === 'out' && w.to.portId === 'drive');
    const binding = gate && diagram.components?.find(c => c.id === endpointId(gate.to))?.drive;
    if (controller && id === controller.id && pin === controller.output && external) {
      throw new Error('开环时 PI 不输出占空比。请将示波器接到 PWM 的数值输入线上。');
    }
    if (isCircuitL1(doc)) {
      if (part?.type === 'MeasurementProbe' && pin === 'out') return voltageId(voltagePair(diagram, id));
      if (part?.type === 'Ammeter' && pin === 'out') return 'I' + JSON.stringify([id]);
      if (part && solvedOutput(part)?.portId === pin) {
        if (pin === 'appliedDuty' && controller && id === controllerPwmId(diagram)) return 'Y' + JSON.stringify([controller.command]);
        if (pin === 'current') return 'I' + JSON.stringify([id]);
        if (part.p && part.n) return voltageId({ p: part.p, n: part.n });
      }
      if (part && branchMeter(part.type) && pin === 'out') {
        const target = diagram.components?.find(c => c.id === part.targetId && powerTarget(c));
        if (!target) throw new Error(`请在仪表 ${id} 的属性中选择已接线的被测支路。`);
        return (part.type === 'PowerMeter' ? 'W' : 'J') + JSON.stringify([target.id, part.sign === -1 ? -1 : 1]);
      }
      if (binding) return 'G' + JSON.stringify([binding]);
      if (part?.drive && pin === 'drive') return 'G' + JSON.stringify([part.drive]);
      if (part && (pin === 'p' || pin === 'n') && part[pin]) return voltageId({ p: part[pin], n: '0' });
      if (id === controller?.id && pin === controller.output) return 'Y' + JSON.stringify([controller.command]);
      if (id === controller?.id && pin === controller.input && doc.experiment?.feedback) return voltageId(doc.experiment.feedback as VoltagePair);
      return;
    }
    if (!stage) return;
    if (controller && binding === controller.command) return 'vge';
    if (id === controller?.id && (pin === controller.output || pin === controller.input)) return pin;
    if (id === stage.gate.id && pin === 'drive' && stage.gate.drive) return 'vge';
    const component = diagram.components?.find(c => c.id === id);
    if (component?.type === 'MeasurementProbe' && pin === 'out' && nativeBuck(diagram)) {
      const pair = voltagePair(diagram, id);
      if (pair.p === stage.coil.n && pair.n === '0' && diagram.connections?.some(w =>
          endpointId(w.from) === id && endpointId(w.to) === controller?.id)) return 'vout';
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
  return { signals, pairs, analysis: diagram.components?.some(c => c.type === 'SystemAnalysis') ?? false };
}

export function scopeSignalIds(doc: SchematicDocument, scopeId?: string): string[] {
  if (isWiringV2(doc)) return wiredScopeIds(wiredDiagram(doc), scopeId);
  return scopePlan(doc, scopeId).signals;
}

/** 冻结接线而非当前窗口选择。反馈、保护与整机分析不依赖示波器是否打开。 */
export function withMeasurementPlan(doc: SchematicDocument): SchematicDocument {
  if (!isCircuitL1(doc)) return doc;
  if (isWiringV2(doc)) return freezeWired(doc);
  const { signals, analysis } = scopePlan(doc);
  const channels = signals.filter(id => !id.endsWith('.out'));
  const experiment = { ...doc.experiment };
  delete experiment.powerAnalysis;
  experiment.measurementPlan = { version: 1, channels, analysis };
  const pairs = new Map<string, VoltagePair>();
  for (const id of channels) {
    if (!id.startsWith('V[')) continue;
    const [p, n] = JSON.parse(id.slice(1)) as [string, string];
    pairs.set(id, { p, n });
  }
  // 数值控制块可能依赖独立差分电压，即便这条支路未接示波器也必须保留。
  const controls = experiment.controls as { inputs?: string[] }[] | undefined;
  const prior = experiment.observations as { pairs?: VoltagePair[] } | undefined;
  if (Array.isArray(controls) && Array.isArray(prior?.pairs)) {
    for (const pair of prior.pairs) {
      const id = voltageId(pair);
      if (controls.some(c => c.inputs?.includes(id))) pairs.set(id, pair);
    }
  }
  if (pairs.size) experiment.observations = { version: 1, pairs: [...pairs.values()] };
  else delete experiment.observations;
  return JSON.stringify(experiment) === JSON.stringify(doc.experiment) ? doc : { ...doc, experiment };
}

/** 半接线的草稿仍可继续编辑，但不能沿用上次接线的采集目录。运行前再严格解析。 */
function refreshPlan(doc: SchematicDocument) {
  if (!isCircuitL1(doc)) return doc;
  if (!doc.view?.instruments && !doc.experiment?.measurementPlan &&
      doc.components?.some(c => !c.p && !c.n && c.type !== 'Ground')) return doc;
  try {
    return withMeasurementPlan(doc);
  } catch {
    const experiment = { ...doc.experiment };
    delete experiment.measurementPlan;
    return { ...doc, experiment };
  }
}

export function voltageObservations(doc: SchematicDocument) {
  const instruments = doc.view?.instruments?.components;
  if (!nativeBuck(doc) || !Array.isArray(instruments) || !instruments.some(c => c?.type === 'MeasurementProbe')) return;
  const { pairs } = scopePlan(doc);
  if (pairs.length) return { version: 1 as const, pairs };
}

/** 未接到示波器的表笔也必须接完两端，不能将半接线状态当成已完成的正式工程。 */
export function incompleteWiring(doc: SchematicDocument): string | undefined {
  if (doc.view?.networkTags?.issue) return doc.view.networkTags.issue;
  if (doc.view?.openNets?.length) return '电气线仍有断口，请先完成接线或另存草稿。';
  if (!nativeBuck(doc) && !isCircuitL1(doc)) return;
  if (isWiringV2(doc)) {
    try { freezeWired(doc); }
    catch (error) { return error instanceof Error ? error.message : '请检查电气端子和信号接线。'; }
    return;
  }
  for (const part of doc.components ?? []) {
    if (isCircuitL1(doc)) {
      const problem = referenceIssue(doc, part);
      if (problem) return problem;
    }
    if (part.p && part.n) continue;
    const missing = getComponentTypeDescriptor(part.type)?.ports?.find(p =>
      p.kind === 'physical' && (p.portId === 'p' || p.portId === 'n') && !part[p.portId]);
    if (missing) return `元件 ${part.id} 的${missing.portId === 'p' ? '正' : '负'}端尚未连接，请先完成接线或另存草稿。`;
  }
  if (isCircuitL1(doc)) {
    const issue = driveError(doc) || circuitPwmIssue(doc, instrumentDiagram(doc));
    if (issue) return issue;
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
      (source.type === 'PWM' && ['gate', 'appliedDuty'].includes(wire.from.portId))))) {
    throw new Error(`${source.id}.${wire.from.portId} 不是有效的信号输出。`);
  }
  if (isScopeInput(target, wire.to.portId)) return;
  if (target.type === 'PWM' && ['in', 'duty'].includes(wire.to.portId)) {
    // 数值端口和实例输出已在 compileCircuitPwm 中按实际来源校验。
    return;
  }
  throw new Error(`${target.id}.${wire.to.portId} 不是有效的仪器输入。`);
}

function applyInstrumentEdit(doc: SchematicDocument, command: CanvasCommand): SchematicDocument {
  if (isWiringV2(doc)) return editWired(doc, command);
  doc = importController(doc);
  const diagram = instrumentDiagram(doc);
  const applied = command.apply(diagram);
  if (applied === diagram) return doc;
  const candidate = ensureDocumentView(applied);
  const nativeIds = new Set(doc.components?.map(c => c.id));
  for (const c of candidate.components ?? []) {
    if (c.type !== 'MeasurementProbe' && !instrument(c.type)) nativeIds.add(c.id);
  }
  const controller = legacyControllerInterface(doc);
  // 数值输入只允许一个驱动。新连线在同一历史命令中替换旧连线。
  if (isCoupled(doc) && candidate.components?.some(c => c.type === 'PWM')) {
    throw new Error('联合实验的 PWM 与控制端口须在仿真设置的联合绑定中配置。');
  }
  const inputs = new Map<string, ConnectionDecl>();
  for (const wire of candidate.connections ?? []) {
    const id = endpointId(wire.to);
    if (controller && id === controller.id && wire.to.portId === controller.input &&
        !candidate.components?.some(c => c.id === endpointId(wire.from) && c.type === 'MeasurementProbe')) {
      throw new Error('原生控制器的电压输入需要电压表输出。');
    }
    if (controller && id === 'self' && [controller.feedback, controller.command].includes(wire.to.portId)) {
      throw new Error('请直接连接控制器或 PWM，不要接入原生文件的内部端口。');
    }
    if ((id === controller?.id && wire.to.portId === controller.input) || (['in', 'duty'].includes(wire.to.portId) &&
        candidate.components?.some(c => c.id === id && c.type === 'PWM'))) inputs.set(id, wire);
  }
  const selected = (candidate.connections ?? []).filter(w => {
    const last = inputs.get(endpointId(w.to));
    return !last || last === w || last.to.portId !== w.to.portId && !['in', 'duty'].includes(w.to.portId);
  });
  const { probes, remaining, observations } = splitProbeWires(candidate.components ?? [], selected, nativeIds, false, controller);
  const drive = compileController(doc, { ...candidate, connections: remaining });
  const compiled = compileCircuitPwm(doc, drive);
  const edited = compileLoads(doc, bindTerminals(doc, compiled, selected));
  const used = new Set(['self', ...(edited.instances ?? []).map(i => i.instanceId)]);
  const local = new Map<string, ComponentDecl>();
  const components: ComponentDecl[] = [];
  for (const c of edited.components ?? []) {
    if (!c.id || used.has(c.id)) throw new Error(`元件标识「${c.id}」无效或重复。`);
    used.add(c.id);
    // 既有模型即便含同名类型也不能因为放入仪器而被挪到视图中。
    if (probes.has(c.id)) {
      local.set(c.id, { id: c.id, type: 'MeasurementProbe' });
    } else if (!instrument(c.type) || nativeIds.has(c.id)) {
      components.push(c);
    } else {
      local.set(c.id, c);
    }
  }
  const connections: ConnectionDecl[] = [], wires: ConnectionDecl[] = [];
  const outputs = new Map(local);
  for (const source of compiled.components ?? []) {
    if (instrument(source.type) && !nativeIds.has(source.id)) outputs.set(source.id, source);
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
  if (!isCircuitL1(next)) return next;
  const expanded = instrumentDiagram(next);
  return refreshPlan(syncObservations(syncFeedback(next, expanded), expanded, diagram));
}

/** 先校验再提交历史。同一帧的独立命令仍须基于前一条命令的结果。 */
export function instrumentCommand(doc: SchematicDocument, command: CanvasCommand): CanvasCommand {
  if (doc.kind === 'control') return controlCommand(doc, command);
  if (!nativeBuck(doc) && !isCircuitL1(doc)) return command;
  if (command.category === 'view') return command.withDiagram?.(instrumentDiagram(doc)) ?? command;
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
  if (isWiringV2(doc)) return [];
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
