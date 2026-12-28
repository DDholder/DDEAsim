import { useState } from 'react';
import {
  electricalNode, ensureDocumentView, isWiringV2, physicalBindings,
  type ConnectionDecl, type PortDecl, type SchematicDocument,
} from '@ddea/canvas';
import { circuitNodes } from '../circuitExperiment.js';
import { freezeWired } from '../wiredCircuit.js';
import './circuitHierarchy.css';

type Binding = { instanceId: string; portId: string; node: string };
type Config = { instanceId: string; projectId: string; file: string; bindings: string; parameters: string };
type CircuitInterface = Pick<SchematicDocument, 'projectId' | 'interfaceVersion' | 'ports'>;
type Props = {
  document: SchematicDocument;
  onApply: (next: SchematicDocument) => void;
  onExport?: (document: SchematicDocument) => Promise<string | undefined>;
};

function entries(text: string): [string, string][] {
  if (!text.trim()) return [];
  const seen = new Set<string>();
  return text.split(/[,，\n]/).map(row => {
    const [key, value, ...tail] = row.split('=').map(s => s.trim());
    if (!key || !value || tail.length || /[\\/\s]/.test(key) || seen.has(key)) {
      throw new Error('请填写不重复的“标识=值”，多个条目以逗号分开。');
    }
    seen.add(key);
    return [key, value];
  });
}

function localNodes(doc: SchematicDocument) {
  if (!isWiringV2(doc)) return circuitNodes(doc);
  const nodes = new Set(['0', ...bindings(doc).map(b => b.node)]);
  for (const c of doc.components ?? []) for (const { portId } of physicalBindings(c)) {
    const name = electricalNode(c, portId);
    if (name) nodes.add(name);
  }
  return [...nodes];
}

// 只有用户显式选为边界的悬空物理端子才在导出的副本中获得节点名。
function boundaryPins(doc: SchematicDocument) {
  const names = new Set(localNodes(doc));
  return (doc.components ?? []).flatMap((part, index) =>
    physicalBindings(part, isWiringV2(doc)).flatMap(({ field: pin, portId }) => {
      if (electricalNode(part, portId, isWiringV2(doc))) return [];
      const label = part.id + '.' + portId;
      let name = label;
      while (names.has(name)) name = '@' + name;
      names.add(name);
      return [{ index, pin, name, label }];
    }));
}

function parseBindings(doc: SchematicDocument, id: string, text: string) {
  const nodes = localNodes(doc);
  return entries(text).map(([portId, node]) => {
    if (!nodes.includes(node)) throw new Error('当前电路不存在节点 ' + node + '。');
    return { instanceId: id, portId, node };
  });
}

function bindings(doc: SchematicDocument): Binding[] {
  if (doc.netBindings === undefined) return [];
  if (!Array.isArray(doc.netBindings)) throw new Error('原工程的端口绑定格式无效。');
  return doc.netBindings;
}

/** 仅读取接口。实际电路仍由宿主从受校验的工程相对路径展开。 */
export function readCircuitInterface(text: string): CircuitInterface {
  let source: SchematicDocument;
  try { source = JSON.parse(text); } catch { throw new Error('子电路模板不是有效的 JSON。'); }
  if (!source || source.kind !== 'circuit' || !source.projectId || !source.interfaceVersion ||
      !Array.isArray(source.ports) || !source.ports.length || (source.experiment && !isWiringV2(source))) {
    throw new Error('请选择带对外电气或信号端口的子电路模板。');
  }
  const ids = new Set<string>();
  const ports: PortDecl[] = source.ports.map(port => {
    if (!port || typeof port.portId !== 'string' || !port.portId || ids.has(port.portId) || port.width !== 1) {
      throw new Error('请检查子电路端口及其内部节点绑定。');
    }
    ids.add(port.portId);
    const name = typeof port.name === 'string' ? port.name : port.portId;
    if (isWiringV2(source) && port.kind === 'signal') {
      if (!['input', 'output'].includes(port.direction) || port.dtype !== 'double' ||
          !['1', 's', 'V', 'A', 'Ω', 'W', 'J'].includes(port.unit) || !port.clockId) {
        throw new Error(`请检查子电路信号端口「${name}」的方向、单位和时钟。`);
      }
      return { portId: port.portId, name, kind: 'signal', direction: port.direction,
        dtype: 'double', width: 1, unit: port.unit, clockId: port.clockId };
    }
    if (port.kind !== 'physical' || port.direction !== 'inout' || port.unit !== 'V' ||
        !bindings(source).some(b => b.instanceId === 'self' && b.portId === port.portId && b.node)) {
      throw new Error('请检查子电路端口及其内部节点绑定。');
    }
    return { portId: port.portId, name,
      kind: 'physical', direction: 'inout', dtype: 'double', width: 1, unit: 'V', clockId: 'continuous' };
  });
  return { projectId: source.projectId, interfaceVersion: source.interfaceVersion, ports };
}

export function attachCircuit(doc: SchematicDocument, config: Config, replacing?: string, spec?: CircuitInterface): SchematicDocument {
  const { file, instanceId, projectId } = config;
  if (!instanceId || instanceId === 'self' || !projectId || /[\\/\s]/.test(instanceId + projectId)) {
    throw new Error('请填写实例标识和模板工程标识，标识不能含路径分隔符或空格。');
  }
  if (!file.endsWith('.ddec') || /[\\:]/.test(file) || file.split('/').some(s => !s || s === '.' || s === '..')) {
    throw new Error('请使用工程目录内的相对路径，例如 filters/rc.ddec。');
  }
  const old = doc.instances ?? [];
  if (old.some(i => i.instanceId === instanceId && i.instanceId !== replacing) ||
      doc.components?.some(c => c.id === instanceId) ||
      doc.view?.networkTags?.components.some(c => c.id === instanceId)) throw new Error('实例标识已被使用。');
  if (replacing && instanceId !== replacing) throw new Error('编辑绑定时请保留原实例标识。');
  if (spec && spec.projectId !== projectId) throw new Error('模板工程标识与所选文件不一致。');
  const patch = parseBindings(doc, instanceId, config.bindings);
  const wired = doc.view?.networkTags?.bindings.filter(b => b.instanceId === replacing) ?? [];
  for (const b of wired) {
    const existing = patch.find(p => p.portId === b.portId);
    if (existing && existing.node !== b.resolved) throw new Error('请先在画布上断开端口 ' + b.portId + ' 的接线。');
    if (!existing) patch.push({ instanceId, portId: b.portId, node: b.resolved });
  }
  if (spec && patch.some(b => !spec.ports.some(p => p.portId === b.portId && p.kind === 'physical'))) {
    throw new Error('原有接线中包含新模板未声明的端口，请先在画布上断开。');
  }
  if (spec && replacing && isWiringV2(doc)) {
    const config = doc.experiment?.wiring as { connections?: ConnectionDecl[] } | undefined;
    const edges = [...(doc.connections ?? []), ...(config?.connections ?? []), ...(doc.view?.networkTags?.connections ?? [])];
    for (const edge of edges) for (const pin of [edge.from, edge.to]) {
      if ((pin.componentId ?? pin.instanceId) !== replacing) continue;
      const old = doc.view?.instancePorts?.[replacing]?.find(p => p.portId === pin.portId);
      if (old?.kind !== 'signal') continue;
      const next = spec.ports.find(p => p.portId === pin.portId);
      if (next?.kind !== 'signal' || next.direction !== old.direction || next.unit !== old.unit) {
        throw new Error(`已接线的信号端口「${old.name}」被删除或变更，请先在画布上断开。`);
      }
    }
  }
  const overrides = Object.fromEntries(entries(config.parameters).map(([key, text]) => {
    const v = Number(text);
    if (!Number.isFinite(v)) throw new Error('参数 ' + key + ' 需要有限数值。');
    return [key, v];
  }));
  const previous = old.find(i => i.instanceId === replacing);
  const part = { ...previous, instanceId, targetProjectId: projectId, relativePath: file,
    interfaceVersion: spec?.interfaceVersion ?? previous?.interfaceVersion ?? '1.0', fidelity: 'L1' as const, overrides };
  const view = spec ? { ...ensureDocumentView(doc).view!,
    instancePorts: { ...doc.view?.instancePorts, [instanceId]: spec.ports } } : doc.view;
  const graph = doc.experiment?.wiring as { interfaces?: { instanceId: string; ports: PortDecl[] }[] } | undefined;
  const experiment = spec && graph && isWiringV2(doc) ? { ...doc.experiment,
    wiring: { ...graph, interfaces: [...(graph.interfaces ?? []).filter(i => i.instanceId !== instanceId),
      { instanceId, ports: spec.ports }] } } : doc.experiment;
  return { ...doc, experiment, instances: replacing ? old.map(i => i.instanceId === replacing ? part : i) : [...old, part],
    view, netBindings: [...bindings(doc).filter(b => b.instanceId !== replacing), ...patch] };
}

export function makeCircuitTemplate(doc: SchematicDocument, projectId: string, links: string, fields: string): SchematicDocument {
  const v2 = isWiringV2(doc);
  if (!projectId.trim() || /[\\/\s]/.test(projectId)) throw new Error('请填写模板工程标识。');
  if (doc.view?.networkTags?.issue) throw new Error(doc.view.networkTags.issue);
  if (doc.instances?.length || doc.resources?.length || (!v2 && doc.connections?.length) || doc.view?.openNets?.length ||
      doc.ports.some(p => !doc.view?.networkTags?.ports.includes(p.portId)) || doc.parameters?.length ||
      (!doc.components?.length && !(v2 && doc.experiment?.wiring))) {
    throw new Error('请在无外部依赖且接线完整的独立电路上制作模板。');
  }
  const components = structuredClone(doc.components ?? []);
  const selected = new Set(entries(links).map(([, node]) => node));
  for (const { index, pin, name, label } of boundaryPins(doc)) {
    if (!selected.has(name)) throw new Error('请连接端子 ' + label + ' 或将它声明为边界端口。');
    components[index][pin] = name;
  }
  const netBindings = [...bindings(doc).filter(b => b.instanceId === 'self'),
    ...parseBindings({ ...doc, components }, 'self', links)];
  if (new Set(netBindings.map(b => b.portId)).size !== netBindings.length ||
      new Set(netBindings.map(b => b.node)).size !== netBindings.length) {
    throw new Error('端口和内部节点只能绑定一次，请检查对外电气标签和手工绑定。');
  }
  const signalPorts = v2 ? doc.ports.filter(port => port.kind === 'signal') : [];
  if (signalPorts.some(p => netBindings.some(b => b.portId === p.portId))) throw new Error('信号端口与电气端口标识不能重复。');
  if (!netBindings.length && !signalPorts.length) throw new Error('请指定至少一个边界端口。');
  const used = new Set<string>();
  const parameters = entries(fields).map(([parameterId, componentId]) => {
    const part = components.find(c => c.id === componentId);
    if (!part || !['R', 'L', 'C'].includes(part.type) || typeof part.value !== 'number' || used.has(componentId)) {
      throw new Error('请选择未重复的电阻、电感或电容标识。');
    }
    used.add(componentId);
    const unit = part.type === 'R' ? 'ohm' : part.type === 'C' ? 'F' : 'H';
    const initial = part.value;
    delete part.value;
    part.parameter = parameterId;
    return { parameterId, default: initial, unit, visible: true, structural: false };
  });
  const template: SchematicDocument = {
    schemaVersion: doc.schemaVersion, interfaceVersion: doc.interfaceVersion, kind: 'circuit', projectId,
    ...(v2 && { experiment: structuredClone(doc.experiment), connections: structuredClone(doc.connections ?? []),
      clocks: structuredClone(doc.clocks ?? []) }),
    ports: [...netBindings.map(({ portId }): PortDecl => ({ portId, name: doc.ports.find(p => p.portId === portId)?.name ?? portId,
      direction: 'inout', kind: 'physical',
      width: 1, dtype: 'double', unit: 'V', clockId: 'continuous' })), ...structuredClone(signalPorts)],
    netBindings, parameters, components, view: structuredClone(doc.view) };
  return v2 ? freezeWired(template) : template;
}

const blank: Config = { instanceId: '', projectId: '', file: '', bindings: '', parameters: '' };

export function CircuitHierarchy({ document: doc, onApply, onExport }: Props) {
  const [config, set] = useState(blank);
  const [selected, select] = useState<string>();
  const [status, report] = useState('');
  const [exporting, changeMode] = useState(false);
  const [spec, setSpec] = useState<CircuitInterface>();
  const update = (key: keyof Config, label: string, example: string) =>
    <label>{label}<input data-testid={'hierarchy-' + key} value={config[key]} placeholder={example}
      disabled={key === 'instanceId' && !!selected}
      onChange={e => set({ ...config, [key]: e.currentTarget.value })} /></label>;
  const reset = (mode: boolean) => { set(blank); select(undefined); report(''); changeMode(mode); setSpec(undefined); };
  const loadInterface = async (file: File) => {
    try {
      const data = readCircuitInterface(await file.text());
      setSpec(data);
      set(current => ({ ...current, file: file.name, projectId: data.projectId }));
      report('已读取模板端口。请核对相对路径，应用后可在画布上直接接线。');
    } catch (error) { report(error instanceof Error ? error.message : '读取模板失败。'); }
  };
  const execute = async () => {
    try {
      if (exporting && onExport) {
        const template = makeCircuitTemplate(doc, config.projectId, config.bindings, config.parameters);
        const path = await onExport(template);
        report(path ? '已另存模板 ' + path : '已取消另存模板。');
      } else {
        onApply(attachCircuit(doc, config, selected, spec));
        reset(false);
        report('已更新子电路，正在核对依赖和端口。');
      }
    } catch (e) { report(e instanceof Error ? e.message : '子电路配置失败。'); }
  };
  return <details data-testid="circuit-hierarchy" className="circuit-hierarchy">
    <summary>层次子电路</summary>
    <p>引用前先保存父工程。子电路共地时请显式绑定参考端口。</p>
    <button className="btn" type="button" data-testid="hierarchy-new" onClick={() => reset(false)}>新增实例</button>
    {onExport && <button className="btn" type="button" data-testid="hierarchy-export" onClick={() => reset(true)}>制作模板</button>}
    {doc.instances?.filter(i => i.relativePath.endsWith('.ddec')).map(i => <div key={i.instanceId}>
      <button className="btn" type="button" data-instance-id={i.instanceId} onClick={() => {
        changeMode(false); select(i.instanceId); setSpec(undefined);
        set({ instanceId: i.instanceId, projectId: i.targetProjectId, file: i.relativePath,
          bindings: bindings(doc).filter(b => b.instanceId === i.instanceId).map(b => b.portId + '=' + b.node).join(', '),
          parameters: Object.entries(i.overrides ?? {}).map(([k, v]) => k + '=' + v).join(', ') });
      }}>编辑 {i.instanceId}</button> {i.relativePath}
    </div>)}
    {!exporting && update('instanceId', '实例标识', 'filter1')}
    {!exporting && <label>读取子电路端口<input type="file" accept=".ddec,.json" data-testid="hierarchy-template"
      onChange={event => {
        const file = event.currentTarget.files?.[0];
        if (file) void loadInterface(file);
        event.currentTarget.value = '';
      }} /></label>}
    {(exporting || spec) && <p data-testid="hierarchy-ports">对外端口 {(exporting ? doc.ports : spec!.ports)
      .map(port => port.name + '（' + port.portId + (port.kind === 'signal'
        ? (port.direction === 'output' ? ' 输出 ' : ' 输入 ') + port.unit : ' 电气') + '）').join('、') || '尚未设置'}</p>}
    {update('projectId', '模板工程标识', 'filter')}
    {!exporting && update('file', '模板相对路径', 'filter.ddec')}
    <p>可用节点 {localNodes(doc).join('、')}</p>
    {exporting && boundaryPins(doc).map(({ name, label }) =>
      <p key={name} data-testid="hierarchy-boundary-pin" data-node={name}>
        未接端子 {label} 可作为边界端口，例如 输入={name}
      </p>)}
    {update('bindings', '手工绑定（可选）', 'input=node_1, ref=0')}
    {update('parameters', exporting ? '参数与元件' : '参数覆盖', exporting ? 'ohms=R_1' : 'ohms=1000')}
    {exporting && <p>模板保留端口、参数和内部接线。运行时使用父工程的停止时间与积分设置。</p>}
    <button className="btn" type="button" data-testid="hierarchy-apply" onClick={() => void execute()}>
      {exporting ? '另存为子电路模板' : '应用实例配置'}</button>
    <div role="status">{status}</div>
  </details>;
}
