import { editCanvasSegment } from './editorGraph.js';
import { getDocumentObstacleRects, nearestPath } from './geometry.js';
import { createAddComponentCommand, createAddConnectionCommand, createBatchCommand, type CanvasCommand } from './history.js';
import { electricalNode, getComponentSize, isScopeInput, isWiringV2, physicalBindings, powerTarget, solvedOutputs } from './library.js';
import { resolveNodePlacement, updateNodePlacement } from './model.js';
import { electricalBranch, splitGraph, type WireGraph } from './wireSegments.js';
import type { ComponentDecl, ConnectionEndpoint, Point, SchematicDocument } from './types.js';

export type MeterType = 'MeasurementProbe' | 'Ammeter' | 'PowerMeter' | 'EnergyMeter';
export interface ElectricalPickup {
  scope: ConnectionEndpoint;
  terminal?: ConnectionEndpoint;
  tap: Point;
  graph: WireGraph;
  keys: string[];
}
type Pin = ConnectionEndpoint & { node: string };
type Branch = { key: string; from: Pin; to: Pin; label: string };
export type MeterSelection = {
  type: MeterType;
  reverse: boolean;
  reference?: string;
  branch?: string;
  targetId?: string;
};

const pinKey = (pin: Pin) => `term:${pin.instanceId}.${pin.portId}`;
const label = (pin: Pin) => pin.instanceId + '.' + pin.portId;
const endpoint = ({ instanceId, portId }: ConnectionEndpoint) => ({ instanceId, portId });
const partOf = (end: ConnectionEndpoint) => end.componentId ?? end.instanceId;

/** 仅在选中同一电气域内寻找参考点，不把隔离支路的端压强制解释为对全局地电压。 */
export function measurementChoices(doc: SchematicDocument, pickup: ElectricalPickup) {
  const { graph, keys } = pickup;
  const v2 = isWiringV2(doc);
  const pins: Pin[] = [];
  const adjacency = new Map<string, Set<string>>();
  for (const part of doc.components ?? []) {
    for (const { portId, field } of physicalBindings(part, v2)) {
      const node = electricalNode(part, portId, v2);
      if (!node) continue;
      pins.push({ instanceId: part.id, portId, node });
      // 高阻感测端只属于其接入的电网，不能把控制侧和输出侧当成可导通的路径。
      if (field !== 'p' && field !== 'n') continue;
      if (!adjacency.has(node)) adjacency.set(node, new Set());
      const other = field === 'p' ? part.n : part.p;
      if (other) adjacency.get(node)!.add(other);
    }
  }
  const positions = new Map(graph.pins.map(pin => [pin.key, pin.point]));
  const onNet = pins.filter(pin => positions.has(pinKey(pin)) && pin.node === graph.netId);
  const source = pickup.terminal ? onNet.find(p => p.instanceId === pickup.terminal!.instanceId && p.portId === pickup.terminal!.portId)
    : onNet.find(p => p.portId !== 'gnd') ?? onNet[0];
  const local = new Set([graph.netId]);
  for (const node of local) for (const next of adjacency.get(node) ?? []) local.add(next);
  const references = new Map<string, Pin>();
  for (const pin of pins) {
    if (pin.node === graph.netId || !local.has(pin.node)) continue;
    if (pin.portId === 'gnd' || !references.has(pin.node)) references.set(pin.node, pin);
  }
  const measured = pickup.terminal ? source :
    onNet.find(p => p.portId === 'drive') ?? onNet.find(p => p.portId === 'controlP') ?? onNet.find(p => p.portId === 'out');
  const returnPin = measured?.portId === 'drive' ? 'n' : measured?.portId === 'out' ? 'ref'
    : measured?.portId === 'controlP' ? 'controlN' : undefined;
  const paired = returnPin && pins.find(p => p.instanceId === measured?.instanceId && p.portId === returnPin && references.has(p.node));
  if (paired) references.set(paired.node, paired);
  const reference = paired || [...references.values()].find(p => p.portId === 'gnd' || p.node === '0' || p.node.endsWith('/0'))
    || [...references.values()].find(p => p.portId === 'n' || p.portId === 'ref');
  const targets = (doc.components ?? []).filter(c => powerTarget(c) && onNet.some(p => p.instanceId === c.id &&
    ['p', 'n', 'out', 'ref'].includes(p.portId)));
  const branches: Branch[] = [];
  const listed = new Set<string>();
  if (!graph.removed.length) for (const key of keys) {
    if (listed.has(key)) continue;
    const branch = electricalBranch(graph, key);
    if (!branch) continue;
    for (const id of branch.keys) listed.add(id);
    const { terminals, gaps } = splitGraph({ ...graph, removed: [...branch.keys] });
    const gap = gaps[0];
    if (!gap || gap.left === gap.right) continue;
    const nearby = (group: string, at: Point) => {
      const distance = (pin: Pin) => {
        const p = positions.get(pinKey(pin))!;
        return Math.hypot(p.x - at.x, p.y - at.y);
      };
      return onNet.filter(p => terminals.get(pinKey(p)) === group)
        .sort((a, b) => distance(a) - distance(b))[0];
    };
    let from = nearby(gap.left, gap.a), to = nearby(gap.right, gap.b);
    if (!from || !to) continue;
    const groupOf = (pin: Pin) => onNet.filter(p => terminals.get(pinKey(p)) === terminals.get(pinKey(pin)));
    const supply = (pin: Pin) => ['p', 'out'].includes(pin.portId) &&
      doc.components?.some(c => c.id === pin.instanceId && ['Voltage', 'PWM', 'ControlledVoltage'].includes(c.type));
    if (groupOf(to).some(supply) || from.portId === 'gnd') [from, to] = [to, from];
    // 在三通上只列最近的一个端子会把两条不同支路显示为同一选项。
    const side = (pin: Pin) => groupOf(pin).map(label).join('、');
    branches.push({ key, from, to, label: side(from) + ' → ' + side(to) });
  }
  return { source, reference, references, branches, targets };
}

function freePosition(doc: SchematicDocument, part: ComponentDecl, tap: Point, rotation: number) {
  const size = getComponentSize(part);
  const w = (rotation % 180 ? size.height : size.width) / 2 + 12;
  const h = (rotation % 180 ? size.width : size.height) / 2 + 12;
  const obstacles = getDocumentObstacleRects(doc);
  const offsets = part.type === 'Ammeter' ? [[0, 0]] : [];
  for (let i = 1; i <= obstacles.length + 1; i++) {
    offsets.push([0, -i * 2 * h], [0, i * 2 * h], [i * 2 * w, 0], [-i * 2 * w, 0]);
  }
  for (const [dx, dy] of offsets) {
    const x = tap.x + dx, y = tap.y + dy;
    if (obstacles.every(r => x + w <= r.x || x - w >= r.x + r.width || y + h <= r.y || y - h >= r.y + r.height)) {
      return { x, y, rotation };
    }
  }
  throw new Error('所选导线附近没有足够空间，请移动元件后重试。');
}

/** 从被测元件的正端引入串联表。外部支路留在原节点，原有电压表仍随被测端子。 */
function splitPositivePin(doc: SchematicDocument, terminal: ConnectionEndpoint, meter: ComponentDecl) {
  const probes = new Set(doc.components?.filter(c => c.type === 'MeasurementProbe').map(c => c.id));
  const move = (p: ConnectionEndpoint) => partOf(p) === partOf(terminal) && p.portId === terminal.portId
    ? { instanceId: meter.id, portId: 'p' } : p;
  const connections = doc.connections?.map(w => {
    if (probes.has(partOf(w.from)) || probes.has(partOf(w.to))) return w;
    const from = move(w.from), to = move(w.to);
    return from === w.from && to === w.to ? w : { ...w, from, to };
  });
  const components = doc.components?.map(c => {
    if (c.id !== partOf(terminal)) return c;
    const next = { ...c };
    delete next.p;
    return next;
  });
  return { ...doc, connections, components };
}

/** 功率、能量组合由普通元件组成。一次提交全部布线，撤销时恢复原端子与端口展开状态。 */
function powerAssembly(pickup: ElectricalPickup, type: 'PowerMeter' | 'EnergyMeter', id: string, reverse: boolean): CanvasCommand {
  let before: SchematicDocument;
  return {
    category: 'model', label: type === 'PowerMeter' ? '插入功率表并接线' : '插入能量表并接线',
    apply(doc) {
      before = doc;
      const target = doc.components?.find(c => c.id === id && powerTarget(c));
      if (!target) throw new Error('被测元件的端子已变化，请重新选择。');
      const bindings = physicalBindings(target);
      const terminal = (field: string) => ({ instanceId: id, portId: bindings.find(b => b.field === field)!.portId });
      const positive = terminal('p'), negative = terminal('n');
      let next = doc;
      const used = new Set([...(doc.components ?? []).map(c => c.id), ...(doc.instances ?? []).map(i => i.instanceId)]);
      function add(type: MeterType, extra: Partial<ComponentDecl> = {}) {
        let number = 1;
        while (used.has(type + '_' + number)) number++;
        const part = { ...extra, type, id: type + '_' + number };
        used.add(part.id);
        next = createAddComponentCommand(part, freePosition(next, part, pickup.tap, 0)).apply(next);
        return part;
      }
      const pin = (c: ComponentDecl, portId = 'out') => ({ instanceId: c.id, portId });
      const connect = (from: ConnectionEndpoint, to: ConnectionEndpoint) => {
        next = createAddConnectionCommand({ from, to }).apply(next);
      };
      let current: ConnectionEndpoint;
      if (solvedOutputs(target).some(p => p.portId === 'current')) {
        const pos = resolveNodePlacement(next, 'component', id);
        next = updateNodePlacement(next, 'component', id, { ...pos, showMeasurements: true });
        current = pin(target, 'current');
      } else {
        if (doc.view?.openNets?.some(g => g.pins.some(p => p.key === `term:${id}.${positive.portId}`))) {
          throw new Error('请先接回被测元件正端的断线，再串入电流表。');
        }
        const ammeter = add('Ammeter', { p: target.p });
        next = splitPositivePin(next, positive, ammeter);
        connect(pin(ammeter, 'n'), positive);
        current = pin(ammeter);
      }
      const voltage = add('MeasurementProbe');
      connect(positive, pin(voltage, 'p'));
      connect(negative, pin(voltage, 'n'));
      const power = add('PowerMeter', { sign: type === 'PowerMeter' && reverse ? -1 : 1 });
      connect(pin(voltage), pin(power, 'voltage'));
      connect(current, pin(power, 'current'));
      if (type === 'EnergyMeter') {
        const energy = add('EnergyMeter', { sign: reverse ? -1 : 1 });
        connect(pin(power), pin(energy, 'power'));
        connect(pin(energy), pickup.scope);
      } else connect(pin(power), pickup.scope);
      return next;
    },
    revert: () => before,
  };
}

/** 对候选文档切线、插表、接示波器。任一步失败都不会提交历史。 */
export function insertMeter(doc: SchematicDocument, pickup: ElectricalPickup, selection: MeterSelection): CanvasCommand {
  const { scope, graph, tap } = pickup;
  const { type, reverse } = selection;
  const target = doc.components?.find(c => c.id === partOf(scope));
  if (!isScopeInput(target, scope.portId) || doc.connections?.some(w => partOf(w.to) === partOf(scope) && w.to.portId === scope.portId)) {
    throw new Error('示波器输入已占用或不存在，请选择空闲通道。');
  }
  const { source, references, branches, targets } = measurementChoices(doc, pickup);
  if (!source) throw new Error('找不到被测节点，请重新选择电气导线。');
  const commands: CanvasCommand[] = [];
  const used = new Set([...(doc.components ?? []).map(c => c.id), ...(doc.instances ?? []).map(i => i.instanceId)]);
  let serial = 1;
  while (used.has(type + '_' + serial)) serial++;
  const part: ComponentDecl = { id: type + '_' + serial, type };
  const meter = (portId: string) => ({ instanceId: part.id, portId });
  let rotation = 0;
  if (type === 'MeasurementProbe') {
    const reference = references.get(selection.reference ?? '');
    if (!reference) throw new Error('请选择同一电气域内的参考端。');
    commands.push(createAddConnectionCommand({ from: endpoint(source), to: meter(reverse ? 'n' : 'p') }, undefined, pickup.terminal ? undefined : tap),
      createAddConnectionCommand({ from: endpoint(reference), to: meter(reverse ? 'p' : 'n') }));
  } else if (type === 'Ammeter') {
    const branch = branches.find(b => b.key === selection.branch);
    if (!branch) throw new Error('请选择电流流经的具体支路，不能在已断开的导线或旁路上串表。');
    const { from, to, key } = branch;
    const segment = graph.segments.find(s => s.key === key)!;
    const pos = nearestPath([segment], tap)!;
    const a = graph.pins.find(p => p.key === pinKey(from))!.point;
    const b = graph.pins.find(p => p.key === pinKey(to))!.point;
    rotation = (pos.horizontal ? a.x <= b.x ? 0 : 180 : a.y <= b.y ? 90 : 270);
    if (reverse) rotation = (rotation + 180) % 360;
    commands.push(editCanvasSegment(graph, key),
      createAddConnectionCommand({ from: endpoint(from), to: meter(reverse ? 'n' : 'p') }),
      createAddConnectionCommand({ from: endpoint(to), to: meter(reverse ? 'p' : 'n') }));
  } else {
    if (!targets.some(c => c.id === selection.targetId)) throw new Error('请选择导线相连的被测元件。');
    if (isWiringV2(doc)) return powerAssembly(pickup, type, selection.targetId!, reverse);
    part.targetId = selection.targetId;
    part.sign = reverse ? -1 : 1;
  }
  commands.unshift(createAddComponentCommand(part, freePosition(doc, part, tap, rotation)));
  commands.push(createAddConnectionCommand({ from: meter('out'), to: scope }));
  return createBatchCommand('插入测量元件并接入示波器', commands);
}
