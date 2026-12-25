import {
  canRejoinNodes, getComponentTypeDescriptor, hasControlVoltage, isMeasurementProbeComponent, resolveComponentPorts,
  type ComponentDecl, type ConnectionDecl, type ConnectionEndpoint, type SchematicDocument,
} from '@ddea/canvas';
import { endpointId } from './signals.js';

// 旧网表只用 p/n 表示功率支路。根据实际端口判断可写性，不把观察器、数值端或未知类型降格成电阻。
const pin = (p: ConnectionEndpoint) => ['p', 'n', 'gnd', 'controlP', 'controlN'].includes(p.portId);
function writablePin(c: ComponentDecl, p: ConnectionEndpoint): boolean {
  const descriptor = getComponentTypeDescriptor(c.type);
  if (!descriptor?.ports || isMeasurementProbeComponent(c)) return false;
  const physical = (port: { portId: string; kind: string }) => port.portId === p.portId && port.kind === 'physical';
  if (hasControlVoltage(c)) return resolveComponentPorts(c).some(({ port }) => physical(port));
  return (p.portId !== 'gnd' || !!descriptor.isGround) && descriptor.ports.some(physical) &&
    (!c.ports?.length || c.ports.some(physical));
}
const nodeOf = (c: ComponentDecl, p: ConnectionEndpoint) => c[p.portId] ?? (p.portId === 'gnd' ? '0' : undefined);
const linkKey = (w: ConnectionDecl) => JSON.stringify([
  w.id, endpointId(w.from), w.from.portId, endpointId(w.to), w.to.portId,
]);

// 模型的 p/n 保存真实节点。布局仅记住用户在同一网上点了哪个端子，不能改变电气连接。
function validLinks(doc: SchematicDocument) {
  const parts = new Map(doc.components?.map(c => [c.id, c]));
  const ids = new Set(doc.connections?.map(c => c.id));
  const links = doc.view?.terminalLinks;
  if (!Array.isArray(links)) return [];
  return links.filter(w => {
    if (!w?.id || !w.from || !w.to || !pin(w.from) || !pin(w.to)) return false;
    const a = parts.get(endpointId(w.from)), b = parts.get(endpointId(w.to));
    if (!a || !b || ids.has(w.id) || !writablePin(a, w.from) || !writablePin(b, w.to) ||
        w.to.portId === 'gnd' || !nodeOf(a, w.from) || nodeOf(a, w.from) !== b[w.to.portId]) return false;
    ids.add(w.id);
    return true;
  });
}

export function projectTerminals(doc: SchematicDocument): SchematicDocument {
  if (!Array.isArray(doc.view?.terminalLinks)) return doc;
  const links = validLinks(doc);
  return links.length ? { ...doc, connections: [...(doc.connections ?? []), ...links] } : doc;
}

export function bindTerminals(raw: SchematicDocument, edited: SchematicDocument, wiring = edited.connections): SchematicDocument {
  const free = (raw.experiment?.workload as { kind?: string })?.kind === 'circuit-l1';
  if ((!free && !raw.instances?.length) || !edited.view) return edited;
  const original = new Set(raw.connections?.map(linkKey));
  const remaining = new Set(edited.connections);
  const byKey = new Map([...remaining].map(w => [linkKey(w), w]));
  const links: ConnectionDecl[] = [];
  const parts = new Map(edited.components?.map(c => [c.id, c]));
  const aliases = { ...edited.view.splitNodes };
  const replace = (c: ComponentDecl, name: string, node?: string) => {
    const next = { ...c };
    if (node) next[name] = node;
    else delete next[name];
    parts.set(c.id, next);
  };
  for (const w of validLinks(raw)) {
    const kept = byKey.get(linkKey(w));
    if (kept && remaining.delete(kept)) links.push(kept);
    else {
      const target = parts.get(endpointId(w.to));
      // 删除手工布线的起点后，仍带有其他支路或表笔的端子可以成为新的起点。
      // 改接到其他端子的旧线则沿用下面的解绑、重绑流程。
      if (target && !parts.has(endpointId(w.from)) && !wiring?.some(c => c.id === w.id) &&
          wiring?.some(c => [c.from, c.to].some(p => endpointId(p) === target.id && p.portId === w.to.portId))) continue;
      if (target) replace(target, w.to.portId);
    }
  }
  for (const w of remaining) {
    if (original.has(linkKey(w)) || !pin(w.from) || !pin(w.to)) continue;
    const a = parts.get(endpointId(w.from)), b = parts.get(endpointId(w.to));
    if (!a || !b) continue;
    if (!writablePin(a, w.from) || !writablePin(b, w.to)) {
      throw new Error(`请检查 ${a.id}.${w.from.portId} 与 ${b.id}.${w.to.portId} 的电气端口定义。`);
    }
    const [from, to, source, target] = nodeOf(a, w.from) ? [w.from, w.to, a, b] : [w.to, w.from, b, a];
    const bound = nodeOf(source, from);
    let node = typeof bound === 'string' ? bound : undefined;
    const other = nodeOf(target, to);
    if (typeof node === 'string' && typeof other === 'string' && other) {
      // 插入的器件移除后，允许两侧重新并为原节点；不允许把仍接在两侧的元件短掉。
      const origin = aliases[node] ?? node;
      if (!canRejoinNodes(aliases, node, other, parts.values(), free)) {
        throw new Error('两端均已有节点，请先断开新支路，不能直接短接两个已绑定的端子。');
      }
      const [keep, drop] = other === '0' || (node !== '0' && other === origin) ? [other, node] : [node, other];
      for (const c of parts.values()) {
        if (c.type === 'Mutual') continue;
        if (c.p === drop) replace(c, 'p', keep);
        if (c.n === drop) replace(parts.get(c.id)!, 'n', keep);
        if (free && c.controlP === drop) replace(parts.get(c.id)!, 'controlP', keep);
        if (free && c.controlN === drop) replace(parts.get(c.id)!, 'controlN', keep);
      }
      if (free && to.portId !== 'gnd' && from.portId !== 'gnd') links.push({ ...w, from, to });
      delete aliases[drop];
      remaining.delete(w);
      continue;
    }
    if (typeof node !== 'string' || !node) {
      let n = 1;
      const used = new Set([...parts.values()].flatMap(c => [c.p, c.n, c.controlP, c.controlN]));
      while (used.has(`node_${n}`)) n++;
      node = `node_${n}`;
      replace(source, from.portId, node);
    }
    replace(parts.get(target.id)!, to.portId, node);
    links.push({ ...w, from, to });
    remaining.delete(w);
  }
  const view = { ...edited.view };
  if (links.length) view.terminalLinks = links;
  else delete view.terminalLinks;
  if (Object.keys(aliases).length) view.splitNodes = aliases;
  else delete view.splitNodes;
  return { ...edited, view, components: edited.components?.map(c => parts.get(c.id)!), connections: [...remaining] };
}
