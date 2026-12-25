import type { ComponentDecl, ConnectionDecl, ConnectionEndpoint, SchematicDocument } from '@ddea/canvas';
import { endpointId } from './signals.js';

const passive = new Set(['R', 'VariableResistor', 'L', 'C']);
const pin = (p: ConnectionEndpoint) => p.portId === 'p' || p.portId === 'n';

// 模型的 p/n 保存真实节点。布局仅记住用户在同一网上点了哪个端子，不能改变电气连接。
function validLinks(doc: SchematicDocument) {
  const parts = new Map(doc.components?.map(c => [c.id, c]));
  return (doc.view?.terminalLinks ?? []).filter(w => {
    if (!w?.id || !w.from || !w.to || !pin(w.from) || !pin(w.to)) return false;
    const a = parts.get(endpointId(w.from)), b = parts.get(endpointId(w.to));
    return a && b && passive.has(b.type) && a[w.from.portId] && a[w.from.portId] === b[w.to.portId];
  });
}

export function projectTerminals(doc: SchematicDocument): SchematicDocument {
  if (!Array.isArray(doc.view?.terminalLinks)) return doc;
  const links = validLinks(doc).filter(link => !doc.connections?.some(w => w.id === link.id));
  return links.length ? { ...doc, connections: [...(doc.connections ?? []), ...links] } : doc;
}

export function bindTerminals(raw: SchematicDocument, edited: SchematicDocument): SchematicDocument {
  if (!raw.instances?.length || !edited.view) return edited;
  const original = new Set(raw.connections ?? []);
  const remaining = new Set(edited.connections);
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
    if (remaining.delete(w)) links.push(w);
    else {
      const target = parts.get(endpointId(w.to));
      if (target) replace(target, w.to.portId);
    }
  }
  for (const w of remaining) {
    if (original.has(w) || !pin(w.from) || !pin(w.to)) continue;
    const a = parts.get(endpointId(w.from)), b = parts.get(endpointId(w.to));
    if (!a || !b) continue;
    const [from, to, source, target] = a[w.from.portId] ? [w.from, w.to, a, b] : [w.to, w.from, b, a];
    const bound = source[from.portId];
    let node = typeof bound === 'string' ? bound : undefined;
    const other = target[to.portId];
    if (typeof node === 'string' && typeof other === 'string' && other) {
      // 插入的器件移除后，允许两侧重新并为原节点；不允许把仍接在两侧的元件短掉。
      const origin = aliases[node] ?? node;
      if (node === other || origin !== (aliases[other] ?? other) || [...parts.values()].some(c =>
          (c.p === node && c.n === other) || (c.p === other && c.n === node))) {
        throw new Error('两端均已有节点，请先断开新支路，不能直接短接两个已绑定的端子。');
      }
      const [keep, drop] = other === origin ? [other, node] : [node, other];
      for (const c of parts.values()) {
        if (c.p === drop) replace(c, 'p', keep);
        if (c.n === drop) replace(parts.get(c.id)!, 'n', keep);
      }
      delete aliases[drop];
      remaining.delete(w);
      continue;
    }
    if (!passive.has(target.type)) throw new Error('目前支持将电阻、电感、电容的新支路接到已有节点。');
    if (typeof node !== 'string' || !node) {
      if (!passive.has(source.type)) throw new Error('请选择有效的电气端子。');
      let n = 1;
      const used = new Set([...parts.values()].flatMap(c => [c.p, c.n]));
      while (used.has(`node_${n}`)) n++;
      node = `node_${n}`;
      replace(source, from.portId, node);
    }
    replace(target, to.portId, node);
    links.push({ ...w, from, to });
    remaining.delete(w);
  }
  if (links.length) edited.view.terminalLinks = links;
  else delete edited.view.terminalLinks;
  if (Object.keys(aliases).length) edited.view.splitNodes = aliases;
  else delete edited.view.splitNodes;
  return { ...edited, components: edited.components?.map(c => parts.get(c.id)!), connections: [...remaining] };
}
