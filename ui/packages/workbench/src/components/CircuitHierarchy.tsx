import { useState } from 'react';
import { resolveComponentPorts } from '@ddea/canvas';
import type { SchematicDocument } from '@ddea/canvas';
import { circuitNodes } from '../circuitExperiment.js';
import './circuitHierarchy.css';

type Binding = { instanceId: string; portId: string; node: string };
type Config = { instanceId: string; projectId: string; file: string; bindings: string; parameters: string };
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

// 只有用户显式选为边界的悬空物理端子才在导出的副本中获得节点名。
function boundaryPins(doc: SchematicDocument) {
  const names = new Set(circuitNodes(doc));
  return (doc.components ?? []).flatMap((part, index) =>
    resolveComponentPorts(part).flatMap(({ port }) => {
      const pin = port.portId;
      if (port.kind !== 'physical' || !['p', 'n', 'controlP', 'controlN'].includes(pin) ||
          part[pin] || part.type === 'MeasurementProbe') return [];
      const label = part.id + '.' + pin;
      let name = label;
      while (names.has(name)) name = '@' + name;
      names.add(name);
      return [{ index, pin, name, label }];
    }));
}

function parseBindings(doc: SchematicDocument, id: string, text: string) {
  const nodes = circuitNodes(doc);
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

export function attachCircuit(doc: SchematicDocument, config: Config, replacing?: string): SchematicDocument {
  const { file, instanceId, projectId } = config;
  if (!instanceId || instanceId === 'self' || !projectId || /[\\/\s]/.test(instanceId + projectId)) {
    throw new Error('请填写实例标识和模板工程标识，标识不能含路径分隔符或空格。');
  }
  if (!file.endsWith('.ddec') || /[\\:]/.test(file) || file.split('/').some(s => !s || s === '.' || s === '..')) {
    throw new Error('请使用工程目录内的相对路径，例如 filters/rc.ddec。');
  }
  const old = doc.instances ?? [];
  if (old.some(i => i.instanceId === instanceId && i.instanceId !== replacing) ||
      doc.components?.some(c => c.id === instanceId)) throw new Error('实例标识已被使用。');
  if (replacing && instanceId !== replacing) throw new Error('编辑绑定时请保留原实例标识。');
  const patch = parseBindings(doc, instanceId, config.bindings);
  const overrides = Object.fromEntries(entries(config.parameters).map(([key, text]) => {
    const v = Number(text);
    if (!Number.isFinite(v)) throw new Error('参数 ' + key + ' 需要有限数值。');
    return [key, v];
  }));
  const previous = old.find(i => i.instanceId === replacing);
  const part = { ...previous, instanceId, targetProjectId: projectId, relativePath: file,
    interfaceVersion: previous?.interfaceVersion ?? '1.0', fidelity: 'L1' as const, overrides };
  return { ...doc, instances: replacing ? old.map(i => i.instanceId === replacing ? part : i) : [...old, part],
    netBindings: [...bindings(doc).filter(b => b.instanceId !== replacing), ...patch] };
}

export function makeCircuitTemplate(doc: SchematicDocument, projectId: string, links: string, fields: string): SchematicDocument {
  if (!projectId.trim() || /[\\/\s]/.test(projectId)) throw new Error('请填写模板工程标识。');
  if (doc.instances?.length || doc.resources?.length || doc.connections?.length || doc.view?.openNets?.length ||
      doc.ports.length || doc.parameters?.length || !doc.components?.length) {
    throw new Error('请在无外部依赖且接线完整的独立电路上制作模板。');
  }
  const components = structuredClone(doc.components);
  const selected = new Set(entries(links).map(([, node]) => node));
  for (const { index, pin, name, label } of boundaryPins(doc)) {
    if (!selected.has(name)) throw new Error('请连接端子 ' + label + ' 或将它声明为边界端口。');
    components[index][pin] = name;
  }
  const netBindings = parseBindings({ ...doc, components }, 'self', links);
  if (!netBindings.length) throw new Error('请指定至少一个边界端口。');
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
  return { schemaVersion: doc.schemaVersion, interfaceVersion: doc.interfaceVersion, kind: 'circuit', projectId,
    ports: netBindings.map(({ portId }) => ({ portId, name: portId, direction: 'inout', kind: 'physical',
      width: 1, dtype: 'double', unit: 'V', clockId: 'continuous' })),
    netBindings, parameters, components, view: structuredClone(doc.view) };
}

const blank: Config = { instanceId: '', projectId: '', file: '', bindings: '', parameters: '' };

export function CircuitHierarchy({ document: doc, onApply, onExport }: Props) {
  const [config, set] = useState(blank);
  const [selected, select] = useState<string>();
  const [status, report] = useState('');
  const [exporting, changeMode] = useState(false);
  const update = (key: keyof Config, label: string, example: string) =>
    <label>{label}<input data-testid={'hierarchy-' + key} value={config[key]} placeholder={example}
      disabled={key === 'instanceId' && !!selected}
      onChange={e => set({ ...config, [key]: e.currentTarget.value })} /></label>;
  const reset = (mode: boolean) => { set(blank); select(undefined); report(''); changeMode(mode); };
  const execute = async () => {
    try {
      if (exporting && onExport) {
        const template = makeCircuitTemplate(doc, config.projectId, config.bindings, config.parameters);
        const path = await onExport(template);
        report(path ? '已另存模板 ' + path : '已取消另存模板。');
      } else {
        onApply(attachCircuit(doc, config, selected));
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
        changeMode(false); select(i.instanceId);
        set({ instanceId: i.instanceId, projectId: i.targetProjectId, file: i.relativePath,
          bindings: bindings(doc).filter(b => b.instanceId === i.instanceId).map(b => b.portId + '=' + b.node).join(', '),
          parameters: Object.entries(i.overrides ?? {}).map(([k, v]) => k + '=' + v).join(', ') });
      }}>编辑 {i.instanceId}</button> {i.relativePath}
    </div>)}
    {!exporting && update('instanceId', '实例标识', 'filter1')}
    {update('projectId', '模板工程标识', 'filter')}
    {!exporting && update('file', '模板相对路径', 'filter.ddec')}
    <p>可用节点 {circuitNodes(doc).join('、')}</p>
    {exporting && boundaryPins(doc).map(({ name, label }) =>
      <p key={name} data-testid="hierarchy-boundary-pin" data-node={name}>
        未接端子 {label} 可作为边界端口，例如 输入={name}
      </p>)}
    {update('bindings', '端口与节点', 'input=node_1, ref=0')}
    {update('parameters', exporting ? '参数与元件' : '参数覆盖', exporting ? 'ohms=R_1' : 'ohms=1000')}
    {exporting && <p>仅导出电路、端口和已选参数。仿真时序、驱动和观测由父工程配置。</p>}
    <button className="btn" type="button" data-testid="hierarchy-apply" onClick={() => void execute()}>
      {exporting ? '另存为子电路模板' : '应用实例配置'}</button>
    <div role="status">{status}</div>
  </details>;
}
