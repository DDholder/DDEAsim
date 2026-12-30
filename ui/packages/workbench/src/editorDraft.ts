import { decodeEditorGraph, isLocalSignalBlock, matchesRouteGraph, type RouteGraph, type SchematicDocument } from '@ddea/canvas';
import { controllerId } from './controllerWiring.js';
import { instrumentDiagram } from './measurements.js';

// 独立草稿只承载可编辑内容。基准摘要用于冲突检查，不表示已经取得原生信任。
const format = 'DDEAsim.editorDraft';
const version = 1;
// 与桌面宿主的大小上限一致，按写入文件的 UTF-8 字节数计算。
export const editorDraftMaxBytes = 16 * 1024 * 1024;

function checkSize(text: string): string {
  if (text.length > editorDraftMaxBytes || new TextEncoder().encode(text).length > editorDraftMaxBytes) {
    throw new Error('草稿超过 16 MiB，无法安全读写。');
  }
  return text;
}
const forbidden = new Set(['__proto__', 'prototype', 'constructor']);
type RecordValue = Record<string, unknown>;

function requireShape(valid: unknown, field: string): asserts valid {
  if (!valid) throw new Error(`草稿中的「${field}」缺失或格式错误，未替换当前工程。`);
}

function record(value: unknown): value is RecordValue {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function id(value: unknown): value is string {
  return typeof value === 'string' && !!value.trim() && !forbidden.has(value);
}

function coordinate(value: unknown): value is number {
  return typeof value === 'number' && Math.abs(value) <= Number.MAX_SAFE_INTEGER;
}

function checkData(value: unknown, depth = 0): void {
  if (depth > 128) throw new Error('草稿嵌套层数过多，无法安全读取。');
  if (typeof value === 'number') requireShape(Number.isFinite(value), '数值');
  if (value === null || typeof value !== 'object') return;
  for (const [key, item] of Object.entries(value)) {
    if (forbidden.has(key)) throw new Error('草稿含有不安全的字段名，已拒绝读取。');
    checkData(item, depth + 1);
  }
}

function rows(value: unknown, field: string, unique?: string): RecordValue[] {
  if (value === undefined) return [];
  requireShape(Array.isArray(value) && value.every(record), field);
  if (unique) {
    const keys = value.map(v => v[unique]);
    requireShape(keys.every(id) && new Set(keys).size === keys.length, `${field}的标识`);
  }
  return value;
}

function checkPorts(value: unknown): void {
  for (const p of rows(value, '端口', 'portId')) {
    requireShape(typeof p.name === 'string' && typeof p.unit === 'string' &&
      (p.direction === 'input' || p.direction === 'output' || p.direction === 'inout') &&
      (p.kind === 'physical' || p.kind === 'signal' || p.kind === 'trigger') &&
      typeof p.width === 'number' && Number.isInteger(p.width) && p.width > 0 && id(p.dtype), '端口定义');
    if (p.directInputs !== undefined) requireShape(Array.isArray(p.directInputs) && p.directInputs.every(id), '直接馈通输入');
  }
}

function checkParts(value: unknown) {
  const parts = rows(value, '元件', 'id');
  for (const c of parts) {
    requireShape(id(c.type) && c.id !== 'self', '元件类型或标识');
    if (c.directInputs !== undefined) requireShape(Array.isArray(c.directInputs) && c.directInputs.every(id), '元件直接馈通输入');
    checkPorts(c.ports);
    for (const key of ['p', 'n', 'gnd', 'drive']) {
      if (c[key] !== undefined) requireShape(id(c[key]), `${c.id}.${key}`);
    }
    if (c.cblock !== undefined) {
      requireShape(record(c.cblock), 'C-Block');
      for (const k of ['params', 'inputs', 'outputs', 'state']) rows(c.cblock[k], 'C-Block 端口', 'id');
    }
  }
  return parts;
}

function checkWires(value: unknown) {
  const wires = rows(value, '连线');
  const used = new Set<string>();
  for (const w of wires) {
    if (w.id !== undefined) {
      requireShape(id(w.id) && !used.has(w.id), '连线标识');
      used.add(w.id);
    }
    if (w.netName !== undefined) requireShape(typeof w.netName === 'string', '电气网络名称');
    for (const ep of [w.from, w.to]) {
      requireShape(record(ep) && id(ep.portId) && id(ep.componentId ?? ep.instanceId), '连线端点');
    }
  }
  return wires;
}

const point = (v: unknown) => record(v) && coordinate(v.x) && coordinate(v.y);

/** 草稿可以含未接完的线。这里只校验布局内部引用，恢复时再按实际端子决定是否复用。 */
function validDraftRoute(key: string, value: unknown): boolean {
  if (!record(value) || value.key !== key || typeof value.signature !== 'string' || !record(value.taps) ||
      !Array.isArray(value.pins) || !value.pins.every(p => record(p) && id(p.id) && point(p.point)) ||
      !Array.isArray(value.nodes) || !value.nodes.every(n => record(n) && point(n.point) &&
        (n.locked === undefined || typeof n.locked === 'boolean') &&
        (n.manualAxis === undefined || n.manualAxis === 'x' || n.manualAxis === 'y' || n.manualAxis === 'both'))) return false;
  const graph = value as unknown as RouteGraph;
  return matchesRouteGraph(graph, graph.signature, graph.pins);
}

function checkView(view: RecordValue, owners: Set<unknown>, controller?: string): void {
  if (view.viewport !== undefined) {
    const v = view.viewport;
    requireShape(record(v) && coordinate(v.panX) && coordinate(v.panY) &&
      coordinate(v.zoom) && v.zoom > 0, '视口');
  }
  if (view.gridSize !== undefined) requireShape(coordinate(view.gridSize) && view.gridSize > 0, '网格间距');
  if (view.snapToGrid !== undefined) requireShape(typeof view.snapToGrid === 'boolean', '网格吸附');
  for (const key of ['components', 'ports', 'instances']) {
    const map = view[key];
    if (map !== undefined) requireShape(record(map) && Object.values(map).every(p =>
      record(p) && point(p) && (p.rotation === undefined || Number.isFinite(p.rotation)) &&
      [p.width, p.height].every(v => v === undefined || (coordinate(v) && v > 0))), '画布位置或尺寸');
  }
  if (view.wires !== undefined) {
    requireShape(record(view.wires) && Object.values(view.wires).every(w => record(w) &&
      Array.isArray(w.waypoints) && w.waypoints.every(point) && (w.tap === undefined || point(w.tap))), '导线折点或抽头');
  }
  if (view.netRoutes !== undefined) {
    requireShape(record(view.netRoutes) && Object.values(view.netRoutes).every(r => record(r) &&
      typeof r.signature === 'string' && typeof r.rail === 'boolean' && (r.ground === undefined || point(r.ground)) &&
      Array.isArray(r.branches) && r.branches.every(path => Array.isArray(path) && path.length >= 2 && path.every(point))), '母线和引线布局');
  }
  if (view.routeGraphs !== undefined) {
    requireShape(record(view.routeGraphs) && Object.entries(view.routeGraphs)
      .every(([key, graph]) => validDraftRoute(key, graph)), '路由布局和支路引用');
  }
  if (view.splitNodes !== undefined) requireShape(record(view.splitNodes) &&
    Object.values(view.splitNodes).every(id), '拆分节点');
  checkWires(view.terminalLinks);
  checkWires(view.voltageLinks);
  if (view.controllerWiring !== undefined) requireShape(view.controllerWiring === 1, '控制器接线版本');
  if (view.buckDrive !== undefined) {
    const drive = view.buckDrive;
    requireShape(record(drive), '驱动状态');
    for (const key of ['ref', 'gate', 'sample', 'feedback', 'command']) {
      if (drive[key] !== undefined) requireShape(typeof drive[key] === 'boolean', '驱动状态');
    }
    for (const key of ['source', 'pwm', 'standby']) {
      if (drive[key] != null) requireShape(id(drive[key]), '驱动端点');
    }
  }
  if (view.openNets !== undefined) rows(view.openNets, '断口', 'netId');
  if (view.instruments !== undefined) {
    const local = view.instruments;
    requireShape(record(local) && Array.isArray(local.components) && Array.isArray(local.connections), '本地仪器');
    const targets = new Set<unknown>();
    const meters = new Set<unknown>();
    for (const c of checkParts(local.components)) {
      requireShape(!owners.has(c.id) && id(c.type) && (isLocalSignalBlock(c.type) ||
        (c.type === 'MeasurementProbe' && Object.keys(c).every(key => key === 'id' || key === 'type'))), '本地仪器类型或标识');
      targets.add(c.id);
      if (c.type === 'MeasurementProbe') meters.add(c.id);
    }
    for (const w of checkWires(local.connections)) {
      requireShape(record(w.to) && (targets.has(w.to.componentId ?? w.to.instanceId) ||
        (controller && (w.to.componentId ?? w.to.instanceId) === controller && record(w.from) &&
          w.from.portId === 'out' && meters.has(w.from.componentId ?? w.from.instanceId))), '本地仪器的目标端点');
    }
  }
}

/** 允许工程暂时缺线、缺负载或未完成参数设置，不执行求解校验。 */
function checkDocument(value: unknown): asserts value is SchematicDocument {
  requireShape(record(value) && id(value.projectId) && id(value.schemaVersion) && id(value.interfaceVersion) &&
    (value.kind === 'circuit' || value.kind === 'control') && Array.isArray(value.ports), '工程头');
  checkPorts(value.ports);
  const owners = new Set(checkParts(value.components).map(c => c.id));
  for (const i of rows(value.instances, '实例', 'instanceId')) {
    requireShape(!owners.has(i.instanceId) && i.instanceId !== 'self' && id(i.targetProjectId) && id(i.relativePath), '实例引用');
    checkPorts(i.ports);
    owners.add(i.instanceId);
  }
  checkWires(value.connections);
  rows(value.parameters, '参数', 'parameterId');
  rows(value.probes, '探针', 'probeId');
  rows(value.clocks, '时钟', 'clockId');
  rows(value.resources, '资源');
  rows(value.pathOverrides, '覆盖项');
  if (value.experiment !== undefined) {
    requireShape(record(value.experiment), '实验配置');
    if (value.experiment.wiringVersion === 2 && value.experiment.wiring !== undefined) {
      const graph = value.experiment.wiring;
      requireShape(record(graph) && Array.isArray(graph.components) && Array.isArray(graph.connections), '信号接线图');
      checkParts(graph.components);
      checkWires(graph.connections);
      for (const instance of rows(graph.interfaces, '对外端口表', 'instanceId')) checkPorts(instance.ports);
    }
  }
  if (value.view !== undefined) {
    requireShape(record(value.view), '画布');
    checkView(value.view, owners, controllerId(value as SchematicDocument));
  }
  const doc = value as SchematicDocument;
  if (doc.view?.openNets?.length || doc.view?.instruments) {
    // 断口可能指向仪器接线。仅在副本上展开，恢复时返回原存储形式。
    const diagram = instrumentDiagram(structuredClone(doc));
    const graph = decodeEditorGraph(diagram);
    const problem = graph.diagnostics.find(d => d.pointer.startsWith('/view/openNets'));
    if (problem) throw new Error(`草稿断口损坏。${problem.message}`);
    if (graph.openNets.length) {
      const closed = decodeEditorGraph({ ...diagram, view: { ...diagram.view!, openNets: [] } });
      for (const gap of graph.openNets) {
        const valid = closed.nets.some(net => {
          if (net.nodeNames.length && !net.nodeNames.includes(gap.netId)) return false;
          const pins = new Set(net.terminals.map(t => `term:${t.ownerId}.${t.portId}`));
          return gap.pins.every(p => pins.has(p.key));
        });
        requireShape(valid, '断口所属电气网络');
      }
    }
    const local = doc.view.instruments;
    if (local) {
      const ids = new Set(local.components.map(c => c.id));
      const controller = controllerId(doc);
      requireShape(diagram.components?.filter(c => ids.has(c.id)).length === ids.size &&
        (diagram.connections ?? []).filter(w => ids.has(w.to.componentId ?? w.to.instanceId) ||
          (controller && (w.to.componentId ?? w.to.instanceId) === controller && ids.has(w.from.componentId ?? w.from.instanceId))).length === local.connections.length,
        '本地仪器的接线或归属');
    }
  }
}

export function serializeEditorDraft(doc: SchematicDocument, savedDigest: string): string {
  requireShape(id(savedDigest), '基准摘要');
  checkData(doc);
  checkDocument(doc);
  return checkSize(JSON.stringify({
    format, version, base: { projectId: doc.projectId, kind: doc.kind, digest: savedDigest }, document: doc,
  }));
}

/** 只有格式、版本和内部身份均有效的草稿才可作为冲突副本打开。 */
export function inspectEditorDraft(text: string, current: SchematicDocument, savedDigest: string) {
  checkSize(text);
  let draft: unknown;
  try {
    draft = JSON.parse(text);
  } catch {
    throw new Error('无法解析草稿，请检查文件是否完整。');
  }
  checkData(draft);
  if (!record(draft) || draft.format !== format || draft.version !== version) {
    throw new Error('该文件不是支持的 DDEAsim 编辑草稿版本。');
  }
  const { base, document } = draft;
  requireShape(record(base) && id(base.projectId) && id(base.digest) &&
    (base.kind === 'circuit' || base.kind === 'control'), '基准工程');
  checkDocument(document);
  if (document.projectId !== base.projectId || document.kind !== base.kind ||
      document.schemaVersion !== current.schemaVersion || document.interfaceVersion !== current.interfaceVersion) {
    throw new Error('草稿内的工程标识、类型或接口版本不一致。');
  }
  return { document, conflict: base.projectId !== current.projectId ||
    base.kind !== current.kind || base.digest !== savedDigest };
}

export function restoreEditorDraft(text: string, current: SchematicDocument, savedDigest: string): SchematicDocument {
  const { document, conflict } = inspectEditorDraft(text, current, savedDigest);
  if (conflict) {
    throw new Error('草稿的基准工程或已保存版本与当前工程不一致，已保留当前内容。');
  }
  return document;
}
