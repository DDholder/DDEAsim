import type { ClockSpec, ConnectionEndpoint, InstanceDecl, PortDecl, SchematicDocument } from '@ddea/canvas';
import { isCircuitL1 } from './circuitExperiment.js';
import { gateNames, hardwareIssue, type JointDriver } from './hardwareDrive.js';
export type { JointDriver } from './hardwareDrive.js';

export type Measurement =
  | { portId: string; kind: 'stimulus'; initial: number; changes?: { time: number; value: number }[] }
  | { portId: string; kind: 'voltage'; p: string; n: string }
  | { portId: string; kind: 'current'; component: string; sign: 1 | -1 };

export interface ContinuousBinding {
  id: string;
  sensePort: string;
  commandPort: string;
  controlP: string;
  controlN: string;
  p: string;
  n: string;
}

export interface Coupling {
  version: 1;
  measurements: Measurement[];
  drivers: JointDriver[];
  continuous?: ContinuousBinding[];
}

export function isCoupled(doc: SchematicDocument) {
  return isCircuitL1(doc) && (doc.experiment?.workload as { mode?: string }).mode === 'unified';
}

export function couplingOf(doc: SchematicDocument): Coupling | undefined {
  const config = doc.experiment?.coupling as Coupling | undefined;
  const rows = (items: unknown) => Array.isArray(items) && items.every(item => item && typeof item === 'object');
  if (!isCoupled(doc) || config?.version !== 1 || !rows(config.measurements) || !rows(config.drivers) ||
      (config.continuous !== undefined && !rows(config.continuous))) return;
  return config;
}

// 未经原生预检时，只在内存保存本次选择或手工录入的声明，不能混入模型摘要。
const previewPorts = new WeakMap<InstanceDecl, PortDecl[]>();

/** 优先使用已展开的工程树。临时显示端口不能进入保存、冻结或撤销历史。 */
export function jointDiagram(doc: SchematicDocument, ports?: unknown[]): SchematicDocument {
  if (!isCoupled(doc) || !doc.instances?.length) return doc;
  let changed = false;
  const instances = doc.instances.map(instance => {
    const descriptors: PortDecl[] = [];
    for (const entry of ports ?? []) {
      const port = entry as PortDecl & { path: string[] };
      if (!port?.portId || !Array.isArray(port.path) || port.path.length !== 1 || port.path[0] !== instance.instanceId) continue;
      const { path: _, ...decl } = port;
      descriptors.push({ ...decl, name: decl.name ?? decl.portId });
    }
    const data = descriptors.length ? descriptors : previewPorts.get(instance);
    if (!data?.length) return instance;
    changed = true;
    return { ...instance, ports: data };
  });
  return changed ? { ...doc, instances } : doc;
}

/** 端口接线与测量分开保存。断线后只保留表笔位置，不猜测替代信号。 */
export function bindJointPort(doc: SchematicDocument, instanceId: string, port: PortDecl, rootPortId: string): SchematicDocument {
  if (!isCoupled(doc) || !doc.instances?.some(item => item.instanceId === instanceId)) {
    throw new Error('没有找到要接线的控制实例。');
  }
  const input = port.direction === 'input';
  const root = doc.ports.find(p => p.portId === rootPortId);
  if (rootPortId && (!root || root.direction !== (input ? 'output' : 'input') ||
      root.kind !== port.kind || root.width !== port.width || root.dtype !== port.dtype || root.unit !== port.unit)) {
    throw new Error('请检查根端口的方向、类型、宽度和单位。');
  }
  const connections = (doc.connections ?? []).filter(wire => {
    const endpoint = input ? wire.to : wire.from;
    const other = input ? wire.from : wire.to;
    return !(endpoint.instanceId === instanceId && endpoint.portId === port.portId && other.instanceId === 'self');
  });
  if (root) {
    const self = { instanceId: 'self', portId: rootPortId };
    const peer = { instanceId, portId: port.portId };
    const to = input ? peer : self;
    if (connections.some(wire => wire.to.instanceId === to.instanceId && wire.to.portId === to.portId)) {
      throw new Error('该端口已有驱动，请先断开原接线。');
    }
    connections.push({ from: input ? self : peer, to });
  }
  return { ...doc, connections };
}

export function startJoint(doc: SchematicDocument): SchematicDocument {
  if (!isCircuitL1(doc) || isCoupled(doc)) throw new Error('请从普通 L1 电路创建联合实验。');
  const experiment = { ...doc.experiment };
  for (const key of ['controls', 'drives', 'feedback', 'fixedDuty', 'dutySource', 'inputs', 'inputSequence', 'coupling']) {
    const current = experiment[key];
    if (current !== undefined && !(Array.isArray(current) && !current.length)) {
      throw new Error('请先处理原控制列表、驱动和反馈绑定。创建联合实验不会自动替换旧控制器。');
    }
    delete experiment[key];
  }
  if ((experiment.workload as { mode?: string })?.mode === 'pi') throw new Error('旧 PI 工程请通过升级副本迁移。');
  experiment.workload = { kind: 'circuit-l1', mode: 'unified' };
  experiment.coupling = { version: 1, measurements: [], drivers: [] };
  return { ...doc, experiment };
}

export interface JointInterface {
  projectId: string;
  interfaceVersion: string;
  ports: PortDecl[];
  clocks: ClockSpec[];
}

function identifier(s: unknown): s is string {
  return typeof s === 'string' && !!s && !/[\s/\\]/.test(s);
}

function scalar(port: PortDecl) {
  if (!port || !identifier(port.portId) || !['input', 'output'].includes(port.direction) ||
    port.kind !== 'signal' || port.width !== 1 || port.dtype !== 'double' ||
    typeof port.unit !== 'string' || !port.unit.trim() || !identifier(port.clockId)) {
    throw new Error('接口需要唯一端口标识、输入或输出方向、标量双精度信号、单位与时钟标识。');
  }
}

export function readJointInterface(text: string): JointInterface {
  let model: SchematicDocument;
  try { model = JSON.parse(text); } catch { throw new Error('控制模板不是有效的 JSON。'); }
  if (!model || model.kind !== 'control' || !identifier(model.projectId) || !identifier(model.interfaceVersion) ||
    !Array.isArray(model.ports) || model.ports.length === 0 || !Array.isArray(model.clocks ?? []) ||
    !Array.isArray(model.components ?? []) || model.components?.some(c => !c || c.cblock || c.type === 'CBlock')) {
    throw new Error('请选择声明了工程标识、接口版本和信号端口的内置控制模板。');
  }
  const ports = model.ports.map(port => {
    scalar(port);
    const { portId, unit, direction, clockId } = port;
    const name = typeof port.name === 'string' ? port.name : portId;
    return { portId, name, unit, direction, clockId, kind: 'signal', dtype: 'double', width: 1 } as PortDecl;
  });
  const clocks = (model.clocks ?? []).map(c => {
    if (!c || !identifier(c.clockId) || !(Number.isFinite(c.period) && c.period > 0) ||
      (c.phase !== undefined && !(Number.isFinite(c.phase) && c.phase >= 0 && c.phase < c.period))) {
      throw new Error('控制模板的时钟周期或相位无效。');
    }
    return { clockId: c.clockId, period: c.period, ...(c.phase !== undefined && { phase: c.phase }) };
  });
  return { projectId: model.projectId, interfaceVersion: model.interfaceVersion, ports, clocks };
}

function mergeClock(doc: SchematicDocument, port: PortDecl, source?: ClockSpec): SchematicDocument {
  if (port.clockId === 'continuous') return doc;
  const clocks = doc.clocks ?? [];
  const previous = clocks.find(c => c.clockId === port.clockId);
  const clock = source ?? previous;
  if (!clock || clock.clockId !== port.clockId || !Number.isFinite(clock.period) || clock.period <= 0 ||
    !Number.isFinite(clock.phase ?? 0) || (clock.phase ?? 0) < 0 || (clock.phase ?? 0) >= clock.period) {
    throw new Error(`请填写时钟 ${port.clockId} 的正周期和有效相位。`);
  }
  if (previous && previous.period === clock.period && (previous.phase ?? 0) === (clock.phase ?? 0)) return doc;
  if (previous && doc.ports.some(p => p.clockId === port.clockId)) {
    throw new Error(`时钟 ${port.clockId} 已被其他根端口使用，周期或相位不一致。`);
  }
  return { ...doc, clocks: [...clocks.filter(c => c.clockId !== clock.clockId), clock] };
}

export function addJointRoot(doc: SchematicDocument, port: PortDecl, clock?: ClockSpec): SchematicDocument {
  scalar(port);
  if (doc.ports.some(p => p.portId === port.portId)) throw new Error(`根端口 ${port.portId} 重名。`);
  return { ...mergeClock(doc, port, clock), ports: [...doc.ports, port] };
}

export function addJointInstance(doc: SchematicDocument, instanceId: string, relativePath: string,
  spec: JointInterface, createRoots: boolean, prefix: string, overrides: Record<string, number> = {}): SchematicDocument {
  if (!isCoupled(doc) || !identifier(instanceId) || instanceId === 'self' ||
    doc.instances?.some(item => item.instanceId === instanceId) || doc.components?.some(c => c.id === instanceId)) {
    throw new Error('请填写不与其他实例、元件或 self 冲突的实例标识。');
  }
  const path = relativePath;
  const stem = path.slice(0, -5);
  if (!path.endsWith('.ddea') || !stem || /[\\/:*?"<>|\u0000-\u001f]/.test(path) ||
    stem.trim() !== stem || stem.endsWith('.') || /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)/i.test(stem)) {
    throw new Error('请填写与电路同目录的 .ddea 文件名，不能含路径分隔符、盘符、保留名或首尾空格。');
  }
  if (!identifier(spec.projectId) || !identifier(spec.interfaceVersion) || !spec.ports.length ||
    new Set(spec.ports.map(p => p.portId)).size !== spec.ports.length ||
    new Set(spec.clocks.map(c => c.clockId)).size !== spec.clocks.length) {
    throw new Error('请填写控制模板工程标识、接口版本与不重名的端口、时钟。');
  }
  spec.ports.forEach(scalar);
  if (Object.entries(overrides).some(([key, value]) => !identifier(key) || !Number.isFinite(value))) {
    throw new Error('实例覆盖需要有效的参数标识与有限数值。');
  }
  const instance: InstanceDecl = { instanceId, targetProjectId: spec.projectId, relativePath: path,
    interfaceVersion: spec.interfaceVersion, fidelity: 'L1', overrides };
  let next: SchematicDocument = { ...doc, instances: [...doc.instances ?? [], instance] };
  if (createRoots) {
    const commandIds = spec.ports.filter(p => p.clockId === 'continuous' && p.direction === 'output').map(p => prefix + p.portId);
    for (const port of spec.ports) {
      const portId = prefix + port.portId;
      const input = port.direction === 'input';
      const root: PortDecl = { portId, name: port.name || portId, kind: 'signal', width: 1, dtype: 'double',
        direction: input ? 'output' : 'input', clockId: port.clockId, unit: port.unit,
        ...(input && { directInputs: port.clockId === 'continuous' ? commandIds : [] }) };
      next = addJointRoot(next, root, spec.clocks.find(c => c.clockId === port.clockId));
      next = bindJointPort(next, instanceId, port, portId);
    }
  }
  previewPorts.set(instance, spec.ports);
  return next;
}

export function removeJointRoot(doc: SchematicDocument, id: string): SchematicDocument {
  const config = couplingOf(doc);
  if (doc.connections?.some(w => [w.from, w.to].some(ep => ep.instanceId === 'self' && ep.portId === id)) ||
    doc.ports.some(p => p.directInputs?.includes(id)) || config?.measurements.some(m => m.portId === id) ||
    config?.drivers.some(d => d.dutyPort === id || d.enablePort === id || (d.mode === 'hardware' && d.adc.portId === id)) ||
    config?.continuous?.some(c => c.sensePort === id || c.commandPort === id)) {
    throw new Error('请先解除此根端口的连线、直接依赖和实验绑定。');
  }
  return { ...doc, ports: doc.ports.filter(p => p.portId !== id) };
}

export function connectJointEnds(doc: SchematicDocument, projected: SchematicDocument,
  from: ConnectionEndpoint, to: ConnectionEndpoint): SchematicDocument {
  const decl = (ep: ConnectionEndpoint) => (ep.instanceId === 'self' ? doc.ports :
    projected.instances?.find(i => i.instanceId === ep.instanceId)?.ports)?.find(p => p.portId === ep.portId);
  const a = decl(from), b = decl(to);
  if (!a || !b || a.direction !== 'output' || b.direction !== 'input' || a.kind !== b.kind ||
    a.dtype !== b.dtype || a.width !== b.width || a.unit !== b.unit ||
    (from.instanceId === 'self' && to.instanceId === 'self')) throw new Error('请选择兼容的信号来源和目的端口。');
  if (doc.connections?.some(w => w.to.instanceId === to.instanceId && w.to.portId === to.portId)) {
    throw new Error('目标端口已有驱动，请先解除旧连线。');
  }
  return { ...doc, connections: [...doc.connections ?? [], { from, to }] };
}

export function coupledChannel(doc: SchematicDocument, endpoint: ConnectionEndpoint) {
  const id = endpoint.componentId ?? endpoint.instanceId;
  if (id === 'self' && doc.ports.some(port => port.portId === endpoint.portId && port.kind === 'signal')) {
    return 'Y' + JSON.stringify([endpoint.portId]);
  }
  if (!doc.instances?.some(instance => instance.instanceId === id)) return;
  const link = doc.connections?.find(wire =>
    wire.from.instanceId === id && wire.from.portId === endpoint.portId && wire.to.instanceId === 'self');
  return link && 'Y' + JSON.stringify([link.to.portId]);
}

export function couplingIssue(doc: SchematicDocument): string | undefined {
  if (!isCoupled(doc)) return;
  const config = couplingOf(doc);
  if (!config) return '联合绑定缺少受支持的版本、测量或驱动列表。请检查工程文件。';
  if (['controls', 'drives', 'feedback', 'fixedDuty', 'dutySource', 'inputs', 'inputSequence'].some(key => doc.experiment?.[key] !== undefined)) {
    return '联合实验不能同时声明旧控制列表、驱动或单路反馈。';
  }
  const ports = new Set<string>();
  const drivers = new Set<string>();
  for (const item of config.measurements) {
    if (!item.portId || ports.has(item.portId)) return '请为每项测量或激励选择不同的根输出端口。';
    ports.add(item.portId);
    if (item.kind === 'stimulus') {
      if (!Number.isFinite(item.initial) || (item.changes !== undefined && (!Array.isArray(item.changes) ||
        item.changes.some((change, index) => !Number.isFinite(change?.time) || !Number.isFinite(change?.value) ||
          change.time <= 0 || change.time >= Number(doc.experiment?.endTime) || (index > 0 && change.time <= item.changes![index - 1].time))))) {
        return `激励 ${item.portId} 需要有限初值，变化时刻须严格递增且位于起点和终点之间。`;
      }
    } else if (item.kind === 'voltage') {
      if (!item.p || !item.n || item.p === item.n) return `电压测量 ${item.portId} 需要两个不同的节点。`;
    } else if (item.kind === 'current') {
      if (!item.component || ![1, -1].includes(item.sign)) return `请为电流测量 ${item.portId} 选择支路和参考方向。`;
    } else return '该测量类型未开放。';
  }
  for (const d of config.drivers) {
    if (!d.id || drivers.has(d.id) || !d.dutyPort || !Number.isFinite(d.frequency) || d.frequency <= 0 || !Number.isFinite(d.initialDuty) ||
        d.initialDuty < 0 || d.initialDuty > 1 || !['ideal', 'synchronous', 'hardware'].includes(d.mode) || d.enablePort === d.dutyPort) {
      return `请检查驱动 ${d.id} 的端口、载波频率、工作方式与初始占空比。`;
    }
    for (const name of gateNames(d)) {
      if (drivers.has(name)) return '主门极和互补低管的标识不能重复。';
      drivers.add(name);
    }
    if (d.mode === 'hardware') {
      const issue = hardwareIssue(doc, d, config.measurements);
      if (issue) return `驱动 ${d.id} · ${issue}`;
    }
  }
  const continuous = new Set<string>();
  for (const link of config.continuous ?? []) {
    if (!identifier(link.id) || continuous.has(link.id) || !link.sensePort || !link.commandPort ||
      !link.controlP || !link.controlN || !link.p || !link.n || link.controlP === link.controlN || link.p === link.n) {
      return '请为连续反馈填写唯一支路标识、采集端口和命令端口，并分别选择两个不同的测量和驱动节点。';
    }
    continuous.add(link.id);
  }
}
