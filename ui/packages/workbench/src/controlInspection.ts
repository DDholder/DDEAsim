import {
  isSignalTag, isUnitDelayLike, type CanvasCommand, type ComponentDecl, type ConnectionDecl, type ConnectionEndpoint, type PortDecl, type SchematicDocument,
} from '@ddea/canvas';
import catalog from '../../../../crates/project/src/control_capabilities.json';
import type { ControlInspection } from './bridge.js';

type BlockCapability = typeof catalog.blocks[keyof typeof catalog.blocks];
type ControlEndpoint = Omit<ConnectionEndpoint, 'instanceId'>;
type ControlLink = { id?: string; from: ControlEndpoint; to: ControlEndpoint; transfer?: unknown };
type ControlDiagnostic = ControlInspection['diagnostics'][number];

export function controlCapability(type: string): BlockCapability | undefined {
  // 标签在进入控制求解器前已还原为普通信号线。
  if (isSignalTag(type)) {
    const sends = type === 'Goto' || type === 'SignalOutput';
    return { ...catalog.blocks.Gain, inputs: sends ? ['in'] : [], outputs: sends ? [] : ['out'],
      tune: false, observe: false };
  }
  if (!Object.hasOwn(catalog.blocks, type)) return;
  return catalog.blocks[type as keyof typeof catalog.blocks];
}

export function capabilityDescription(cap: BlockCapability): string {
  return [
    cap.place ? '可放置' : '不可放置', cap.wire ? '可接线' : '不可接线',
    cap.preview ? '可本地预览' : '不支持本地预览',
    ...([['独立运行', cap.standalone], ['L0 联算', cap.l0], ['L1 联算', cap.l1]] as const)
      .map(([label, enabled]) => label + (enabled ? '已开放' : '未开放')),
    cap.tune ? '可整定' : '不可整定', cap.observe ? '可观测' : '不可观测',
    cap.requiresTrust ? '执行需原生授权' : '无需原生授权',
  ].join(' · ');
}

export function isUnifiedControl(doc: SchematicDocument): boolean {
  return (doc.experiment?.workload as { kind?: unknown } | undefined)?.kind === 'control-unified';
}

function independent(doc: SchematicDocument) {
  return doc.kind === 'control' && !doc.instances?.length && !doc.experimentRoot &&
    !doc.resources?.length && !doc.pathOverrides?.length && !doc.probes?.length &&
    doc.module === undefined && doc.templates === undefined;
}

export function canCreateControlExperiment(doc: SchematicDocument): boolean {
  return independent(doc) && !doc.experiment && !doc.ports?.length && doc.controlLinks === undefined;
}

export function controlRunProblem(doc: SchematicDocument, local: boolean): string | undefined {
  if (doc.view?.networkTags?.issue) return doc.view.networkTags.issue;
  const unified = isUnifiedControl(doc);
  if (!unified && (doc.kind !== 'control' || doc.experiment || doc.experimentRoot)) return;
  const parts = doc.kind === 'control' ? doc.components ?? [] : [];
  const unknown = parts.find(part => !controlCapability(part.type));
  if (unknown) return `控制块 ${unknown.id}（${unknown.type}）未登记。可保留原数据并进行静态预检。`;
  if (unified || doc.controlLinks !== undefined) {
    if (!unified || !independent(doc) || doc.connections?.length) return '当前仅支持独立内置控制实验，可进行静态预检。';
    if (!parts.some(part => part.type !== 'Scope')) return '请先添加控制块。';
    const blocked = parts.find(part => !controlCapability(part.type)?.standalone);
    if (blocked) return `控制块 ${blocked.id} 的独立运行尚未开放。可进行静态预检。`;
    return;
  }
  if (local) {
    const blocked = parts.find(part => !controlCapability(part.type)?.preview);
    if (blocked) return `控制块 ${blocked.id} 不支持本地预览。请使用静态预检。`;
  }
}

function owner(end: ConnectionEndpoint) {
  return end.componentId ?? end.instanceId;
}

/** 只阻止新增不支持的接线。已有未知块及接线仍可打开、检查和移除。 */
export function checkControlWiring(previous: SchematicDocument, next: SchematicDocument) {
  if (next.kind !== 'control' || previous.connections === next.connections) return;
  const key = (link: ConnectionDecl) => JSON.stringify([owner(link.from), link.from.portId, owner(link.to), link.to.portId]);
  const known = new Set(previous.connections?.map(key));
  const blocks = new Map(next.components?.map(part => [part.id, part]));
  for (const wire of next.connections ?? []) {
    if (known.has(key(wire))) continue;
    for (const end of [wire.from, wire.to]) {
      const block = blocks.get(owner(end));
      if (block && !controlCapability(block.type)?.wire) {
        throw new Error(`控制块 ${block.id}（${block.type}）暂不支持接线。`);
      }
    }
  }
}

function internalEndpoint(end: ConnectionEndpoint): ControlEndpoint {
  const id = owner(end);
  return id === 'self' ? { portId: end.portId } : { componentId: id, portId: end.portId };
}

/** 仅为无实验的控制图生成送检副本。已声明实验的工程直接交给宿主，保留原有运行入口。 */
export function controlDraft(doc: SchematicDocument, settings: { step: string; stop: string }): SchematicDocument {
  if (doc.kind !== 'control' || doc.experiment || doc.experimentRoot || doc.controlLinks !== undefined) return doc;
  const samplePeriod = Number(settings.step);
  const clocks = doc.clocks?.length ? doc.clocks : [{ clockId: 'sample', period: samplePeriod }];
  const components = (doc.components ?? []).map(part => ({ clockId: clocks[0].clockId, ...part }));
  const ids = new Set(['self', ...components.map(part => part.id)]);
  const controlLinks: ControlLink[] = [];
  const connections: ConnectionDecl[] = [];
  for (const wire of doc.connections ?? []) {
    if (ids.has(owner(wire.from)) && ids.has(owner(wire.to))) {
      const link: ControlLink = { from: internalEndpoint(wire.from), to: internalEndpoint(wire.to) };
      if (wire.id) link.id = wire.id;
      if ('transfer' in wire) link.transfer = wire.transfer;
      controlLinks.push(link);
    } else connections.push(wire);
  }
  return {
    ...doc, clocks, components, connections, controlLinks,
    experiment: { workload: { kind: 'control-unified' }, endTime: Number(settings.stop), samplePeriod },
  };
}

/** 用户明确选择创建独立实验后才写入历史。旧图的本地步长决定单时钟任务周期。 */
export function createControlExperiment(doc: SchematicDocument, settings: { step: string; stop: string }): SchematicDocument {
  if (!canCreateControlExperiment(doc)) throw new Error('只能从独立控制图创建实验。');
  const next = controlDraft(doc, settings);
  if (next.clocks?.length === 1) next.clocks = [{ ...next.clocks[0], period: Number(settings.step) }];
  next.components = next.components?.map(part => {
    if (part.type !== 'Sum' || part.weights || !Array.isArray(part.signs)) return part;
    const { signs, ...rest } = part;
    return { ...rest, weights: Object.fromEntries(signs.map((value, index) => [`in${index + 1}`, value])) };
  });
  return next;
}

function linkId(link: ControlLink) {
  if (!link?.from?.portId || !link?.to?.portId) return;
  return link.id || 'control-' + JSON.stringify([link.from.componentId, link.from.portId, link.to.componentId, link.to.portId]);
}

function projectWires(doc: SchematicDocument): SchematicDocument {
  if (doc.kind !== 'control' || !Array.isArray(doc.controlLinks)) return doc;
  const endpoint = (end: ControlEndpoint) => ({ instanceId: end.componentId ?? 'self', portId: end.portId });
  const projected = doc.controlLinks.flatMap((link: ControlLink) => {
    const id = linkId(link);
    return id ? [{ id, from: endpoint(link.from), to: endpoint(link.to), transfer: link.transfer }] : [];
  });
  return { ...doc, connections: [...(doc.connections ?? []), ...projected] };
}

export function directControl(part: ComponentDecl) {
  if (part.type === 'ZOH' || part.type === 'Hold') return true;
  if (['TransferFn', 'TransferFunction', 'StateSpace'].includes(part.type) &&
    (part.method as { kind?: string })?.kind === 'tustin') return true;
  if (part.type === 'TransferFn' || part.type === 'TransferFunction') {
    const num = part.numerator ?? part.num, den = part.denominator ?? part.den;
    if (Array.isArray(num) && Array.isArray(den)) return num.length >= den.length && num[num.length - den.length] !== 0;
  }
  return !isUnitDelayLike(part);
}

/** 沿真实直通路径反查输入。模板导出与编辑对外标签共用这一规则。 */
export function directInputPorts(source: string, ports: { portId: string }[],
    blockAt: (id: string) => ComponentDecl | undefined, incoming: Map<string, Pick<ControlLink, 'from' | 'transfer'>[]>) {
  const seen = new Set<string>(), dependencies = new Set<string>();
  const pending = [source];
  while (pending.length) {
    const id = pending.pop()!;
    const block = blockAt(id);
    if (!block || seen.has(id) || !directControl(block)) continue;
    seen.add(id);
    for (const edge of incoming.get(id) ?? []) {
      if (edge.transfer) continue;
      if (edge.from.componentId) pending.push(edge.from.componentId);
      else dependencies.add(edge.from.portId);
    }
  }
  return ports.filter(p => dependencies.has(p.portId)).map(p => p.portId);
}

/** 统一图和空白图新增的控制块按能力目录显示端口。旧实验和本地预览端口沿用原描述。 */
export function controlDiagram(doc: SchematicDocument): SchematicDocument {
  if (doc.kind !== 'control') return doc;
  const unified = isUnifiedControl(doc) || Array.isArray(doc.controlLinks);
  if (!unified && (doc.experiment || doc.experimentRoot || doc.ports?.length || doc.instances?.length)) return doc;
  const diagram = projectWires(doc);
  const components = doc.components?.map(part => {
    const cap = controlCapability(part.type);
    if (!cap || part.type === 'CBlock' || part.type === 'Scope' || (!unified && (cap.preview || part.ports))) return part;
    const inputs = [...cap.inputs, ...cap.optionalInputs];
    const ports = [...inputs, ...cap.outputs].map((portId, index): PortDecl => {
      const output = index >= inputs.length;
      const unit = part.type === 'Clock' ? 's' : portId === 'vout' ? 'V' : '1';
      return {
        portId, name: portId === 'reset' ? '复位' : portId === 'enable' ? '使能' : portId,
        direction: output ? 'output' : 'input', kind: portId === 'trig' ? 'trigger' : 'signal',
        dtype: (part.dtype ?? 'double') as PortDecl['dtype'], width: Number(part.width ?? 1), unit: String(part.unit ?? unit),
        clockId: part.clockId ?? doc.clocks?.[0]?.clockId ?? 'sample',
        directInputs: output && (unified ? directControl(part) : !isUnitDelayLike(part)) ? part.directInputs ?? inputs : [],
        ...part.ports?.find(p => p.portId === portId),
      };
    });
    return { ...part, ports };
  });
  return components?.some((part, i) => part !== doc.components![i]) ? { ...diagram, components } : diagram;
}

/** 仅将新接的内部线写入新格式。原有跨实例线、速率规则和未识别字段不随画布投影重建。 */
export function controlCommand(doc: SchematicDocument, command: CanvasCommand): CanvasCommand {
  if (doc.kind !== 'control' || (!isUnifiedControl(doc) && !Array.isArray(doc.controlLinks))) return command;
  if (command.category === 'view') return command.withDiagram?.(projectWires(doc)) ?? command;
  let previous = doc;
  return {
    ...command,
    apply(current) {
      previous = current;
      // 命令只接收连线投影，不能把临时生成的显示端口写回工程。
      const diagram = projectWires(current);
      const next = command.apply(diagram);
      if (next === diagram) return current;
      const { connections, ...updated } = next;
      const links: ControlLink[] = Array.isArray(current.controlLinks) ? current.controlLinks : [];
      const projected = new Set(links.map(linkId).filter(Boolean));
      const before = new Set(current.connections?.map(wire => wire.id));
      const ids = new Set(['self', ...(next.components ?? []).map(part => part.id)]);
      const remaining = new Set(connections?.map(wire => wire.id));
      const kept = links.filter(link => !linkId(link) || remaining.has(linkId(link)));
      const external = (connections ?? []).filter(wire => {
        if (wire.id && projected.has(wire.id)) return false;
        if (before.has(wire.id) || !ids.has(owner(wire.from)) || !ids.has(owner(wire.to))) return true;
        if (current.controlLinks !== undefined && !Array.isArray(current.controlLinks)) {
          throw new Error('请先修复控制接线格式，再添加连线。');
        }
        kept.push({ id: wire.id, from: internalEndpoint(wire.from), to: internalEndpoint(wire.to) });
        return false;
      });
      if (current.connections || external.length) updated.connections = external;
      if (Array.isArray(current.controlLinks) || kept.length) updated.controlLinks = kept;
      return updated;
    },
    revert: () => previous,
  };
}

export function controlTargets(doc: SchematicDocument, diagnostic: ControlDiagnostic): string[] {
  const child = diagnostic.path[0];
  if (child) return doc.instances?.some(instance => instance.instanceId === child) ? [child] : [];
  if (diagnostic.componentId && doc.components?.some(part => part.id === diagnostic.componentId)) return [diagnostic.componentId];
  const match = /^(?:\/model)?\/(components|controlLinks|connections|instances|clocks)\/(\d+)(?:\/|$)/.exec(diagnostic.pointer);
  if (!match) return [];
  const index = Number(match[2]);
  const parts = doc.components ?? [];
  if (match[1] === 'components') return parts[index] ? [parts[index].id] : [];
  if (match[1] === 'instances') {
    const instance = doc.instances?.[index];
    return instance ? [instance.instanceId] : [];
  }
  if (match[1] === 'clocks') {
    const clock = doc.clocks?.[index];
    return clock ? parts.filter(part => part.clockId === clock.clockId).map(part => part.id) : [];
  }
  const wire = match[1] === 'controlLinks' && Array.isArray(doc.controlLinks)
    ? doc.controlLinks[index] : doc.connections?.[index];
  const ids = [wire?.from, wire?.to].filter(Boolean).map(owner);
  return parts.filter(part => ids.includes(part.id)).map(part => part.id);
}
