import { legacyControllerInterface, type SchematicDocument } from '@ddea/canvas';
import { circuitArrays, circuitNodes, powerSwitch, type CircuitControl } from '../circuitExperiment.js';
import { endpointId } from '../signals.js';
import { couplingIssue, isCoupled, startJoint } from '../coupling.js';
import { useState } from 'react';
import { JointBindings } from './JointBindings.js';
import type { RunSettings } from './SimulationSettings.js';
import './circuitSimulation.css';

type Props = {
  draft: SchematicDocument; run: RunSettings;
  jointPorts?: unknown[];
  set: (next: SchematicDocument) => void;
  update: (settings: RunSettings) => void;
};
const types = {
  Constant: '常量', Gain: '增益', Sum: '求和', Limit: '限幅', UnitDelay: '单位延时', ZOH: '零阶保持',
  PI: 'PI', PID: 'PID', StateSpace: '一阶状态空间（采样保持）',
};
const params: Record<string, [string, string, number][]> = {
  Constant: [['value', '数值', 0.5]],
  Gain: [['gain', '增益', 1], ['bias', '偏置', 0]],
  Sum: [['bias', '偏置', 0]],
  Limit: [['min', '下限', 0], ['max', '上限', 1]],
  UnitDelay: [['initial', '初值', 0]],
  ZOH: [['initial', '初值', 0]],
  PI: [['kp', '比例增益', 0.01], ['ki', '积分增益', 10], ['bias', '偏置', 0.5],
    ['initial', '积分初值', 0], ['min', '下限', 0], ['max', '上限', 1]],
  StateSpace: [['a', 'A', -1], ['b', 'B', 1], ['c', 'C', 1], ['d', 'D', 0], ['initial', '状态初值', 0]],
};
params.PID = [...params.PI, ['kd', '微分增益', 0]];
function newBlock(id: string, type: string, period: number): CircuitControl {
  return { id, type, period, phase: 0, inputs: type === 'Constant' ? [] : [''],
    ...Object.fromEntries(params[type].map(([key, , value]) => [key, value])) };
}
function numeric(label: string, id: string, value: unknown, change: (x: number) => void, locked = false) {
  return <label key={id}>{label}<input type="number" step="any" data-testid={id} disabled={locked}
    className="a3-input" value={typeof value === 'number' && Number.isFinite(value) ? value : ''}
    onChange={e => change(e.currentTarget.valueAsNumber)} /></label>;
}
function select(label: string, id: string, value: string, options: [string, string][], change: (x: string) => void) {
  return <label key={id}>{label}<select className="a3-input" data-testid={id} value={value}
    onChange={e => change(e.target.value)}>
    {!options.some(([key]) => key === value) && <option value={value}>{value || '请选择'}</option>}
    {options.map(([key, title]) => <option key={key} value={key}>{title}</option>)}
  </select></label>;
}

export function circuitSettingsIssue(doc: SchematicDocument, breakpoint: string) {
  const e = doc.experiment!;
  if (breakpoint && (!Number.isSafeInteger(Number(breakpoint)) || Number(breakpoint) <= 0)) return '断点拍数须为正整数。';
  for (const key of ['endTime', 'samplePeriod', 'maxStep']) {
    if ((key === 'endTime' || key in e) && !(Number.isFinite(e[key]) && Number(e[key]) > 0)) return '停止时间、采样周期、最大步长须为有限正数。';
  }
  if (e.wiringVersion === 2) return;
  const { drives, sources, controls } = circuitArrays(e);
  if (new Set(controls.map(c => c.id)).size !== controls.length) return '控制块标识不能重复。';
  for (const c of controls) {
    if (!c.id.trim() || (c.inputs ?? []).some(v => !v) || ('period' in c && !(c.period > 0)) ||
      (c.phase ?? 0) < 0 || (c.phase ?? 0) >= (c.period ?? Number(e.samplePeriod))) return '请检查控制块的标识、输入、采样周期和相位。';
  }
  for (const d of drives) {
    if (!(d.frequency > 0 && (d.phase ?? 0) >= 0 && (d.phase ?? 0) < 1 && (d.deadTime ?? 0) >= 0 &&
      (d.deadTime ?? 0) < 1 / d.frequency)) return '请检查驱动频率、相位和死区。';
    if (d.control && !controls.some(c => c.id === d.control)) return '请绑定已有控制块，或选择固定占空比。';
    if (d.duty != null && !(d.duty >= 0 && d.duty <= 1)) return '占空比应在 0 到 1 之间。';
  }
  if (sources.some(s => !(s.time > 0 && s.time <= Number(e.endTime)))) return '阶跃时间应大于 0 且不超过停止时间。';
  if ([...sources, ...controls, ...drives].some(item => Object.values(item).some(x => typeof x === 'number' && !Number.isFinite(x)))) return '请填写完整的参数值。';
  return couplingIssue(doc);
}

export function CircuitSimulation({ draft, run, set, update, jointPorts }: Props) {
  const e = draft.experiment!;
  const pi = e.wiringVersion !== 2 && (e.workload as { mode?: string })?.mode === 'pi';
  const period = Number(e.samplePeriod ?? (pi ? 1 / Number(e.switchFrequency) : Number(e.endTime) / 1000));
  const patch = (fields: Record<string, unknown>) => set({ ...draft, experiment: { ...e, ...fields } });
  return <>
      <div className="settings-grid">
        {numeric('停止时间（s）', 'circuit-endTime', e.endTime, endTime => patch({ endTime }))}
        {numeric('记录采样周期（s）', 'circuit-samplePeriod', period, samplePeriod => patch({ samplePeriod }))}
        {numeric('积分最大步长（s）', 'circuit-maxStep', e.maxStep ?? Math.min(period, 1e-5), maxStep => patch({ maxStep }))}
        {select('初始化', 'circuit-initialization', String(e.initialization ?? 'storage'),
          [['storage', '储能初值'], ['dc', '直流工作点']], initialization => patch({ initialization }))}
        <label>断点拍数<input type="number" data-testid="job-breakpoint-input" className="a3-input"
          value={run.breakpoint} placeholder="留空连续运行" onChange={ev => update({ ...run, breakpoint: ev.target.value })} /></label>
        {select('完成后显示', 'simulation-display', run.expand ? 'scope' : 'drawer',
          [['scope', '新窗口'], ['drawer', '嵌入画布下方']], v => update({ ...run, expand: v === 'scope' }))}
      </div>
      {e.wiringVersion === 2
        ? <p data-testid="circuit-power-analysis">在画布上连接信号源、控制器、仪表和 PWM。需要统计效率时，请给整机分析元件接入输入功率和负载功率。</p>
        : <LegacyCircuitSettings draft={draft} set={set} jointPorts={jointPorts} period={period} pi={pi} patch={patch} />}
  </>;
}

function LegacyCircuitSettings({ draft, set, jointPorts, period, pi, patch }: Pick<Props, 'draft' | 'set' | 'jointPorts'> & {
  period: number; pi: boolean; patch: (fields: Record<string, unknown>) => void;
}) {
  const [jointError, setJointError] = useState('');
  const e = draft.experiment!;
  const { drives, sources, controls } = circuitArrays(e);
  const components = draft.components ?? [];
  const analysis = draft.view?.instruments?.components.some(c => c.type === 'SystemAnalysis');
  const command = legacyControllerInterface(draft)?.command;
  const links = draft.view?.voltageLinks ?? [];
  const wiredGates = new Map(links.filter(w => w.to.portId === 'drive').map(w => [endpointId(w.to), endpointId(w.from)]));
  const connected = new Set(draft.view?.instruments?.connections.filter(w => ['in', 'duty'].includes(w.to.portId)).map(w => endpointId(w.to)));
  const nodes = circuitNodes(draft);
  const pwm = draft.view?.instruments?.components.filter(c => c.type === 'PWM') ?? [];
  const generator = components.filter(c => ['R', 'Voltage', 'Current'].includes(c.type));
  const change = (key: 'drives' | 'controls' | 'sources', i: number, fields?: Record<string, unknown>) => {
    const list = circuitArrays(e)[key];
    patch({ [key]: fields ? list.map((v, j) => i === j ? { ...v, ...fields } : v) : list.filter((_, j) => i !== j) });
  };
  const options: [string, string][] = [
    ...nodes.filter(n => n !== '0').map(n => ['V' + JSON.stringify([n, '0']), '电压 · ' + n + ' 对地'] as [string, string]),
    ...components.filter(c => !['Ground', 'Mutual'].includes(c.type)).map(c =>
      ['I' + JSON.stringify([c.id]), '电流 · ' + c.id] as [string, string]),
    ...controls.map(b => [b.id, '控制 · ' + b.id] as [string, string]),
  ];
  return <>
      <p data-testid="circuit-power-analysis">{analysis ? '已放置整机分析元件，将统计损耗与效率。' : '如需统计损耗与效率，请在画布上放置整机分析元件。'}电阻默认计入负载，可在元件属性中改为内部损耗。</p>
      <details data-testid="circuit-sources"><summary>独立源与电阻阶跃（{sources.length}）</summary>
        {sources.map((s, i) => <div key={i} className="settings-grid">
          {select('元件', 'source-id-' + i, s.component, generator.map(c => [c.id, c.id]), component => change('sources', i, { component }))}
          {numeric('时刻（s）', 'source-time-' + i, s.time, time => change('sources', i, { time }))}
          {numeric('阶跃后数值', 'source-value-' + i, s.value, value => change('sources', i, { value }))}
          <button type="button" className="btn" onClick={() => change('sources', i)}>删除阶跃</button>
        </div>)}
        <button className="btn" type="button" data-testid="source-add" disabled={!generator.length} onClick={() =>
          patch({ sources: [...sources, { component: generator[0].id, time: Number(e.endTime) / 2, value: 1 }] })}>添加阶跃</button>
      </details>
      {isCoupled(draft) ? <JointBindings draft={draft} set={set} ports={jointPorts} /> : <>
      {!pi && <section>
        <button type="button" className="btn" data-testid="joint-create" onClick={() => {
          try { set(startJoint(draft)); setJointError(''); }
          catch (error) { setJointError(error instanceof Error ? error.message : '无法创建联合实验。'); }
        }}>创建联合实验</button>
        <p>使用已保存的控制模板连接电路测量与驱动。应用前可取消设置，保留原电路。</p>
        {jointError && <p role="alert" data-testid="joint-create-error">{jointError}</p>}
      </section>}
      <details data-testid="circuit-controls"><summary>控制块与采样时钟（{controls.length}）</summary>
        {controls.map((c, i) => {
          const field = (properties: Record<string, unknown>) => change('controls', i, properties);
          const replace = (v: CircuitControl) => patch({ controls: controls.map((b, j) => i === j ? v : b) });
          return <fieldset key={i}><legend>{c.id}</legend><div className="settings-grid">
            <label>标识<input value={c.id} className="a3-input" data-testid={'control-id-' + i}
              onChange={ev => field({ id: ev.target.value })} /></label>
            {select('类型', 'control-type-' + i, c.type, Object.entries(types),
              type => replace(newBlock(c.id, type, c.period ?? period)))}
            {numeric('周期（s）', 'control-period-' + i, c.period ?? period, v => field({ period: v }))}
            {numeric('相位（s）', 'control-phase-' + i, c.phase ?? 0, phase => field({ phase }))}
            {(c.inputs ?? []).map((input, j) => select('输入 ' + (j + 1), 'control-input-' + i + '-' + j, input, options,
              signal => field({ inputs: c.inputs.map((a, k) => k === j ? signal : a) })))}
            {c.type === 'Sum' && <>
              <button type="button" className="btn" data-testid={'sum-add-' + i}
                onClick={() => field({ inputs: [...c.inputs, ''] })}>增加输入</button>
              <button type="button" className="btn" disabled={c.inputs.length < 2}
                onClick={() => field({ inputs: c.inputs.slice(0, -1) })}>移除末项</button>
            </>}
            {(params[c.type] ?? []).map(([key, label, fallback]) => numeric(label, 'control-' + key + '-' + i,
              c[key] ?? fallback, v => field({ [key]: v })))}
          </div><button className="btn" type="button" onClick={() => change('controls', i)}>删除控制块</button></fieldset>;
        })}
        <button className="btn" type="button" data-testid="control-add" onClick={() => {
          let k = controls.length + 1;
          while (controls.some(c => c.id === 'ctrl' + k)) k++;
          patch({ controls: [...controls, newBlock('ctrl' + k, 'Constant', period)] });
        }}>添加控制块</button>
      </details>
      <details data-testid="circuit-drives"><summary>PWM 驱动（{new Set([...drives.map(d => d.id), ...pwm.map(c => c.id)]).size}）</summary>
        {components.filter(powerSwitch).map(sw => {
          const source = wiredGates.get(sw.id);
          if (source || (sw.drive && (sw.drive === command || pwm.some(c => c.id === sw.drive)))) {
            return <p key={sw.id}>{sw.id} 门极 · {source ?? '未连接'}</p>;
          }
          return select('开关 ' + sw.id, 'switch-drive-' + sw.id, sw.drive ?? '', [
            ['', '未绑定'], ...drives.filter(d => !pwm.some(c => c.id === d.id)).map(d => [d.id, d.id] as [string, string]),
          ], drive => set({ ...draft, components: components.map(c => {
            if (c.id !== sw.id) return c;
            const next = { ...c };
            if (drive) next.drive = drive; else delete next.drive;
            return next;
          }) }));
        })}
        {drives.map((d, i) => {
          const wired = pwm.some(c => c.id === d.id);
          const field = (properties: Record<string, unknown>) => change('drives', i, properties);
          return <fieldset key={d.id}><legend>{d.id}</legend>
            {wired && <p>载波频率和数值信号由原理图决定。使用控制块时请先断开数值信号。</p>}
            <div className="settings-grid">
              {numeric('载波频率（Hz）', 'drive-frequency-' + i, d.frequency, frequency => field({ frequency }), wired)}
              {d.dutySource || connected.has(d.id) ? <span>占空比来源 · {d.dutySource?.id ?? '原理图接线'}</span> : select('占空比来源', 'drive-control-' + i, d.control ?? '', [
                ['', wired ? '原理图输入' : '固定值'], ...controls.map(c => [c.id, c.id] as [string, string]),
              ], control => {
                const next = { ...d };
                if (control) { next.control = control; delete next.duty; }
                else { delete next.control; next.duty = 0.5; }
                patch({ drives: drives.map((v, j) => j === i ? next : v) });
              })}
              {!d.control && !d.dutySource && numeric('占空比', 'drive-duty-' + i, d.duty, duty => field({ duty }), wired)}
              {numeric('相位（周期比例）', 'drive-phase-' + i, d.phase ?? 0, phase => field({ phase }))}
              {numeric('死区（s）', 'drive-deadTime-' + i, d.deadTime ?? 0, deadTime => field({ deadTime }))}
              {select('极性', 'drive-polarity-' + i, d.inverted ? 'low' : 'high',
                [['high', '正向'], ['low', '反向']], v => field({ inverted: v === 'low' }))}
            </div>
            {!wired && <button type="button" className="btn" onClick={() => set({ ...draft,
              components: components.map(c => { const copy = { ...c }; if (copy.drive === d.id) delete copy.drive; return copy; }),
              experiment: { ...e, drives: drives.filter(x => x !== d) } })}>移除驱动与绑定</button>}
          </fieldset>;
        })}
        <button className="btn" type="button" data-testid="drive-add" onClick={() => {
          let k = drives.length + 1;
          while (drives.some(d => d.id === 'gate' + k)) k++;
          patch({ drives: [...drives, { id: 'gate' + k, frequency: 100000, duty: 0.5, phase: 0, deadTime: 0, inverted: false }] });
        }}>添加独立 PWM</button>
      </details>
      </>}
  </>;
}
