import {
  electricalField, electricalNode, isMeasurementProbeComponent, isSignalTag, isWiringV2, physicalBindings,
  type CanvasViewState, type ComponentDecl, type ConnectionDecl, type ConnectionEndpoint, type SchematicDocument,
} from '@ddea/canvas';

type Tags = NonNullable<CanvasViewState['networkTags']>;
type Binding = { instanceId: string; portId: string; node: string };
const owner = (p: ConnectionEndpoint) => p.componentId ?? p.instanceId;
const pin = (id: string, port: string) => JSON.stringify([id, port]);
const nodeKey = (node: string) => 'node:' + node;
const bindings = (doc: SchematicDocument): Binding[] => Array.isArray(doc.netBindings) ? doc.netBindings : [];

/** 每次编辑从合并前的节点重新计算，使改名和拆除标签能恢复原支路。 */
export function restoreElectricalTags(doc: SchematicDocument, tags: Tags): SchematicDocument {
  if (!tags.pins.length && !tags.bindings.length) return doc;
  const parts = new Map(doc.components?.map(part => [part.id, part]));
  for (const saved of tags.pins) {
    const part = parts.get(saved.id);
    if (!part || !physicalBindings(part, isWiringV2(doc)).some(b => b.field === saved.pin && b.field !== 'gnd')
        || part[saved.pin] !== saved.resolved) continue;
    const next = { ...part };
    if (saved.original === undefined) delete next[saved.pin];
    else next[saved.pin] = saved.original;
    parts.set(part.id, next);
  }
  const original: SchematicDocument = { ...doc, components: [...parts.values()] };
  if (tags.bindings.length) {
    const saved = new Map(tags.bindings.map(b => [pin(b.instanceId, b.portId), b]));
    original.netBindings = bindings(doc).flatMap(b => {
      const before = saved.get(pin(b.instanceId, b.portId));
      if (!before || b.node !== before.resolved) return [b];
      return before.original ? [{ ...b, node: before.original }] : [];
    });
  }
  return original;
}

/** 普通接线完成后，以局部节点为原始值重新计算绑定。表笔边已由仪器编译器单独保留。 */
export function rebindElectricalTags(doc: SchematicDocument, tags: Tags): SchematicDocument {
  const parts = new Map([...(doc.components ?? []), ...tags.components].map(c => [c.id, c]));
  const wires = tags.connections.filter(w => ![w.from, w.to].some(p => isSignalTag(parts.get(owner(p))?.type)));
  const updated: Tags = { ...tags, pins: [], bindings: [] };
  const next = { ...doc, view: { ...doc.view!, networkTags: updated },
    ports: doc.ports.filter(p => p.kind !== 'physical' || !tags.ports.includes(p.portId)) };
  compileElectricalTags(next, updated, parts, wires, () => {});
  return next;
}

/** 标签等效于同层导线。端口按实例标识隔离，只有父图上的显式接线才能跨越边界。 */
export function compileElectricalTags(doc: SchematicDocument, tags: Tags, parts: Map<string, ComponentDecl>,
    wires: ConnectionDecl[], emit: (wire: ConnectionDecl) => void) {
  const boundaries = tags.components.filter(c => c.type === 'NetPort');
  const v2 = isWiringV2(doc);
  if (!wires.length && !boundaries.length) return;

  const parents = new Map<string, string>();
  function root(key: string): string {
    let end = key;
    while (parents.has(end)) end = parents.get(end)!;
    if (key !== end) parents.set(key, end);
    return end;
  }
  function unite(a: string, b: string) {
    const first = root(a), second = root(b);
    if (first !== second) parents.set(second, first);
  }
  const instances = new Map(doc.instances?.map(i => [i.instanceId, i]));
  const terminals = new Map<string, ConnectionEndpoint>();
  const stored = new Map(bindings(doc).map(b => [pin(b.instanceId, b.portId), b]));
  const links = new Map<string, ConnectionEndpoint>();
  const taps: { wire: ConnectionDecl; tap: ConnectionEndpoint; source: string }[] = [];
  const nodes = new Set<string>();
  const bound = (key: string, value: unknown) => {
    if (typeof value !== 'string' || !value) return;
    nodes.add(value);
    unite(key, nodeKey(value));
  };
  for (const b of stored.values()) bound(pin(b.instanceId, b.portId), b.node);
  for (const part of doc.components ?? []) {
    for (const { portId } of physicalBindings(part, v2)) {
      const k = pin(part.id, portId);
      terminals.set(k, { instanceId: part.id, portId });
      bound(k, electricalNode(part, portId, v2));
    }
  }
  function endpoint(p: ConnectionEndpoint) {
    const id = owner(p), part = parts.get(id);
    const k = pin(id, p.portId);
    if (part?.type === 'NetLabel') return 'label:' + String(part.tagName).trim();
    if (part?.type === 'NetPort') return pin('self', part.id);
    if (instances.has(id) || id === 'self') {
      const ports = id === 'self' ? doc.ports : instances.get(id)?.ports;
      if (ports?.length && !ports.some(port => port.portId === p.portId && port.kind === 'physical')) {
        throw new Error(`实例 ${id} 未声明物理端口 ${p.portId}。`);
      }
      links.set(k, { instanceId: id, portId: p.portId });
      return k;
    }
    if (part && isMeasurementProbeComponent(part)) return;
    if (!terminals.has(k)) throw new Error(`电气标签只能连接电路节点或子电路物理端口，请检查 ${id}。`);
    return k;
  }
  const touched = new Set<string>();
  for (const wire of wires) {
    const a = endpoint(wire.from), b = endpoint(wire.to);
    if (a && b) {
      unite(a, b);
      touched.add(a);
    } else if (a || b) taps.push({ wire, tap: a ? wire.to : wire.from, source: (a || b)! });
  }
  // 优先保留已有的节点名和参考地。新增节点名只在本层生成，不以标签名隐式短接其他层。
  const groups = new Set([...touched].map(root));
  const names = new Map<string, string>();
  for (const node of [...nodes].sort()) {
    const group = root(nodeKey(node));
    if (groups.has(group) && (!names.has(group) || node === '0')) names.set(group, node);
  }
  let index = 1;
  for (const group of groups) {
    if (names.has(group)) continue;
    while (nodes.has('net_' + index)) index++;
    names.set(group, 'net_' + index++);
  }
  const peers = new Map<string, ConnectionEndpoint>();
  const updated = new Map(doc.components?.map(c => [c.id, c]));
  for (const [k, terminal] of terminals) {
    const group = root(k), resolved = names.get(group);
    if (!resolved) continue;
    if (!peers.has(group)) peers.set(group, terminal);
    const { instanceId: id, portId } = terminal;
    const part = updated.get(id)!;
    const pin = electricalField(part, portId, v2)!;
    const original = part[pin];
    if (pin === 'gnd' || original === resolved) continue;
    tags.pins.push({ id, pin, original: original as string | undefined, resolved });
    updated.set(id, { ...part, [pin]: resolved });
  }
  doc.components = [...updated.values()];
  for (const { wire, tap, source } of taps) {
    const peer = peers.get(root(source));
    if (peer) emit({ ...wire, from: peer, to: tap });
    else tags.issue ??= '电压测量所接的标签还没有连到电气节点。';
  }
  const exposed = new Set<string>();
  const childGroups = new Set([...links].filter(([, p]) => p.instanceId !== 'self').map(([k]) => root(k)));
  for (const part of boundaries) {
    const name = String(part.tagName).trim();
    doc.ports.push({ portId: part.id, name, direction: 'inout', kind: 'physical', width: 1,
      dtype: 'double', unit: 'V', clockId: 'continuous' });
    const k = pin('self', part.id);
    const group = root(k);
    if (!groups.has(group) || (!peers.has(group) && !childGroups.has(group))) {
      tags.issue ??= `对外电气端口「${name}」还没有连接内部节点。`;
    }
    else if (exposed.has(group)) tags.issue ??= '同一电气节点只能绑定一个对外端口。';
    exposed.add(group);
    links.set(k, { instanceId: 'self', portId: part.id });
  }
  for (const [k, b] of stored) if (!links.has(k)) links.set(k, b);
  for (const [k, { instanceId, portId }] of links) {
    const resolved = names.get(root(k)), original = stored.get(k)?.node;
    if (!resolved || original === resolved) continue;
    tags.bindings.push({ instanceId, portId, original, resolved });
    stored.set(k, { instanceId, portId, node: resolved });
  }
  if (stored.size) doc.netBindings = [...stored.values()];
}
