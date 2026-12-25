import {
  ensureDocumentView, type CanvasCommand, type ComponentDecl, type ConnectionDecl, type SchematicDocument,
} from '@ddea/canvas';
import { endpointId, freezeSource, isSignalSource, sampleSignal, validateSignal } from './signals.js';

export function signalSources(doc: SchematicDocument): ComponentDecl[] {
  const signals = doc.experiment?.signals;
  return Array.isArray(signals) ? signals.filter(s => s && typeof s.id === 'string' &&
    isSignalSource(s.type)) : [];
}

function wire(source: string, target: string): ConnectionDecl {
  return { id: `resistance:${target}`, from: { instanceId: source, portId: 'out' },
    to: { instanceId: target, portId: 'resistance' } };
}

function stepId(doc: SchematicDocument, target: string) {
  const ids = new Set(['self', ...(doc.components ?? []).map(c => c.id),
    ...signalSources(doc).map(s => s.id),
    ...(doc.instances ?? []).map(i => i.instanceId), ...(doc.view?.instruments?.components ?? []).map(c => c.id)]);
  let id = `Step_${target}`;
  while (ids.has(id)) id += '_';
  return id;
}

function legacyLoad(doc: SchematicDocument) {
  const step = doc.experiment?.step as { time: number; component: string; value: number } | undefined;
  if (!step) return;
  const part = doc.components?.find(c => c.type === 'R' && c.id === step.component);
  if (!part || typeof part.value !== 'number') return;
  const source = { id: stepId(doc, part.id), type: 'Step', stepTime: step.time,
    initialValue: part.value, finalValue: step.value };
  return { part, source };
}

function variable(part: ComponentDecl, id?: string): ComponentDecl {
  const result: ComponentDecl = { ...part, type: 'VariableResistor' };
  delete result.value;
  if (id) result.resistanceSource = id;
  else delete result.resistanceSource;
  return result;
}

function placeSource(doc: SchematicDocument, target: string, source: string) {
  const view = doc.view!;
  const p = view.components[target];
  if (!p || view.components[source]) return;
  const angle = (p.rotation ?? 0) * Math.PI / 180;
  view.components[source] = { x: Math.round(p.x + Math.sin(angle) * 160),
    y: Math.round(p.y - Math.cos(angle) * 160), rotation: ((p.rotation ?? 0) + 90) % 360 };
}

/** 旧工况在打开时也必须可见。仅展开编辑图，不就地迁移文件、修改摘要或写回视图中的数值。 */
export function projectLoads(doc: SchematicDocument): SchematicDocument {
  const old = legacyLoad(doc);
  const sources = signalSources(doc);
  if (old) sources.push(old.source);
  if (!sources.length || sources.every(s => doc.components?.some(c => c.id === s.id))) return doc;
  const result = ensureDocumentView(doc);
  const parts = (doc.components ?? []).map(c => c === old?.part ? variable(c, old.source.id) : c);
  result.components = [...parts, ...sources];
  result.connections = [...(doc.connections ?? [])];
  for (const part of parts) {
    const id = part.resistanceSource;
    if (part.type !== 'VariableResistor' || typeof id !== 'string' || !sources.some(s => s.id === id)) continue;
    result.connections.push(wire(id, part.id));
    placeSource(result, part.id, id);
  }
  return result;
}

export function resistanceError(source: ComponentDecl, endTime?: number, legacyTicks = false): string | undefined {
  const positive = (n: unknown) => typeof n === 'number' && Number.isFinite(n) && n > 0;
  if (!isSignalSource(source.type)) return '阻值输入需要可求值的数值信号。';
  const error = validateSignal(source);
  if (error) return error;
  if (source.type === 'Step') {
    const time = source.stepTime;
    const ticks = Number(time) * 1e7;
    if (typeof time !== 'number' || !Number.isFinite(time) || time < 0) return '阶跃时间须为非负有限数。';
    if (legacyTicks && (!Number.isSafeInteger(Math.round(ticks)) || Math.abs(ticks - Math.round(ticks)) > 1e-8)) {
      return '旧版记录的阶跃时间须按 100 ns 对齐。';
    }
    if (!positive(source.initialValue) || !positive(source.finalValue)) return '可变电阻的阶跃初值和终值必须都大于 0 Ω。';
  } else {
    try {
      if (!positive(sampleSignal(source, 0))) return '电阻必须为正值，当前信号在 0 s 时不大于 0 Ω。';
      if (endTime && source.type === 'Ramp' && !positive(sampleSignal(source, endTime))) {
        return '斜坡会使阻值降至 0 Ω 或以下，请调整斜率或停止时间。';
      }
    } catch (error) { return String(error); }
  }
}

export function loadError(doc: SchematicDocument): string | undefined {
  const target = (doc.experiment?.workload as { kind?: string })?.kind;
  if (target !== 'buck-g1' && target !== 'circuit-l1') return;
  const sources = signalSources(doc);
  for (const part of doc.components ?? []) {
    if (target === 'buck-g1' && ['R', 'VariableResistor', 'L', 'C'].includes(part.type) && (!part.p || !part.n)) {
      return `请将 ${part.id} 的两个电气端子接到相应节点，或移除未接入的元件。`;
    }
    if (part.type !== 'VariableResistor') continue;
    const signal = sources.find(s => s.id === part.resistanceSource);
    if (!signal) return `请将数值信号接到 ${part.id} 的阻值输入端，或双击它改回普通电阻。`;
    const error = resistanceError(signal, Number(doc.experiment?.endTime), target === 'buck-g1');
    if (error) return error;
  }
}

/** 以显式接线决定参与求解的信号源。一个源可以同时驱动多个电阻和示波器。 */
export function compileLoads(raw: SchematicDocument, edited: SchematicDocument): SchematicDocument {
  const parts = edited.components ?? [];
  const loads = new Set(parts.filter(c => c.type === 'VariableResistor').map(c => c.id));
  const old = legacyLoad(raw);
  if (!loads.size && !old && !raw.experiment?.signals) return edited;
  const legacyTicks = (raw.experiment?.workload as { kind?: string })?.kind === 'buck-g1';
  const bindings = new Map<string, string>();
  const connections = (edited.connections ?? []).filter(w => {
    const target = endpointId(w.to);
    if (!loads.has(target) || w.to.portId !== 'resistance') return true;
    const from = endpointId(w.from);
    const source = parts.find(c => c.id === from);
    if (w.from.portId !== 'out' || !source || !isSignalSource(source.type)) throw new Error('阻值输入需要数值源，当前求解器不能将控制器内部端口作为负载。');
    const error = resistanceError(source, undefined, legacyTicks);
    if (edited.view && w.id && w.id !== `resistance:${target}` && edited.view.wires[w.id]?.tap) {
      edited.view.wires[`resistance:${target}`] = edited.view.wires[w.id];
      delete edited.view.wires[w.id];
    }
    // 允许先接线再设置参数；无效的阻值由 loadError 阻止保存和运行。
    const previous = (old?.source.id === from ? old.source : signalSources(raw).find(s => s.id === from));
    if (error && previous && !resistanceError(previous, undefined, legacyTicks)) throw new Error(`${from}：${error}`);
    bindings.set(target, from);
    return false;
  });
  const used = new Set(bindings.values());
  const signals = parts.filter(c => used.has(c.id)).map(freezeSource);
  const experiment = { ...edited.experiment };
  const original = old && signals.find(s => s.id === old.source.id);
  // 普通阶跃与显式可变电阻允许并存。更改旧阶跃或共享其信号时，才将它转为独立数值源。
  const preserve = old && original && (!legacyTicks || bindings.size === 1) &&
    bindings.get(old.part.id) === original.id && [...bindings.values()].filter(id => id === original.id).length === 1 &&
    original.type === 'Step' && original.stepTime === old.source.stepTime &&
    original.initialValue === old.source.initialValue && original.finalValue === old.source.finalValue;
  if (old && !preserve) delete experiment.step;
  const explicit = preserve ? signals.filter(s => s !== original) : signals;
  if (explicit.length) experiment.signals = explicit;
  else delete experiment.signals;
  const components = parts.filter(c => !used.has(c.id)).map(c => {
    if (!loads.has(c.id)) return c;
    if (preserve && c.id === old.part.id) {
      const restored = { ...old.part, p: c.p, n: c.n };
      if (c.powerRole) restored.powerRole = c.powerRole;
      else delete restored.powerRole;
      return restored;
    }
    return variable(c, bindings.get(c.id));
  });
  return { ...edited, components, connections, experiment };
}

export function initialResistance(doc: SchematicDocument, part: ComponentDecl): number | undefined {
  if (part.type === 'R') {
    const old = legacyLoad(doc);
    return old && old.part.id === part.id && old.source.stepTime === 0 ? old.source.finalValue : part.value;
  }
  const source: ComponentDecl | undefined = (doc.components ?? []).find(c => c.id === part.resistanceSource) ??
    signalSources(doc).find(c => c.id === part.resistanceSource);
  if (source && !resistanceError(source)) return sampleSignal(source, 0);
}

/** 一次历史操作切换负载，不改变原来的电气节点、位置和测量抽头。 */
export function changeResistance(id: string, mode: 'step' | 'variable' | 'fixed', value: number): CanvasCommand {
  let before: SchematicDocument;
  return {
    category: 'model', label: mode === 'fixed' ? '改为普通电阻' : '改为可变电阻',
    apply(doc) {
      before = doc;
      const next = ensureDocumentView(doc);
      const part = doc.components?.find(c => c.id === id);
      if (!part || !['R', 'VariableResistor'].includes(part.type)) throw new Error('请选择要切换的电阻。');
      const updated = variable(part);
      if (mode === 'fixed') {
        if (!(value > 0 && Number.isFinite(value))) throw new Error('电阻值必须大于 0 Ω。');
        updated.type = 'R';
        updated.value = value;
      }
      next.components = doc.components!.map(c => c === part ? updated : c);
      next.connections = (doc.connections ?? []).filter(w => endpointId(w.to) !== id || w.to.portId !== 'resistance');
      delete next.view!.wires[`resistance:${id}`];
      if (mode === 'step') {
        const source = stepId(doc, id);
        next.components.push({ id: source, type: 'Step', initialValue: value, finalValue: value / 2, stepTime: 0.005 });
        next.connections.push(wire(source, id));
        placeSource(next, id, source);
      }
      return next;
    },
    revert: () => before,
  };
}
