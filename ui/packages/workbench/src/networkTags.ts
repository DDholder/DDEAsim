import {
  controlClock, ensureDocumentView, isBoundaryTag, isNetworkTag, isSignalTag, isWiringV2, resolveAllPortsInDocument,
  type CanvasCommand, type CanvasViewState, type ComponentDecl, type ConnectionDecl, type ConnectionEndpoint,
  type PortDecl, type SchematicDocument,
} from '@ddea/canvas';
import { compileElectricalTags, restoreElectricalTags } from './electricalTags.js';
import { controlDiagram, directInputPorts } from './controlInspection.js';
import type { InstancePlan } from './bridge.js';

type Tags = NonNullable<CanvasViewState['networkTags']>;
const owner = (pin: ConnectionEndpoint) => pin.componentId ?? pin.instanceId;
const key = (pin: ConnectionEndpoint) => JSON.stringify([owner(pin), pin.portId]);
const name = (tag: ComponentDecl) => String(tag.tagName ?? '').trim();
const boundary = (tag: ComponentDecl) => ({ instanceId: 'self', portId: tag.id });
const circuitInstances = (doc: SchematicDocument) => new Set(doc.instances?.filter(i =>
  i.ports?.some(p => p.kind === 'physical') || i.relativePath?.toLowerCase().endsWith('.ddec')).map(i => i.instanceId));

/** 已展开的工程树提供实际端口标识，导入时缓存的摘要补充名称与排列顺序。 */
export function circuitInterfaces(doc: SchematicDocument, plan?: Pick<InstancePlan, 'instances'> | null): SchematicDocument {
  if (doc.kind !== 'circuit' || !doc.instances?.length) return doc;
  let changed = false;
  const instances = doc.instances.map(instance => {
    if (!instance.relativePath?.toLowerCase().endsWith('.ddec')) return instance;
    const resolved = plan?.instances.find(i => i.kind === 'circuit' && i.path === instance.instanceId &&
      i.projectId === instance.targetProjectId);
    const saved = doc.view?.instancePorts?.[instance.instanceId] ?? instance.ports ?? [];
    const ports = resolved ? saved.filter(p => resolved.ports.includes(p.portId)) : [...saved];
    for (const portId of resolved?.ports ?? []) {
      if (!ports.some(p => p.portId === portId)) {
        ports.push({ portId, name: portId, direction: 'inout', kind: 'physical', width: 1,
          dtype: 'double', unit: 'V', clockId: 'continuous' });
      }
    }
    if (!resolved && !ports.length) return instance;
    changed = true;
    return { ...instance, ports };
  });
  return changed ? { ...doc, instances } : doc;
}

/** 展开仅用于画布。预检、信号采样、求解和保存始终使用已消除飞线的原生图。 */
export function projectNetworkTags(doc: SchematicDocument): SchematicDocument {
  const tags = doc.view?.networkTags;
  if (!tags) return doc;
  if (![tags.generated, tags.ports, tags.components, tags.connections, tags.pins, tags.bindings].every(Array.isArray)) {
    return doc;
  }
  const occupied = new Set(['self', ...(doc.components ?? []).map(c => c.id), ...(doc.instances ?? []).map(i => i.instanceId)]);
  const labels = new Map<string, ComponentDecl>();
  for (const c of tags.components) {
    if (c?.id && !occupied.has(c.id) && isNetworkTag(c.type)) labels.set(c.id, c);
  }
  const generated = new Set(tags.generated.filter(id => typeof id === 'string' &&
    (id.startsWith('tag-') || id.startsWith('resistance:'))));
  const ports = new Set(tags.ports.filter(id => isBoundaryTag(labels.get(id)?.type ?? '')));
  const children = circuitInstances(doc);
  const local = tags.connections.filter(w => w?.from && w.to &&
    [w.from, w.to].some(p => labels.has(owner(p)) || children.has(owner(p))));
  // 模板编辑器也能把同一外部输入接到更多块，将这类新增支路定位到可见标签。
  const visible = (p: ConnectionEndpoint): ConnectionEndpoint => {
    if (owner(p) !== 'self' || !ports.has(p.portId)) return p;
    const type = labels.get(p.portId)?.type;
    return { instanceId: p.portId, portId: type === 'SignalInput' ? 'out' : type === 'SignalOutput' ? 'in' : 'node' };
  };
  const original = restoreElectricalTags(doc, tags);
  const regular = (original.connections ?? []).filter(w => !w.id || !generated.has(w.id)).map(w => {
    const from = visible(w.from), to = visible(w.to);
    return from === w.from && to === w.to ? w : { ...w, from, to };
  });
  return {
    ...original,
    components: [...(original.components ?? []), ...labels.values()],
    connections: [...regular, ...local],
    ports: original.ports.filter(p => !ports.has(p.portId)),
  };
}

function compileSignals(doc: SchematicDocument, tags: Tags, parts: Map<string, ComponentDecl>,
    edges: ConnectionDecl[], emit: (wire: ConnectionDecl) => void) {
  const labels = tags.components.filter(c => isSignalTag(c.type));
  if (!labels.length) return;
  const displays = doc.kind === 'control' && Array.isArray(doc.controlLinks) ? controlDiagram({ ...doc, controlLinks: [] }) : doc;
  const ports = new Map(resolveAllPortsInDocument(displays).map(p => [
    key({ instanceId: p.ownerId, portId: p.port.portId }), { ...p.port, clockId: controlClock(parts.get(p.ownerId), p.port) },
  ]));
  const senders = new Map<string, ComponentDecl>();
  const incoming = new Map<string, ConnectionEndpoint>();
  for (const edge of edges) {
    const target = owner(edge.to);
    if (!isSignalTag(parts.get(target)?.type)) continue;
    if (incoming.has(target)) throw new Error('每个发送端只能接入一个信号。');
    incoming.set(target, edge.from);
  }
  for (const label of labels) {
    if (label.type !== 'Goto') continue;
    if (senders.has(name(label))) throw new Error(`信号「${name(label)}」已存在发送端，请修改标签名。`);
    senders.set(name(label), label);
  }
  // 沿接收端反查到真实驱动。连串飞线不增加控制块、状态或采样延迟。
  function driver(pin: ConnectionEndpoint): ConnectionEndpoint | undefined {
    const seen = new Set<string>();
    let source = pin;
    while (true) {
      const part = parts.get(owner(source));
      if (part?.type === 'SignalInput') return boundary(part);
      if (part?.type !== 'From') return source;
      const tag = name(part);
      if (seen.has(tag)) {
        tags.issue ??= `信号「${tag}」形成飞线循环，请接入真实信号源。`;
        return;
      }
      seen.add(tag);
      const sender = senders.get(tag);
      const input = sender && incoming.get(sender.id);
      if (!input) {
        tags.issue ??= `信号「${tag}」缺少已接线的发送端。`;
        return;
      }
      source = input;
    }
  }

  const resolved: ConnectionDecl[] = [];
  for (const edge of edges) {
    const target = parts.get(owner(edge.to));
    const from = driver(edge.from);
    if (!from || target?.type === 'Goto') continue;
    const to = target?.type === 'SignalOutput' ? boundary(target) : edge.to;
    resolved.push({ ...edge, from, to });
  }
  for (const label of labels) {
    if (label.type === 'From') driver({ instanceId: label.id, portId: 'out' });
    if (!isBoundaryTag(label.type)) continue;
    const input = label.type === 'SignalInput';
    const end = key(boundary(label));
    const wire = resolved.find(w => key(input ? w.from : w.to) === end);
    if (!wire) tags.issue ??= `请连接对外信号端口「${name(label)}」。`;
    const peer = wire && ports.get(key(input ? wire.to : wire.from));
    const port: PortDecl = {
      portId: label.id, name: name(label), direction: input ? 'input' : 'output', kind: 'signal',
      dtype: peer?.dtype ?? 'double', width: peer?.width ?? 1, unit: peer?.unit ?? '1',
      clockId: peer?.clockId ?? doc.clocks?.[0]?.clockId ?? 'sample',
    };
    doc.ports.push(port);
    ports.set(end, port);
  }
  for (const wire of resolved) {
    const from = ports.get(key(wire.from)), to = ports.get(key(wire.to));
    if (from && to && parts.get(owner(wire.to))?.type !== 'Scope') {
      if (!isWiringV2(doc) && parts.get(owner(wire.from))?.type === 'Ammeter') {
        tags.issue ??= '电流表的数值输出只能接示波器。';
        continue;
      }
      if (from.kind !== to.kind || from.dtype !== to.dtype || from.width !== to.width ||
          (doc.kind === 'control' && (from.unit !== to.unit || from.clockId !== to.clockId))) {
        tags.issue ??= `飞线两端 ${owner(wire.from)} 与 ${owner(wire.to)} 的信号类型、位宽、单位或时钟不匹配。`;
        continue;
      }
    }
    emit(wire);
  }
  if (doc.kind === 'control' && tags.ports.length) {
    const inputs = new Map<string, { from: { componentId?: string; portId: string }; transfer?: unknown }[]>();
    for (const wire of doc.connections ?? []) {
      const id = owner(wire.to), source = owner(wire.from);
      const group = inputs.get(id) ?? [];
      group.push({ from: { componentId: source === 'self' ? undefined : source, portId: wire.from.portId },
        transfer: 'transfer' in wire ? wire.transfer : undefined });
      inputs.set(id, group);
    }
    for (const port of doc.ports) {
      if (port.direction !== 'output' || !tags.ports.includes(port.portId)) continue;
      const source = doc.connections?.find(w => owner(w.to) === 'self' && w.to.portId === port.portId);
      if (source) port.directInputs = directInputPorts(owner(source.from), doc.ports, id => parts.get(id), inputs);
    }
  }
}

function compileNetworkTags(edited: SchematicDocument): SchematicDocument {
  const components = (edited.components ?? []).filter(c => isNetworkTag(c.type));
  const instances = circuitInstances(edited);
  if (!components.length && !edited.view?.networkTags && !instances.size) return edited;
  const entries = new Map(components.map(c => [c.id, c]));
  const tags: Tags = { components, connections: [], generated: [], ports: [], pins: [], bindings: [] };
  const names = new Set(edited.ports.map(p => p.name));
  const ids = new Set(edited.ports.map(p => p.portId));
  for (const part of components) {
    if (!name(part) || /[\\/\p{Cc}]/u.test(name(part))) throw new Error('标签名不能为空，也不能包含路径分隔符或控制字符。');
    if (!isBoundaryTag(part.type)) continue;
    if (ids.has(part.id) || names.has(name(part))) throw new Error(`对外端口「${name(part)}」已存在，请使用其他名称。`);
    tags.ports.push(part.id);
    names.add(name(part));
    ids.add(part.id);
  }
  const physical: ConnectionDecl[] = [], signals: ConnectionDecl[] = [], regular: ConnectionDecl[] = [];
  const childSignal = (p: ConnectionEndpoint) => {
    const id = owner(p);
    if (!instances.has(id)) return false;
    const ports = edited.view?.instancePorts?.[id] ?? edited.instances?.find(i => i.instanceId === id)?.ports;
    return ports?.some(port => port.portId === p.portId && port.kind === 'signal');
  };
  for (const wire of edited.connections ?? []) {
    const endpoints = [wire.from, wire.to];
    const tag = endpoints.map(p => entries.get(owner(p))).find(Boolean);
    if (tag && isSignalTag(tag.type)) signals.push(wire);
    else if (tag || (endpoints.some(p => instances.has(owner(p))) && !endpoints.some(childSignal))) physical.push(wire);
    else {
      regular.push(wire);
      continue;
    }
    tags.connections.push(wire);
  }
  if (!tags.connections.length && !components.length && !edited.view?.networkTags) return edited;
  const view = { ...ensureDocumentView(edited).view! };
  if (components.length || tags.connections.length) view.networkTags = tags;
  else delete view.networkTags;
  const doc: SchematicDocument = {
    ...edited, view, ports: [...edited.ports], connections: regular,
    components: edited.components?.filter(c => !entries.has(c.id)),
  };
  const emit = (edge: ConnectionDecl) => {
    // 标识随真实端点变化，使已有控制连接的差量更新也能识别重新配对。
    const id = 'tag-' + JSON.stringify([edge.id, owner(edge.from), edge.from.portId, owner(edge.to), edge.to.portId]);
    tags.generated.push(id);
    // 可变电阻的阻值线按目标标识从实验信号重新投影。
    if (edge.to.portId === 'resistance') tags.generated.push('resistance:' + owner(edge.to));
    regular.push({ ...edge, id });
  };
  const parts = new Map(edited.components?.map(c => [c.id, c]));
  compileSignals(doc, tags, parts, signals, emit);
  compileElectricalTags(doc, tags, parts, physical, emit);
  return doc;
}

/** 一次命令同时更改标签、派生端口和接线，撤销时一起恢复。 */
export function withNetworkTags(command: CanvasCommand): CanvasCommand {
  if (command.category === 'view') {
    const prepare = command.withDiagram;
    return prepare ? { ...command, withDiagram: diagram => prepare(projectNetworkTags(diagram)) } : command;
  }
  let previous: SchematicDocument;
  return {
    ...command,
    apply(doc) {
      previous = doc;
      const diagram = projectNetworkTags(doc);
      const next = command.apply(diagram);
      return next === diagram ? doc : compileNetworkTags(next);
    },
    revert: () => previous,
  };
}
