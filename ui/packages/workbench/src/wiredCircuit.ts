import {
  electricalField, electricalNode, ensureDocumentView, physicalBindings,
  type CanvasCommand, type ComponentDecl, type ConnectionDecl, type PortDecl, type SchematicDocument,
} from '@ddea/canvas';
import { circuitTarget } from './circuitExperiment.js';
import { referenceIssue } from './circuitReferences.js';
import { endpointId, measuredOutputs } from './signals.js';
import { bindTerminals, projectTerminals } from './terminalLinks.js';
import { voltagePair } from './voltageProbe.js';
import { compileWiredSignals, wiredSignalId } from './wiredSignals.js';

type Wiring = {
  components: ComponentDecl[];
  connections: ConnectionDecl[];
  interfaces?: { instanceId: string; ports: PortDecl[] }[];
};
export type AnalysisInputs = { id: string; input: string; load: string; loss?: string };

export function newWiredCircuit(model: SchematicDocument): SchematicDocument {
  const doc = circuitTarget(model);
  return { ...doc, experiment: { ...doc.experiment, wiringVersion: 2 } };
}

/** 求解网表保留原生电气器件。信号块和仪器属于模型，删除整个视图仍可恢复。 */
function authored(doc: SchematicDocument): SchematicDocument {
  const graph = doc.experiment?.wiring as Wiring | undefined;
  if (!graph) return doc;
  if (!Array.isArray(graph.components) || !Array.isArray(graph.connections)) throw new Error('工程信号接线表损坏。');
  if (graph.interfaces?.length) {
    const cached = ensureDocumentView(doc).view!;
    const instancePorts = Object.fromEntries(graph.interfaces.map(({ instanceId, ports }) => [instanceId, ports]));
    doc = { ...doc, view: { ...cached, instancePorts } };
  }
  const originals = new Map(graph.components.map(c => [c.id, c]));
  const components = (doc.components ?? []).map(c => {
    const original = originals.get(c.id);
    if (!original) return c;
    originals.delete(c.id);
    return { ...original, p: c.p, n: c.n };
  });
  components.push(...originals.values());
  return { ...doc, components, connections: [...(doc.connections ?? []), ...graph.connections] };
}

export function wiredDiagram(doc: SchematicDocument): SchematicDocument {
  return projectTerminals(authored(doc));
}

export function wiredScopeIds(diagram: SchematicDocument, scopeId?: string) {
  return measuredOutputs(diagram, scopeId, endpoint => wiredSignalId(diagram, endpoint));
}

export function analysisInputs(diagram: SchematicDocument): AnalysisInputs[] {
  return (diagram.components ?? []).filter(c => c.type === 'SystemAnalysis').map(c => {
    const get = (pin: string) => {
      const wire = diagram.connections?.find(w => endpointId(w.to) === c.id && w.to.portId === pin);
      return wire && wiredSignalId(diagram, wire.from);
    };
    const input = get('input'), load = get('load'), loss = get('loss');
    if (!input || !load) throw new Error(`整机分析 ${c.id} 需要接入输入和负载功率。`);
    return { id: c.id, input, load, ...(loss && { loss }) };
  });
}

function withoutProgram(doc: SchematicDocument): SchematicDocument {
  const experiment = { ...doc.experiment };
  for (const field of ['wiring', 'controls', 'drives', 'signalBindings', 'observations', 'measurementPlan']) delete experiment[field];
  return { ...doc, experiment };
}

function freeze(source: SchematicDocument) {
  const base = withoutProgram(source);
  const diagram = projectTerminals(base);
  const used = new Set(['self', ...(diagram.instances ?? []).map(i => i.instanceId)]);
  for (const c of diagram.components ?? []) {
    if (!c.id || used.has(c.id)) throw new Error(`元件标识「${c.id}」无效或重复。`);
    used.add(c.id);
    const missing = physicalBindings(c).find(p => !electricalNode(c, p.portId));
    if (missing) throw new Error(`元件 ${c.id} 的电气端子 ${missing.portId} 未连接。`);
    if (c.type === 'MeasurementProbe') voltagePair(diagram, c.id);
    const problem = c.controlMode === 'wired' ? undefined : referenceIssue(diagram, c);
    if (problem) throw new Error(problem);
  }
  const native = compileWiredSignals(diagram);
  const channels = new Set(wiredScopeIds(diagram));
  const groups = analysisInputs(diagram);
  const compiled = new Map(native.components?.map(c => [c.id, c]));
  const components = (base.components ?? []).filter(c => {
    const output = compiled.get(c.id);
    return !output || c.type !== output.type || c.controlMode === 'wired' || output.signalControl !== undefined;
  }).sort((a, b) => Number(compiled.has(b.id)) - Number(compiled.has(a.id))).map(c => {
    if (!compiled.has(c.id)) return c;
    const config = { ...c };
    delete config.p;
    delete config.n;
    return config;
  });
  const connections = (base.connections ?? []).filter(w =>
    !native.connections?.some(a => a === w || (a.id && a.id === w.id)));
  const interfaces = (base.instances ?? []).flatMap(i => {
    const ports = base.view?.instancePorts?.[i.instanceId] ?? i.ports;
    return ports?.length ? [{ instanceId: i.instanceId, ports }] : [];
  });
  const wiring: Wiring = { components, connections, ...(interfaces.length && { interfaces }) };
  return { ...native, experiment: { ...native.experiment, wiringVersion: 2, wiring,
    measurementPlan: { version: 1, channels: [...channels], analysis: false, ...(groups.length && { groups }) } } };
}

export function freezeWired(doc: SchematicDocument): SchematicDocument {
  const next = freeze(authored(doc));
  return JSON.stringify(next) === JSON.stringify(doc) ? doc : next;
}

/** 未完成接线仍可保存草稿，但不保留可能已过时的上一版可执行网表。 */
export function refreshWired(doc: SchematicDocument): SchematicDocument {
  try { return freezeWired(doc); }
  catch { return doc.experiment?.wiring ? withoutProgram(authored(doc)) : doc; }
}

export function editWired(doc: SchematicDocument, command: CanvasCommand): SchematicDocument {
  const previous = withoutProgram(authored(doc));
  const before = projectTerminals(previous);
  const applied = command.apply(before);
  if (applied === before) return doc;
  const candidate = ensureDocumentView(applied);
  const parts = new Map(candidate.components?.map(c => [c.id, c]));
  const physical: ConnectionDecl[] = [], signals: ConnectionDecl[] = [];
  for (const edge of candidate.connections ?? []) {
    const a = parts.get(endpointId(edge.from)), b = parts.get(endpointId(edge.to));
    const from = electricalField(a, edge.from.portId), to = electricalField(b, edge.to.portId);
    if (from && to) physical.push(edge);
    else if (a?.type === 'MeasurementProbe' && ['p', 'n'].includes(edge.from.portId)) {
      signals.push({ ...edge, from: edge.to, to: edge.from });
    } else signals.push(edge);
  }
  const bound = bindTerminals(previous, { ...candidate, connections: physical }, candidate.connections);
  return refreshWired({ ...bound, connections: [...(bound.connections ?? []), ...signals] });
}
