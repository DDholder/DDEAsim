import { useRef, useState } from 'react';
import type { ClockSpec, ConnectionEndpoint, PortDecl, SchematicDocument } from '@ddea/canvas';
import {
  addJointInstance, addJointRoot, connectJointEnds, readJointInterface, removeJointRoot, type JointInterface,
} from '../coupling.js';
import { choice, number } from './JointFields.js';

type Props = {
  draft: SchematicDocument;
  projected: SchematicDocument;
  set: (next: SchematicDocument) => void;
};

const blank = (): JointInterface => ({ projectId: '', interfaceVersion: '1.0', ports: [], clocks: [] });
const input = (label: string, id: string, value: string, update: (next: string) => void, placeholder = '') =>
  <label>{label}<input type="text" className="a3-input" data-testid={id} value={value} placeholder={placeholder}
    onChange={e => update(e.target.value)} /></label>;
const describe = (port: PortDecl) =>
  `${port.portId} · ${port.direction === 'input' ? '输入' : '输出'} · ${port.unit} · ${port.clockId}`;

function PortForm({ root, add }: { root: boolean; add: (port: PortDecl, clock?: ClockSpec) => void }) {
  const test = root ? 'joint-root-' : 'joint-decl-';
  const [name, setName] = useState('');
  const [direction, setDirection] = useState<PortDecl['direction']>(root ? 'output' : 'input');
  const [unit, setUnit] = useState('V');
  const [clock, setClock] = useState('sample');
  const [period, setPeriod] = useState(0.00001);
  const [phase, setPhase] = useState(0);
  const [direct, setDirect] = useState('');
  return <div className="settings-grid">
    {input('端口标识', test + 'id', name, setName)}
    {choice('方向', test + 'direction', direction, [['input', '输入'], ['output', '输出']], value =>
      setDirection(value as PortDecl['direction']))}
    {input('单位', test + 'unit', unit, setUnit, '无量纲填 1')}
    {input('时钟标识', test + 'clock', clock, setClock, '连续信号填 continuous')}
    {clock !== 'continuous' && <>
      {number('周期（s）', test + 'period', period, setPeriod)}
      {number('相位（s）', test + 'phase', phase, setPhase)}
    </>}
    {root && direction === 'output' && input('直通输入（逗号分隔）', test + 'direct', direct, setDirect)}
    <button type="button" className="btn" data-testid={test + 'add'} onClick={() => add({
      portId: name, name, direction, kind: 'signal', dtype: 'double', width: 1, unit, clockId: clock,
      ...(root && direction === 'output' && { directInputs: direct.split(/[,，]/).map(s => s.trim()).filter(Boolean) }),
    }, clock === 'continuous' ? undefined : { clockId: clock, period, ...(phase !== 0 && { phase }) })}>
      {root ? '添加根端口' : '添加模板端口'}</button>
  </div>;
}

function overridesOf(value: string): Record<string, number> {
  let data: unknown;
  try { data = JSON.parse(value.trim() || '{}'); } catch { throw new Error('请填写有效的覆盖参数 JSON 对象。'); }
  if (!data || Array.isArray(data) || typeof data !== 'object') throw new Error('覆盖参数应为 JSON 对象。');
  return data as Record<string, number>;
}

const endpoint = (ep: ConnectionEndpoint) => `${ep.instanceId === 'self' ? '根' : ep.instanceId} · ${ep.portId}`;

export function JointSetup({ draft, projected, set }: Props) {
  const [id, setId] = useState('');
  const [path, setPath] = useState('');
  const [spec, setSpec] = useState(blank);
  const [overrides, setOverrides] = useState('');
  const [auto, setAuto] = useState(true);
  const [prefix, setPrefix] = useState('');
  const [from, setFrom] = useState('');
  const [to, setTo] = useState('');
  const [error, setError] = useState('');
  const [reading, setReading] = useState(false);
  const sequence = useRef(0);
  const apply = (op: () => void) => {
    try { op(); setError(''); } catch (e) { setError(e instanceof Error ? e.message : '请核对接口与接线。'); }
  };
  const load = async (file: File) => {
    const current = ++sequence.current;
    setReading(true);
    setSpec(blank());
    setPath('');
    setOverrides('');
    try {
      if (!/\.ddea$/i.test(file.name) || file.size > 16 * 1024 * 1024) {
        throw new Error('请选择不超过 16 MiB 的 .ddea 控制模板。');
      }
      const loaded = readJointInterface(await file.text());
      if (current !== sequence.current) return;
      setSpec(loaded);
      setPath(file.name);
      setError('');
    } catch (e) {
      if (current === sequence.current) setError(e instanceof Error ? e.message : '读取控制模板失败。');
    } finally { if (current === sequence.current) setReading(false); }
  };
  const endpoints = (direction: PortDecl['direction']) => [
    { instanceId: 'self', ports: draft.ports }, ...projected.instances ?? [],
  ].flatMap(instance => (instance.ports ?? []).filter(p => p.kind === 'signal' && p.direction === direction)
    .map(p => ({ instanceId: instance.instanceId, portId: p.portId })));
  const sources = endpoints('output'), targets = endpoints('input');
  const options = (eps: ConnectionEndpoint[]): [string, string][] => eps.map(ep => [JSON.stringify(ep), endpoint(ep)]);
  return <section data-testid="joint-setup">
    <details open={!draft.instances?.length} data-testid="joint-template-setup">
      <summary>添加控制模板实例</summary>
      <p>选择已保存的 .ddea 文件只预读接口，也可手工声明。请将模板与电路放在同一目录并核实文件名，宿主将重新预检。此处不授信或执行原生代码。</p>
      <label>预读模板接口 <input type="file" accept=".ddea" data-testid="joint-template-file"
        onChange={e => { const file = e.target.files?.[0]; e.target.value = ''; if (file) void load(file); }} /></label>
      <fieldset disabled={reading}>
        <div className="settings-grid">
          {input('实例标识', 'joint-instance-id', id, setId)}
          {input('同目录相对路径', 'joint-template-path', path, setPath, '模板名.ddea')}
          {input('目标工程标识', 'joint-template-id', spec.projectId, projectId => setSpec({ ...spec, projectId }))}
          {input('接口版本', 'joint-template-version', spec.interfaceVersion, interfaceVersion => setSpec({ ...spec, interfaceVersion }))}
          {input('参数覆盖（可选 JSON）', 'joint-template-overrides', overrides, setOverrides, '{}')}
          <label><input type="checkbox" data-testid="joint-auto-roots" checked={auto} onChange={e => setAuto(e.target.checked)} />
            同步创建根端口并接线</label>
          {auto && input('根端口前缀', 'joint-root-prefix', prefix, setPrefix, '多实例可用不同前缀')}
        </div>
        <p>接口为双精度标量。离散时钟填写周期与相位，连续信号的时钟标识填 continuous。</p>
        <ul data-testid="joint-template-ports">{spec.ports.map((p, index) => {
          const found = spec.clocks.find(c => c.clockId === p.clockId);
          return <li key={index}>{describe(p)} {found && `· 周期 ${found.period} s · 相位 ${found.phase ?? 0} s`}{' '}
            <button className="btn" type="button" data-testid={`joint-decl-remove-${index}`}
              onClick={() => {
                const ports = spec.ports.filter(item => item !== p);
                setSpec({ ...spec, ports, clocks: spec.clocks.filter(c => ports.some(item => item.clockId === c.clockId)) });
              }}>移除声明</button></li>;
        })}</ul>
        <details data-testid="joint-manual-declarations"><summary>手工填写模板端口</summary>
          <PortForm root={false} add={(port, clock) => apply(() => {
            const existing = spec.clocks.find(c => c.clockId === port.clockId);
            if (!port.portId || !port.unit || !port.clockId || spec.ports.some(p => p.portId === port.portId)) {
              throw new Error('请检查端口标识是否重复，并填写单位与时钟。');
            }
            if (clock && (!(clock.period > 0) || !((clock.phase ?? 0) >= 0 && (clock.phase ?? 0) < clock.period) ||
              (existing && (existing.period !== clock.period || (existing.phase ?? 0) !== (clock.phase ?? 0))))) {
              throw new Error('时钟周期与相位无效，或与已声明的同名时钟不一致。');
            }
            setSpec({ ...spec, clocks: clock && !existing ? [...spec.clocks, clock] : spec.clocks, ports: [...spec.ports, port] });
          })} />
        </details>
        <button type="button" className="btn" data-testid="joint-instance-add" onClick={() => apply(() => {
          set(addJointInstance(draft, id, path, spec, auto, prefix, overridesOf(overrides)));
          setId(''); setPrefix(''); setOverrides('');
        })}>添加实例</button>
      </fieldset>
    </details>
    <details data-testid="joint-roots"><summary>根端口（{draft.ports.length}）</summary>
      {draft.ports.filter(port => port.kind === 'signal').map(p => <div key={p.portId}>{describe(p)}{' '}
        <button className="btn" type="button" data-testid={`joint-root-remove-${p.portId}`}
          onClick={() => apply(() => set(removeJointRoot(draft, p.portId)))}>移除端口</button></div>)}
      <PortForm root add={(port, clock) => apply(() => set(addJointRoot(draft, port, clock)))} />
    </details>
    <details data-testid="joint-wires"><summary>信号接线（{draft.connections?.length ?? 0}）</summary>
      {draft.connections?.map((wire, index) => <div key={index}>{endpoint(wire.from)} → {endpoint(wire.to)}{' '}
        <button type="button" className="btn" data-testid={`joint-wire-remove-${index}`} onClick={() =>
          set({ ...draft, connections: draft.connections?.filter(item => item !== wire) })}>断开</button></div>)}
      <div className="settings-grid">
        {choice('信号来源', 'joint-wire-from', from, options(sources), setFrom)}
        {choice('目的端口', 'joint-wire-to', to, options(targets), setTo)}
        <button type="button" className="btn" data-testid="joint-wire-add" disabled={!from || !to} onClick={() => apply(() => {
          set(connectJointEnds(draft, projected, JSON.parse(from), JSON.parse(to)));
          setFrom(''); setTo('');
        })}>添加接线</button>
      </div>
    </details>
    {error && <p className="sev-error" data-testid="joint-setup-error" role="alert">{error}</p>}
  </section>;
}
