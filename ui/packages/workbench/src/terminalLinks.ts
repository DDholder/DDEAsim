import {
  canRejoinNodes, electricalField, electricalNode, isWiringV2, physicalBindings,
  type ComponentDecl, type ConnectionDecl, type ConnectionEndpoint, type SchematicDocument,
} from '@ddea/canvas';
import { endpointId } from './signals.js';
import { rebindElectricalTags, restoreElectricalTags } from './electricalTags.js';

const linkKey = (w: ConnectionDecl) => JSON.stringify([
  w.id, endpointId(w.from), w.from.portId, endpointId(w.to), w.to.portId,
]);

// 模型端子保存真实节点。布局仅记住用户在同一网上点了哪个端子，不能改变电气连接。
function validLinks(doc: SchematicDocument) {
  const v2 = isWiringV2(doc);
  const parts = new Map(doc.components?.map(c => [c.id, c]));
  const ids = new Set(doc.connections?.map(c => c.id));
  const links = doc.view?.terminalLinks;
  if (!Array.isArray(links)) return [];
  return links.filter(w => {
    if (!w?.id || !w.from || !w.to) return false;
    const a = parts.get(endpointId(w.from)), b = parts.get(endpointId(w.to));
    const node = electricalNode(a, w.from.portId, v2);
    if (ids.has(w.id) || w.to.portId === 'gnd' || !node || node !== electricalNode(b, w.to.portId, v2)) return false;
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
  // 先在局部网络上完成普通接线，再合并标签。否则新增分支会记住临时合并的节点，拆标签后仍串线。
  const previous = raw.view?.networkTags, tags = edited.view?.networkTags;
  const before = previous ? restoreElectricalTags(raw, previous) : raw;
  if (!tags || (!tags.pins.length && !tags.bindings.length)) return bindLocalTerminals(before, edited, wiring);
  const local = restoreElectricalTags(edited, tags);
  const connected = bindLocalTerminals(before, local, wiring);
  return rebindElectricalTags(connected, tags);
}

function bindLocalTerminals(raw: SchematicDocument, edited: SchematicDocument, wiring = edited.connections): SchematicDocument {
  const v2 = isWiringV2(edited);
  const free = v2 || (raw.experiment?.workload as { kind?: string })?.kind === 'circuit-l1';
  if ((!free && !raw.instances?.length) || !edited.view) return edited;
  const original = new Set(raw.connections?.map(linkKey));
  const remaining = new Set(edited.connections);
  const byKey = new Map([...remaining].map(w => [linkKey(w), w]));
  const links: ConnectionDecl[] = [];
  const parts = new Map(edited.components?.map(c => [c.id, c]));
  const aliases = { ...edited.view.splitNodes };
  const nodeOf = (c: ComponentDecl, p: ConnectionEndpoint) => electricalNode(c, p.portId, v2);
  const replace = (c: ComponentDecl, portId: string, node?: string) => {
    const name = electricalField(c, portId, v2);
    if (!name || name === 'gnd') return;
    const next = { ...c };
    if (node) next[name] = node;
    else delete next[name];
    parts.set(c.id, next);
  };
  for (const w of validLinks(raw)) {
    const kept = byKey.get(linkKey(w));
    if (kept && remaining.delete(kept)) links.push(kept);
    else {
      // 在器件正端串入电流表时，保留外侧支路的边标识。接替端必须仍属于原节点。
      const moved = v2 && [...remaining].find(c => c.id === w.id);
      if (moved) {
        const from = electricalNode(parts.get(endpointId(moved.from)), moved.from.portId, v2);
        const to = electricalNode(parts.get(endpointId(moved.to)), moved.to.portId, v2);
        const prior = electricalNode(raw.components?.find(c => c.id === endpointId(w.from)), w.from.portId, v2);
        if (from && from === to && from === prior && moved.to.portId !== 'gnd') {
          remaining.delete(moved);
          links.push(moved);
          continue;
        }
      }
      const target = parts.get(endpointId(w.to));
      // 串表切开整条母线时，旧的跨断口连线已由 rewireOpenNets 删除。
      // 同一侧所有端子已获得新节点，不能再把其中一个旧目标端子清空。
      const source = parts.get(endpointId(w.from));
      const a = source && nodeOf(source, w.from), b = target && nodeOf(target, w.to);
      const split = (node: string) => aliases[node] && !raw.view?.splitNodes?.[node];
      if (typeof a === 'string' && typeof b === 'string' && a !== b &&
          (split(a) || split(b)) && (aliases[a] ?? a) === (aliases[b] ?? b)) {
        const moved = [...remaining].find(c => c.id === w.id && endpointId(c.to) === target?.id && c.to.portId === w.to.portId);
        const anchor = moved && parts.get(endpointId(moved.from));
        if (moved && anchor && nodeOf(anchor, moved.from) === b) {
          remaining.delete(moved);
          links.push(moved);
        }
        continue;
      }
      // 删除手工布线的起点后，仍带有其他支路或表笔的端子可以成为新的起点。
      // 改接到其他端子的旧线则沿用下面的解绑、重绑流程。
      if (target && !parts.has(endpointId(w.from)) && !wiring?.some(c => c.id === w.id) &&
          wiring?.some(c => [c.from, c.to].some(p => endpointId(p) === target.id && p.portId === w.to.portId))) continue;
      if (target) replace(target, w.to.portId);
    }
  }
  for (const w of remaining) {
    if (original.has(linkKey(w))) continue;
    const a = parts.get(endpointId(w.from)), b = parts.get(endpointId(w.to));
    if (!a || !b) continue;
    if (!electricalField(a, w.from.portId, v2) || !electricalField(b, w.to.portId, v2)) {
      // 信号连接和电压表的观察边由各自的图保存，不得改写电气节点。
      if (v2 || ![w.from, w.to].every(ep => ['p', 'n', 'gnd', 'controlP', 'controlN'].includes(ep.portId))) continue;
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
        for (const { portId, field } of physicalBindings(c, v2)) {
          if (c[field] === drop) replace(parts.get(c.id)!, portId, keep);
        }
      }
      if (free && to.portId !== 'gnd' && from.portId !== 'gnd') links.push({ ...w, from, to });
      delete aliases[drop];
      remaining.delete(w);
      continue;
    }
    if (typeof node !== 'string' || !node) {
      let n = 1;
      const used = new Set([...parts.values()].flatMap(c => physicalBindings(c, v2).map(b => c[b.field])));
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
