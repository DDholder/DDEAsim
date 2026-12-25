import type { CanvasViewState, ComponentDecl, ConnectionDecl, InstanceDecl, SchematicDocument } from './types.js';
import { isPowerSwitch } from './portRules.js';

export function isBuckPwm(comp: ComponentDecl | undefined): boolean {
  return comp?.id === 'BuckPWM' && comp.type === 'PWM';
}

// 编辑投影中的电压取样边只读，不是把物理引脚与信号端口短接。
export function isBuckSample(conn: ConnectionDecl, loadId: string, loadPort: 'p' | 'n'): boolean {
  return (conn.from.componentId ?? conn.from.instanceId) === loadId && conn.from.portId === loadPort &&
    (conn.to.componentId ?? conn.to.instanceId) === 'self' && conn.to.portId === 'vout';
}

// 输入可以直连，也可以经过一串普通电阻。按节点走到开关，不依赖电阻极性或元件顺序。
function inputChain(parts: ComponentDecl[], start: string, end: string, forbidden: Set<string>) {
  const chain: ComponentDecl[] = [];
  const visited = new Set<string>();
  let at = start;
  while (at !== end) {
    if (visited.has(at) || forbidden.has(at)) return;
    visited.add(at);
    const candidates = parts.filter(c => c.type === 'R' && c.p && c.n && c !== chain.at(-1) && (c.p === at || c.n === at));
    if (candidates.length !== 1) return;
    const r = candidates[0];
    chain.push(r);
    at = (r.p === at ? r.n : r.p)!;
  }
  if (!forbidden.has(end)) return chain;
}

// 仅在编辑中用原节点识别尚未接完的器件角色，校验、分析和求解均使用真实节点。
export function buckStage(doc: SchematicDocument, editing = false) {
  if (doc.kind !== 'circuit') return;
  const parts = doc.components ?? [];
  const stage = resolveStage(parts);
  const aliases = doc.view?.splitNodes;
  if (stage || !editing || !aliases) return stage;
  return resolveStage(parts.map(c => ({ ...c, p: c.p && (aliases[c.p] ?? c.p), n: c.n && (aliases[c.n] ?? c.n) })));
}

function resolveStage(parts: ComponentDecl[]) {
  const one = (predicate: (c: ComponentDecl) => boolean) => {
    const matches = parts.filter(predicate);
    return matches.length === 1 ? matches[0] : undefined;
  };
  const supply = one(c => c.type === 'Voltage' && c.n === '0');
  if (!supply?.p || supply.p === '0') return;
  const gate = one(c => isPowerSwitch(c.type));
  if (!gate?.p || !gate.n || gate.n === '0' || gate.n === supply.p) return;
  // 新支路只接好一端时，原有闭环仍应可见；完整但不并联的电感则不能当成同一级。
  const coils = parts.filter(c => c.type === 'L' && c.p === gate.n && c.n);
  const coil = coils[0];
  if (!coil?.n || [supply.p, gate.n, '0'].includes(coil.n) || coils.some(c => c.n !== coil.n)) return;
  const inputResistors = inputChain(parts, supply.p, gate.p, new Set(['0', gate.n, coil.n]));
  if (!inputResistors) return;
  const diode = one(c => c.type === 'Diode' && c.p === '0' && c.n === gate.n);
  const cap = parts.find(c => c.type === 'C' && c.p === coil.n && c.n === '0');
  const loads = parts.filter(c => (c.type === 'R' || c.type === 'VariableResistor') &&
    ((c.p === coil.n && c.n === '0') || (c.p === '0' && c.n === coil.n)));
  const load = loads.find(c => c.id === 'load') ?? loads.find(c => c.p === coil.n) ?? loads[0];
  const ground = one(c => c.type === 'Ground' && (!c.gnd || c.gnd === '0'));
  if (!diode || !cap || !load) return;
  const loadPort: 'p' | 'n' = load.p === coil.n ? 'p' : 'n';
  return { supply, gate, coil, diode, cap, load, loadPort, ground, inputResistors };
}

export function isPiExperiment(doc: SchematicDocument): boolean {
  const workload = doc.experiment?.workload as { kind?: string; mode?: string } | undefined;
  return doc.kind === 'circuit' && workload?.kind === 'buck-g1' && workload.mode === 'pi';
}

// 外部工程不内嵌子工程端口时，仅使用固定 G1 PI 接口约定。实际连线仍只取自 connections，
// 不回填实例、不覆盖显式声明，也不为通用未知子工程推断端口。
export function displayInstance(doc: SchematicDocument, inst: InstanceDecl): InstanceDecl {
  if (inst.ports || !isPiExperiment(doc) || inst.targetProjectId !== 'buck-pi') return inst;
  const clockId = doc.clocks?.[0]?.clockId ?? 'sample';
  return { ...inst, ports: [
    { portId: 'vout', name: '输出电压', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: 'V', clockId },
    { portId: 'duty', name: '占空比', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', clockId },
  ] };
}

export function layoutPowerStage(doc: SchematicDocument, view: CanvasViewState): boolean {
  const stage = buckStage(doc);
  if (!stage) return false;
  const { supply, gate, coil, diode, cap, load, ground } = stage;
  view.components[supply.id] ??= { x: 80, y: 180 };
  view.components[gate.id] ??= { x: 200, y: 100 };
  view.components[diode.id] ??= { x: 320, y: 180, rotation: 270 };
  view.components[coil.id] ??= { x: 420, y: 100 };
  view.components[cap.id] ??= { x: 520, y: 180 };
  view.components[load.id] ??= { x: 660, y: 180, rotation: stage.loadPort === 'p' ? 90 : 270 };
  if (ground) view.components[ground.id] ??= { x: 320, y: 300 };
  for (const p of doc.ports ?? []) {
    if (p.kind !== 'signal') continue;
    if (p.direction === 'input' && p.portId === gate.drive) view.ports[p.portId] ??= { x: 200, y: 380 };
    if (p.direction === 'output' && p.portId === 'vout') view.ports[p.portId] ??= { x: 780, y: 380 };
  }
  if (doc.instances?.length === 1) {
    // 反馈从右向左，旋转实例同时改变真实命中端口，不旋转文字。
    view.instances[doc.instances[0].instanceId] ??= { x: 480, y: 380, rotation: 180 };
  }
  return true;
}
