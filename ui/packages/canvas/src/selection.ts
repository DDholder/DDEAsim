import { electricalField, isWiringV2, resolveComponentPorts } from './library.js';
import { isBoundaryTag, isNetworkTag } from './tagKind.js';
import { getConnectionId, resolveNodePlacement, withUpdatedView } from './model.js';
import type { CanvasCommand } from './history.js';
import type { ConnectionEndpoint, NodePlacement, Point, SchematicDocument, WireViewLayout } from './types.js';

const owner = (ep: ConnectionEndpoint) => ep.componentId ?? ep.instanceId;
const pathRoot = (path: string) => path.split('/')[0];

function allocate(base: string, used: Set<string>): string {
  let n = 1;
  while (used.has(base + '_' + n)) n++;
  const key = base + '_' + n;
  used.add(key);
  return key;
}

function nodePins(doc: SchematicDocument) {
  return (doc.components ?? []).flatMap(part => resolveComponentPorts(part, undefined, doc.connections).flatMap(p => {
    const pin = electricalField(part, p.port.portId, isWiringV2(doc)) ?? p.port.portId, name = part[pin];
    if (p.role !== 'terminal' || typeof name !== 'string' || !name) return [];
    return [{ part, pin, name }];
  }));
}

/** 只收集当前工程选区的内部引用。剪贴内容不跨工程读入文件，也不接管系统剪贴板。 */
export function copySelection(doc: SchematicDocument, selection: readonly string[]) {
  const selected = new Set(selection);
  const parts = (doc.components ?? []).filter(c => selected.has(c.id));
  const instances = (doc.instances ?? []).filter(i => selected.has(i.instanceId));
  const ids = [...parts.map(c => c.id), ...instances.map(i => i.instanceId)];
  if (!ids.length || new Set(ids).size !== ids.length || ids.length !== selected.size) {
    throw new Error('请选择可复制的元件或子工程实例。根端口和独立线段不能复制。');
  }
  if (doc.view?.openNets?.some(net => net.pins.some(p => ids.some(id => p.key.startsWith('term:' + id + '.'))))) {
    throw new Error('选区包含未接好的断口，请先完成改线。');
  }
  const nodes = ids.map(id => {
    const kind = instances.some(i => i.instanceId === id) ? 'instance' as const : 'component' as const;
    return { kind, id, placement: resolveNodePlacement(doc, kind, id) };
  });
  const wires = (doc.connections ?? []).flatMap((wire, index) =>
    selected.has(owner(wire.from)) && selected.has(owner(wire.to))
      ? [{ wire, layout: doc.view?.wires[getConnectionId(wire, index)] }] : []);
  const overrides = (doc.pathOverrides ?? []).filter(item => selected.has(pathRoot(item.path)));
  return structuredClone({ sourceId: doc.projectId, kind: doc.kind, nodes, parts, instances, wires, overrides });
}

export type CanvasSelection = ReturnType<typeof copySelection>;

export function planPaste(doc: SchematicDocument, source: CanvasSelection, offset: Point) {
  if (source.sourceId !== doc.projectId || source.kind !== doc.kind) throw new Error('请在原工程中粘贴选区。');
  const used = new Set(['self', ...(doc.components ?? []).map(c => c.id), ...(doc.instances ?? []).map(i => i.instanceId)]);
  const ids = new Map(source.nodes.map(n => [n.id, allocate(n.id, used)]));
  const copy = structuredClone(source);
  // 只复制接收端时继续订阅原发送端。整组复制时为副本分配独立名称，避免串线或短接。
  const tagNames = new Set(doc.components?.filter(c => isNetworkTag(c.type)).map(c => String(c.tagName)));
  const renamed = new Map<string, string>();
  for (const part of copy.parts) {
    const name = String(part.tagName);
    if (part.type === 'Goto') renamed.set('signal:' + name, allocate(name, tagNames));
    if (part.type === 'NetLabel' && copy.parts.length > 1 && !renamed.has('net:' + name)) {
      renamed.set('net:' + name, allocate(name, tagNames));
    }
    if (isBoundaryTag(part.type)) part.tagName = allocate(name, tagNames);
  }
  for (const part of copy.parts) {
    const name = String(part.tagName);
    const next = part.type === 'Goto' || part.type === 'From' ? renamed.get('signal:' + name)
      : part.type === 'NetLabel' ? renamed.get('net:' + name) : undefined;
    if (next) part.tagName = next;
  }
  const nextIds = [...ids.values()];
  const names = new Set(nodePins(doc).map(p => p.name));
  for (const w of doc.connections ?? []) if (w.netName) names.add(w.netName);
  const localNames = new Map<string, string>();
  const newNet = (name: string) => {
    if (!localNames.has(name)) localNames.set(name, allocate('node', names));
    return localNames.get(name)!;
  };
  // 只保留选区内共享的隐式节点，单独复制元件时不自动并入原电路。
  const pins = nodePins({ ...doc, components: copy.parts, connections: copy.wires.map(w => w.wire) });
  const counts = new Map<string, number>();
  for (const { name } of pins) counts.set(name, (counts.get(name) ?? 0) + 1);
  for (const { part, pin, name } of pins) {
    if (pin === 'gnd' || pin === '0') continue;
    if (pin === 'drive' || counts.get(name) === 1) delete part[pin];
    else part[pin] = newNet(name);
  }
  for (const part of copy.parts) {
    part.id = ids.get(part.id)!;
    if ((part.type === 'PowerMeter' || part.type === 'EnergyMeter') && typeof part.targetId === 'string') {
      if (ids.has(part.targetId)) part.targetId = ids.get(part.targetId);
      else delete part.targetId;
    }
    if (part.resistanceSource && ids.has(part.resistanceSource)) part.resistanceSource = ids.get(part.resistanceSource);
    else delete part.resistanceSource;
  }
  for (const instance of copy.instances) instance.instanceId = ids.get(instance.instanceId)!;
  for (const item of copy.overrides) {
    const root = pathRoot(item.path);
    item.path = ids.get(root)! + item.path.slice(root.length);
  }
  const move = <T extends Point>(p: T): T => ({ ...p, x: p.x + offset.x, y: p.y + offset.y });
  const remap = (ep: ConnectionEndpoint) => {
    const id = ids.get(owner(ep))!;
    if (ep.componentId) ep.componentId = id;
    if (ep.instanceId !== 'self') ep.instanceId = id;
  };
  const lineIds = new Set([...(doc.connections ?? []).map(getConnectionId), ...Object.keys(doc.view?.wires ?? {})]);
  const layouts = new Map<string, WireViewLayout>();
  for (const { wire, layout } of copy.wires) {
    remap(wire.from);
    remap(wire.to);
    wire.id = allocate('wire', lineIds);
    if (wire.netName) wire.netName = newNet(wire.netName);
    if (layout) layouts.set(wire.id, { waypoints: layout.waypoints.map(move), ...(layout.tap && { tap: move(layout.tap) }) });
  }
  const placements = copy.nodes.map(n => ({ ...n, placement: move<NodePlacement>(n.placement) }));
  let before: SchematicDocument | undefined;
  const command: CanvasCommand = {
    category: 'model', label: '粘贴所选对象',
    apply(current) {
      if (nextIds.some(id => current.components?.some(c => c.id === id) || current.instances?.some(i => i.instanceId === id))) {
        throw new Error('粘贴目标已变化，请重新粘贴。');
      }
      before = current;
      const next = { ...current };
      if (copy.parts.length) next.components = [...(current.components ?? []), ...copy.parts];
      if (copy.instances.length) next.instances = [...(current.instances ?? []), ...copy.instances];
      if (copy.overrides.length) next.pathOverrides = [...(current.pathOverrides ?? []), ...copy.overrides];
      if (copy.wires.length) next.connections = [...(current.connections ?? []), ...copy.wires.map(w => w.wire)];
      return withUpdatedView(next, view => {
        for (const { id, placement, kind } of placements) {
          view[kind === 'instance' ? 'instances' : 'components'][ids.get(id)!] = placement;
          if (kind === 'instance' && view.instancePorts?.[id]) {
            view.instancePorts = { ...view.instancePorts, [ids.get(id)!]: structuredClone(view.instancePorts[id]) };
          }
        }
        for (const [id, layout] of layouts) view.wires[id] = layout;
        return view;
      });
    },
    revert: current => before ?? current,
  };
  return { command, ids: nextIds };
}
