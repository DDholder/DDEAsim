import type { ComponentDecl, SchematicDocument } from './types.js';
import { isPowerSwitch } from './portRules.js';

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

// 供旧文件导入和降压级专用分析使用。画布、接线及通用电路校验均不依赖功率级形状。
export function buckStage(doc: SchematicDocument, editing = false) {
  if (doc.kind !== 'circuit') return;
  const parts = doc.components ?? [];
  const stepTarget = (doc.experiment?.step as { component?: string } | undefined)?.component;
  const stage = resolveStage(parts, stepTarget);
  const aliases = doc.view?.splitNodes;
  if (stage || !editing || !aliases) return stage;
  return resolveStage(parts.map(c => ({ ...c, p: c.p && (aliases[c.p] ?? c.p), n: c.n && (aliases[c.n] ?? c.n) })), stepTarget);
}

function resolveStage(parts: ComponentDecl[], stepTarget?: string) {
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
  const load = loads.find(c => c.id === stepTarget) ?? loads.find(c => c.p === coil.n) ?? loads[0];
  const ground = one(c => c.type === 'Ground' && (!c.gnd || c.gnd === '0'));
  if (!diode || !cap || !load) return;
  const loadPort: 'p' | 'n' = load.p === coil.n ? 'p' : 'n';
  return { supply, gate, coil, diode, cap, load, loadPort, ground, inputResistors };
}
