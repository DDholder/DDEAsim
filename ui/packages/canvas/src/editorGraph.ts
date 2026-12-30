import { createAddConnectionCommand, createRemoveConnectionCommand, type CanvasCommand } from './history.js';
import {
  electricalField, electricalNode, isGroundComponent, isMeasurementProbeComponent, isWiringV2, resolveAllPortsInDocument,
} from './library.js';
import { canonicalJson, createDefaultView, getConnectionId } from './model.js';
import { isPowerSwitch, isPwmTerminal, portMismatch } from './portRules.js';
import type {
  CanvasDiagnostic, ConnectionDecl, ConnectionEndpoint, Point, ResolvedPortInstance, SchematicDocument,
} from './types.js';
import { editSegment, findSegmentGap, segmentWireIds, splitGraph, validWireGraph, type WireGraph } from './wireSegments.js';

/** 键只在编辑会话内使用，不把归属信息和临时边编号写入旧工程。 */
export interface EditorTerminal {
  key: string;
  ownerKind: ResolvedPortInstance['ownerKind'];
  ownerId: string;
  portId: string;
  role: ResolvedPortInstance['role'];
}

export interface EditorNet {
  nodeNames: string[];
  terminals: EditorTerminal[];
  isGround: boolean;
}

export interface EditorEdge {
  id: string;
  from: EditorTerminal;
  to: EditorTerminal;
  /** 仅用于本版本旧文档的删除操作，跨版本始终按 id 重新定位。 */
  index: number;
}

export interface EditorGraph {
  readonly document: SchematicDocument;
  readonly instancePath: readonly string[];
  readonly terminals: readonly EditorTerminal[];
  readonly nets: readonly EditorNet[];
  readonly edges: readonly EditorEdge[];
  readonly signals: readonly EditorEdge[];
  readonly openNets: readonly WireGraph[];
  /** 只报告读取、归属和断口问题。运行资格仍须由对应执行器校验。 */
  readonly diagnostics: readonly CanvasDiagnostic[];
}

const legacyPin = (p: EditorTerminal) => `term:${p.ownerId}.${p.portId}`;
const byKey = (a: EditorTerminal, b: EditorTerminal) => a.key < b.key ? -1 : Number(a.key > b.key);

function endpointLookup(ports: readonly EditorTerminal[]) {
  const keys = new Map<string, EditorTerminal | undefined>();
  const add = (key: string, p: EditorTerminal) => keys.set(key, keys.has(key) ? undefined : p);
  for (const p of ports) {
    add(JSON.stringify([p.ownerId, p.portId]), p);
    if (p.ownerKind === 'component') add(JSON.stringify(['component', p.ownerId, p.portId]), p);
  }
  return (ep: ConnectionEndpoint) => keys.get(JSON.stringify(ep.componentId === undefined
    ? [ep.instanceId, ep.portId] : ['component', ep.componentId, ep.portId]));
}

/**
 * 按端子、显式边、命名节点重建连通分量。仅断口使用冻结的旧线段表。
 * 正常走线的几何、标签及 view.terminalLinks 均不产生额外电气连接。
 */
export function decodeEditorGraph(input: SchematicDocument, instancePath: readonly string[] = []): EditorGraph {
  return analyze(structuredClone(input), instancePath);
}

// 同步检查不保存输入引用，避免在一次接线期间反复复制工程、视图和外部资源。
function analyze(document: SchematicDocument, instancePath: readonly string[] = []): EditorGraph & {
  ports: readonly ResolvedPortInstance[];
} {
  const path = [...instancePath];
  const diagnostics: CanvasDiagnostic[] = [];
  const report = (pointer: string, message: string) =>
    diagnostics.push({ severity: 'error', code: 'connection.port', pointer, message });
  const parts = new Map(document.components?.map(c => [c.id, c]));
  const ports = resolveAllPortsInDocument(document);
  const terminals: EditorTerminal[] = ports.map(({ ownerKind, ownerId, port, role }) => ({
    key: JSON.stringify([path, ownerKind, ownerId, port.portId]), ownerKind, ownerId, portId: port.portId, role,
  }));
  const lookup = endpointLookup(terminals);
  const identities = new Map<string, ResolvedPortInstance>();
  const legacyPins = new Map<string, number>();
  for (const [index, p] of terminals.entries()) {
    if (identities.has(p.key)) report('/ports', `端口重复，无法唯一定位 ${p.ownerId}.${p.portId}。`);
    identities.set(p.key, ports[index]);
    if (p.role === 'terminal') legacyPins.set(legacyPin(p), (legacyPins.get(legacyPin(p)) ?? 0) + 1);
  }

  const stored = document.view?.openNets;
  const openNets = Array.isArray(stored) ? stored : [];
  if (stored !== undefined && !Array.isArray(stored)) report('/view/openNets', '断口记录应为数组。');
  const cuts = new Map<string, string>();
  const suspended = new Set<string>();
  for (const [i, graph] of openNets.entries()) {
    const pointer = `/view/openNets/${i}`;
    if (!validWireGraph(graph) || !graph.removed.length) {
      report(pointer, '断口记录不完整，请恢复原始线段表。');
      continue;
    }
    for (const [pin, group] of splitGraph(graph).terminals) {
      if (cuts.has(pin) || legacyPins.get(pin) !== 1) {
        report(pointer, `断口端子 ${pin} 缺失或归属不明确。`);
      }
      cuts.set(pin, group);
    }
    for (const segment of graph.segments) for (const id of segmentWireIds(segment)) suspended.add(id);
  }

  const edges: EditorEdge[] = [], signals: EditorEdge[] = [];
  const adjacent = new Map<string, Set<string>>();
  const names = new Map<string, string>();
  const activePwm = new Set<string>();
  const link = (a: string, b: string) => {
    if (!adjacent.has(a)) adjacent.set(a, new Set());
    if (!adjacent.has(b)) adjacent.set(b, new Set());
    adjacent.get(a)!.add(b);
    adjacent.get(b)!.add(a);
  };
  const bind = (p: EditorTerminal, value: unknown) => {
    if (typeof value !== 'string' || !value.trim()) return;
    const name = value.trim(), node = `node:${name}`;
    names.set(node, name);
    link(p.key, node);
  };
  const ids = new Set(document.connections?.map(w => w.id).filter(Boolean));
  const assigned = new Set<string>();
  for (const [index, wire] of (document.connections ?? []).entries()) {
    const from = lookup(wire.from), to = lookup(wire.to);
    if (!from || !to) {
      const ep = !from ? wire.from : wire.to;
      report(`/connections/${index}/${!from ? 'from' : 'to'}`,
        `端口 ${ep.componentId ?? ep.instanceId}.${ep.portId} 缺失或归属不明确。`);
      continue;
    }
    const physical = from.role === 'terminal' && to.role === 'terminal';
    const pair = [from.key, to.key];
    if (physical) pair.sort();
    let id = wire.id;
    if (!id) {
      const base = JSON.stringify(pair);
      id = base;
      let n = 1;
      while (assigned.has(id) || ids.has(id)) id = `${base}#${n++}`;
    }
    if (assigned.has(id)) report(`/connections/${index}/id`, `连线标识 ${id} 重复。`);
    assigned.add(id);
    const observation = to.role === 'measurement';
    const mismatch = observation ? undefined :
      portMismatch(document.kind, identities.get(from.key)!, identities.get(to.key)!);
    if (mismatch) {
      diagnostics.push({ severity: 'error', code: 'connection.kind', pointer: `/connections/${index}`, message: mismatch });
      continue;
    }
    if (!physical) {
      signals.push({ id, from, to, index });
      continue;
    }
    for (const p of [from, to]) if (isPwmTerminal(parts.get(p.ownerId)?.type, p.portId)) activePwm.add(p.ownerId);
    if (suspended.has(getConnectionId(wire, index))) continue;
    edges.push({ id, from, to, index });
    link(from.key, to.key);
    bind(from, wire.netName);
  }

  const physical = new Map<string, EditorTerminal>();
  const v2 = isWiringV2(document);
  const grounds = new Set<string>();
  // 原生子电路用实例标识和端口标识绑定父节点。不同实例的同名端口彼此独立。
  const bindings = new Map<string, string>();
  if (Array.isArray(document.netBindings)) {
    for (const item of document.netBindings) {
      if (item?.instanceId && item.portId && item.node) {
        bindings.set(JSON.stringify([item.instanceId, item.portId]), item.node);
      }
    }
  }
  for (const p of terminals) {
    if (p.role !== 'terminal') continue;
    const part = p.ownerKind === 'component' ? parts.get(p.ownerId) : undefined;
    // 未用的 PWM 两极及旧开关的占空比引用，不应生成孤立功率网。
    const implicitDrive = !v2 && part && p.portId === 'drive' && isPowerSwitch(part.type) &&
      (document.ports?.some(port => port.portId === part.drive && port.kind === 'signal') ||
        (Array.isArray(document.experiment?.drives) && document.experiment.drives.some(d => d?.id === part.drive)));
    if (!v2 && part && isPwmTerminal(part.type, p.portId) && !activePwm.has(part.id) && !part.out && !part.ref) continue;
    const split = cuts.get(legacyPin(p));
    if (implicitDrive && !adjacent.has(p.key) && !split) continue;
    physical.set(p.key, p);
    const ground = part && isGroundComponent(part) && ['gnd', '0'].includes(p.portId);
    if (ground) grounds.add(p.key);
    const label = split ?? (part ? v2 ? electricalNode(part, p.portId) : implicitDrive ? undefined : part[p.portId]
      : bindings.get(JSON.stringify([p.ownerId, p.portId])));
    bind(p, ground && !(typeof label === 'string' && label.trim()) ? '0' : label);
  }

  const nets: EditorNet[] = [];
  const seen = new Set<string>();
  for (const p of [...physical.values()].sort(byKey)) {
    if (seen.has(p.key)) continue;
    const queue = new Set([p.key]), nodeNames: string[] = [], members: EditorTerminal[] = [];
    for (const k of queue) {
      seen.add(k);
      if (names.has(k)) nodeNames.push(names.get(k)!);
      if (physical.has(k)) members.push(physical.get(k)!);
      for (const other of adjacent.get(k) ?? []) queue.add(other);
    }
    const isGround = nodeNames.includes('0') || members.some(t => grounds.has(t.key));
    nets.push({ nodeNames: nodeNames.sort(), terminals: members.sort(byKey), isGround });
  }
  return { document, instancePath: path, ports, terminals, nets, edges, signals, openNets, diagnostics };
}

/** 只供校验与场景投影读取，保留原端口顺序，避免重复分析或将布局写回文档。 */
export function analyzeCircuitTopology(doc: SchematicDocument) {
  const { ports, terminals, nets, edges, diagnostics } = analyze(doc);
  return { ports, terminals, nets, edges, diagnostics };
}

/** 只导出旧格式副本，适用于往返检查和候选编辑。正式保存仍须经过宿主。 */
export function encodeEditorGraph(graph: EditorGraph): SchematicDocument {
  return structuredClone(graph.document);
}

/** 拓扑等价和字段保真分别比较，几何变化只出现在视图项。 */
export function diffEditorGraphs(before: EditorGraph, after: EditorGraph): string[] {
  const diff: string[] = [];
  const compare = (name: string, a: unknown, b: unknown) => {
    if (canonicalJson(a) !== canonicalJson(b)) diff.push(name);
  };
  compare('电气网络', before.nets, after.nets);
  const signalKeys = (g: EditorGraph) => g.signals.map(s => JSON.stringify([s.id, s.from.key, s.to.key])).sort();
  compare('信号连接', signalKeys(before), signalKeys(after));
  compare('断口', before.openNets, after.openNets);
  const keys = new Set([...Object.keys(before.document), ...Object.keys(after.document)]);
  for (const key of keys) {
    if (Object.hasOwn(before.document, key) !== Object.hasOwn(after.document, key)) diff.push(`/${key}`);
    else compare(`/${key}`, before.document[key], after.document[key]);
  }
  return diff;
}

export type ElectricalEdit =
  | { kind: 'connect'; from: ConnectionEndpoint; to: ConnectionEndpoint }
  | { kind: 'branch'; edgeId: string; to: ConnectionEndpoint; tap?: Point }
  | { kind: 'disconnect'; edgeId: string }
  | { kind: 'cut'; graph: WireGraph; key: string }
  | { kind: 'reconnect'; netId: string; key: string };

export type ElectricalEditResult = { ok: true; graph: EditorGraph } | { ok: false; error: string };

/** 已拆开的两侧只有在移除跨接器件后，才允许合回原网。 */
export function canRejoinNodes(aliases: Record<string, string>, left: string, right: string,
  parts: Iterable<{ p?: string; n?: string }>, allowNewJoin = false): boolean {
  if (left === right || (!allowNewJoin && (aliases[left] ?? left) !== (aliases[right] ?? right))) return false;
  for (const c of parts) {
    if ((c.p === left && c.n === right) || (c.p === right && c.n === left)) return false;
  }
  return true;
}

/** 端对端与端对线共享同一套保护，观察接线不能当作新的导电路径。 */
function checkTerminals(graph: EditorGraph, from: EditorTerminal, to: EditorTerminal) {
  if (from.key === to.key) return { error: '不能将端子连接到自身。' };
  if (graph.edges.some(e => (e.from === from && e.to === to) || (e.from === to && e.to === from))) {
    return { duplicate: true };
  }
  for (const p of [from, to]) {
    const part = p.ownerKind === 'component' && graph.document.components?.find(c => c.id === p.ownerId);
    if (part && isMeasurementProbeComponent(part) && (part[p.portId] ||
        graph.edges.some(e => e.from === p || e.to === p))) {
      return { error: `探针 ${p.ownerId}.${p.portId} 已接线，请先断开原线。` };
    }
  }
  const net = (p: EditorTerminal) => graph.nets.find(n => n.terminals.includes(p));
  const a = net(from), b = net(to);
  if (a && a === b && a.nodeNames.length) return { duplicate: true };
  if (a && b && a !== b && a.nodeNames.length && b.nodeNames.length) {
    const aliases = graph.document.view?.splitNodes;
    const v2 = isWiringV2(graph.document);
    const free = v2 || (graph.document.experiment?.workload as { kind?: string })?.kind === 'circuit-l1';
    const writable = (p: EditorTerminal) =>
      electricalField(graph.document.components?.find(c => c.id === p.ownerId), p.portId, v2);
    if ((aliases || free) && a.nodeNames.length === 1 && b.nodeNames.length === 1 &&
        writable(from) && writable(to) &&
        canRejoinNodes(aliases ?? {}, a.nodeNames[0], b.nodeNames[0], graph.document.components ?? [], free)) return;
    return { error: `不能直接合并已有节点 ${a.nodeNames.join('、')} 与 ${b.nodeNames.join('、')}。` };
  }
}

type ConnectionPlan = { error: string } | { duplicate: true } | { command: CanvasCommand };

function connectionPlan(graph: EditorGraph, wire: ConnectionDecl, tap?: Point): ConnectionPlan {
  const lookup = endpointLookup(graph.terminals);
  const from = lookup(wire.from), to = lookup(wire.to);
  if (!from || !to) return { error: '连接端口不存在或归属不明确，请重新选择。' };
  if ((from.role === 'terminal') !== (to.role === 'terminal') && to.role !== 'measurement') {
    return { error: '电气端子不能直连数值端口，请使用受控源或测量探针。' };
  }
  if (from.role === 'terminal' && to.role === 'terminal') {
    const invalid = graph.diagnostics.find(d => d.pointer.startsWith('/view/openNets'));
    if (invalid) return { error: invalid.message };
    const repair = findSegmentGap(graph.openNets, wire.from, wire.to);
    if (repair?.error) return { error: repair.error };
    if (repair?.graph) return { command: editCanvasSegment(repair.graph, repair.key, true) };
    const check = checkTerminals(graph, from, to);
    if (check?.duplicate) return { duplicate: true };
    if (check?.error) return { error: check.error };
  }
  return { command: createAddConnectionCommand(wire, undefined, tap) };
}

/** 命中和类型校验由画布负责。统一由这里判断重复、短接以及是否正好接回断口。 */
export function planCanvasConnection(doc: SchematicDocument, wire: ConnectionDecl, tap?: Point): ConnectionPlan {
  if (doc.kind !== 'circuit') return { command: createAddConnectionCommand(wire, undefined, tap) };
  return connectionPlan(analyze(doc), wire, tap);
}

/** 兼容旧画布调用方，只报告阻断原因，不执行计划。 */
export function checkCanvasConnection(doc: SchematicDocument, from: ConnectionEndpoint, to: ConnectionEndpoint) {
  const plan = planCanvasConnection(doc, { from, to });
  if ('error' in plan) return { error: plan.error };
  if ('duplicate' in plan) return { duplicate: true };
}

function segmentError(graph: EditorGraph, source: WireGraph, key: string, restore: boolean): string | undefined {
  if (!validWireGraph(source) || !source.segments.some(s => s.key === key)) return '目标线段已变化，请重新选择。';
  const current = graph.openNets.find(g => g.netId === source.netId);
  if (current) {
    // 一次框选可剪去多段。先前同批命令只允许改变 removed，不允许改变线段或接点。
    if (current.removed.includes(key) !== restore ||
        canonicalJson({ ...current, removed: [] }) !== canonicalJson({ ...source, removed: [] })) {
      return '断口记录已变化，请重新选择。';
    }
    return;
  }
  if (restore || source.removed.length) return '断口已变化，请重新选择。';
  const keys = new Set(source.pins.map(p => p.key));
  const match = graph.nets.filter(net => net.terminals.length === keys.size &&
    net.terminals.every(t => keys.has(legacyPin(t))));
  if (match.length !== 1 || new Set(splitGraph(source).terminals.values()).size !== 1 ||
      (match[0].nodeNames.length && !match[0].nodeNames.includes(source.netId))) {
    return '无法唯一定位线段所属的电气网络，请重新选择分支。';
  }
}

/** 删除与接回均按提交时的当前端子集合复核，不能照搬上次绘制时的网络。 */
export function editCanvasSegment(source: WireGraph, key: string, restore = false): CanvasCommand {
  const command = editSegment(source, key, restore);
  return {
    ...command,
    apply(doc) {
      const error = segmentError(analyze(doc), source, key, restore);
      if (error) throw new Error(error);
      return command.apply(doc);
    },
  };
}

/** 仅产生候选版本，调用方决定是否把结果交给工作台事务。失败和重复连接不修改输入。 */
export function planElectricalEdit(graph: EditorGraph, edit: ElectricalEdit): ElectricalEditResult {
  const reject = (error: string): ElectricalEditResult => ({ ok: false, error });
  if (graph.document.kind !== 'circuit') return reject('请在电路工程中编辑电气网络。');
  if (graph.diagnostics.length) return reject(graph.diagnostics[0].message);
  const doc = graph.document;
  const result = (next: SchematicDocument): ElectricalEditResult => {
    const candidate = decodeEditorGraph(next, graph.instancePath);
    return candidate.diagnostics.length ? reject(candidate.diagnostics[0].message) : { ok: true, graph: candidate };
  };
  const withView = () => doc.view?.wires ? doc : { ...doc, view: { ...createDefaultView(), ...doc.view } };
  if (edit.kind === 'cut' || edit.kind === 'reconnect') {
    const restore = edit.kind === 'reconnect';
    const source = restore ? graph.openNets.find(g => g.netId === edit.netId) : edit.graph;
    if (!source) return reject('目标断口不存在，请重新选择。');
    const error = segmentError(graph, source, edit.key, restore);
    if (error) return reject(error);
    return result(editSegment(source, edit.key, restore).apply(withView()));
  }

  const edge = edit.kind === 'connect' ? undefined : graph.edges.find(e => e.id === edit.edgeId);
  if (edit.kind === 'disconnect') {
    if (!edge) return reject('待断开的电气连线不存在。');
    return result(createRemoveConnectionCommand(edge.index).apply(withView()));
  }
  const lookup = endpointLookup(graph.terminals);
  const from = edit.kind === 'connect' ? lookup(edit.from) : edge?.from;
  const to = lookup(edit.to);
  if (!from || !to) return reject('连接端口或目标支路不存在，或端口归属不明确。');
  if (from.role !== 'terminal' || to.role !== 'terminal') {
    return reject(`${from.ownerId}.${from.portId} 与 ${to.ownerId}.${to.portId} 必须都是电气端子。`);
  }
  const endpoint = (p: EditorTerminal): ConnectionEndpoint => {
    const ep = { instanceId: p.ownerId, portId: p.portId };
    return p.ownerKind === 'component' && !lookup(ep)
      ? { instanceId: 'self', componentId: p.ownerId, portId: p.portId } : ep;
  };
  const [first, second] = edit.kind === 'connect' && byKey(from, to) > 0 ? [to, from] : [from, to];
  const plan = connectionPlan(graph, { from: endpoint(first), to: endpoint(second) },
    edit.kind === 'branch' ? edit.tap : undefined);
  if ('error' in plan) return reject(plan.error);
  if ('duplicate' in plan) return { ok: true, graph };
  return result(plan.command.apply(withView()));
}
