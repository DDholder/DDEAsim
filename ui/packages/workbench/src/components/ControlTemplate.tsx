import { useState } from 'react';
import { scopeInputPorts, sumInputPorts, type SchematicDocument } from '@ddea/canvas';
import { controlCapability } from '../controlInspection.js';
import {
  addPort, buildTemplate, candidates, connect, deletePort, pinValue, rateRule, removeClock, templateDraft,
  templateUnits, wire, type Pin, type Template,
} from '../controlTemplateModel.js';
import { StudioDialog } from './StudioTools.js';
import './ControlTemplate.css';

type Props = { document: SchematicDocument; onApply: (doc: SchematicDocument) => void; onClose: () => void };

function replace<T>(rows: T[], index: number, patch: Partial<T>) {
  return rows.map((v, i) => i === index ? { ...v, ...patch } : v);
}

const units = templateUnits.map(u => <option key={u} value={u}>{u === '1' ? '1（无量纲）' : u}</option>);
const value = (n: number) => Number.isFinite(n) ? n : '';

export function ControlTemplate({ document, onApply, onClose }: Props) {
  const [draft, set] = useState(() => templateDraft(document));
  const { blocks, ports, clocks, continuous } = draft;
  const tagged = document.view?.networkTags;
  const patch = (next: Partial<Template>) => set({ ...draft, ...next });
  const inputs = ports.filter(p => p.direction === 'input');
  const outputs = ports.filter(p => p.direction === 'output');
  const sources = blocks.flatMap(({ part }) => (controlCapability(part.type)?.outputs ?? []).map(portId => ({
    pin: { componentId: part.id, portId }, label: part.id + '.' + portId,
  })));
  const allSources: { pin: Pin; label: string }[] = [
    ...inputs.map(p => ({ pin: { portId: p.key }, label: '输入 · ' + p.portId })), ...sources,
  ];
  let template: SchematicDocument | undefined;
  let issue = '';
  try {
    template = buildTemplate(draft);
  } catch (error) {
    issue = error instanceof Error ? error.message : '模板检查失败，请检查端口和接线。';
  }
  const addClock = () => {
    let i = 1;
    while (clocks.some(c => c.clockId === 'task' + i)) i++;
    patch({ clocks: [...clocks, { clockId: 'task' + i, period: clocks[0]?.period || 1e-5 }] });
  };
  const sourceRow = (to: Pin, optional = false) => {
    const link = wire(draft, to);
    const rule = link && rateRule(draft, link);
    const options = to.componentId ? allSources : sources;
    const dest = to.componentId ? to.componentId + '.' + to.portId : ports.find(p => p.key === to.portId)!.portId;
    const attrs = { 'data-block-id': to.componentId ?? 'self', 'data-port-id': to.componentId ? to.portId : dest };
    return <div className="ct-wire" key={JSON.stringify(to)}>
      <label><span>{to.componentId ? dest : '输出 · ' + dest}{optional ? '（可选）' : ''}</span>
        <select data-testid="control-template-source" {...attrs} value={link ? pinValue(draft, link.from) : ''}
          disabled={!!link?.id && tagged?.generated.includes(link.id)}
          onChange={e => set(connect(draft, to, options.find(o => pinValue(draft, o.pin) === e.target.value)?.pin))}>
          <option value="">未连接</option>
          {options.map(({ pin, label }, i) => <option key={i} value={pinValue(draft, pin)}>{label}</option>)}
        </select>
      </label>
      {rule && link && <div className="ct-rate">
        <label>跨任务
          <select data-testid="control-template-transfer" {...attrs} value={rule.kind}
            onChange={() => set(connect(draft, to, link.from, rule))}>
            {rule.kind === 'hold' ? <option value="hold">保持</option> : <option value="decimate">抽取</option>}
          </select>
        </label>
        {rule.kind === 'decimate' && <>
          <label>抽取相位
            <input type="number" min="0" data-testid="control-template-decimation-phase" {...attrs} value={value(rule.phase)}
              onChange={e => set(connect(draft, to, link.from, { ...rule, phase: e.target.valueAsNumber }))} />
          </label>
          <label>滤波
            <select data-testid="control-template-filter" {...attrs} value={rule.filter}
              onChange={e => set(connect(draft, to, link.from, { ...rule, filter: e.target.value === 'boxcar' ? 'boxcar' : 'none' }))}>
              <option value="none">不滤波</option><option value="boxcar">窗口平均</option>
            </select>
          </label>
        </>}
      </div>}
    </div>;
  };
  return <StudioDialog title="导出控制模板" onClose={onClose}>
    <div className="control-template" data-testid="control-template">
      <div className="ct-top">
        <label>工程标识<input data-testid="control-template-project" value={draft.project} onChange={e => patch({ project: e.target.value })} /></label>
        <label>执行方式<select data-testid="control-template-mode" value={continuous ? 'continuous' : 'discrete'}
          onChange={e => patch({ continuous: e.target.value === 'continuous' })}>
          <option value="discrete">离散任务</option><option value="continuous">连续方程</option>
        </select></label>
      </div>
      <p>保留画布上的块、参数和信号线。新文件不含实验，可在电路中多次引用。</p>
      {continuous ? <p>连续方程要求单个线性 PI 或一阶状态空间块。只连接一个电压输入和一个电压输出。</p> : <>
        <div className="ct-heading"><strong>采样时钟</strong>
          <button className="btn" data-testid="control-template-clock-add" onClick={addClock}>添加时钟</button>
        </div>
        {clocks.map((clock, i) => <div key={i} className="ct-clock">
          <label>标识<input data-testid="control-template-clock-id" data-index={i} value={clock.clockId}
            onChange={e => patch({ clocks: replace(clocks, i, { clockId: e.target.value }) })} /></label>
          {([['period', '周期（s）'], ['phase', '相位（s）'], ['microstep', '微步'], ['priority', '优先级']] as const).map(([k, title]) =>
            <label key={k}>{title}<input type="number" data-testid={'control-template-clock-' + k} data-index={i}
              value={value(clock[k] ?? 0)} min={k === 'priority' ? undefined : 0} step={['microstep', 'priority'].includes(k) ? '1' : 'any'}
              onChange={e => patch({ clocks: replace(clocks, i, { [k]: e.target.valueAsNumber }) })} /></label>)}
          <button className="btn" data-testid="control-template-clock-remove" data-index={i} disabled={clocks.length < 2}
            aria-label={'删除时钟 ' + clock.clockId} onClick={() => set(removeClock(draft, i))}>删除</button>
        </div>)}
        <p>同一微步内，各任务读取对方上次发布的值。较早微步的输出在后续微步可见。</p>
      </>}
      <div className="ct-heading"><strong>模板端口</strong>
        <button className="btn" data-testid="control-template-input-add" onClick={() => set(addPort(draft, 'input'))}>添加输入</button>
        <button className="btn" data-testid="control-template-output-add" onClick={() => set(addPort(draft, 'output'))}>添加输出</button>
      </div>
      {!!tagged?.components.length && <p>飞线和对外标签的接线由画布管理。请在画布修改接线或删除标签，保留端口标识可避免上一级接线失效。</p>}
      {ports.map((p, i) => <div key={p.key} className="ct-port">
        <label>{p.direction === 'input' ? '输入标识' : '输出标识'}
          <input data-testid="control-template-port-id" data-index={i} value={p.portId} readOnly={tagged?.ports.includes(p.key)}
            onChange={e => patch({ ports: replace(ports, i, { portId: e.target.value }) })} /></label>
        <label>显示名称<input data-testid="control-template-port-name" data-index={i} placeholder={p.portId} value={p.name}
          onChange={e => patch({ ports: replace(ports, i, { name: e.target.value }) })} /></label>
        <label>单位<select data-testid="control-template-port-unit" data-index={i} value={p.unit}
          onChange={e => patch({ ports: replace(ports, i, { unit: e.target.value }) })}>{units}</select></label>
        <button className="btn" data-testid="control-template-port-remove" data-index={i} disabled={tagged?.ports.includes(p.key)}
          aria-label={'删除端口 ' + p.portId} onClick={() => set(deletePort(draft, p.key))}>删除</button>
      </div>)}
      <p>外部端口跟随相连块的时钟，联合执行需要零相位。模板输出的单位同时用于源块输出。</p>
      <div className="ct-heading"><strong>块与接线</strong></div>
      <p>为各输入选择信号来源。跨任务按周期比使用保持或整数比抽取。</p>
      {blocks.map(({ part, clock, unit }, i) => {
        const cap = controlCapability(part.type);
        const external = outputs.find(p => wire(draft, { portId: p.key })?.from.componentId === part.id);
        return <section key={part.id} className="ct-block">
          <div className="ct-meta">
            <strong>{part.id} · {part.type}</strong>
            {!continuous && <label>时钟<select data-testid="control-template-block-clock" data-block-id={part.id}
              value={clocks[clock]?.clockId ?? ''} onChange={e => patch({ blocks: replace(blocks, i,
                { clock: clocks.findIndex(c => c.clockId === e.target.value) }) })}>
              <option value="" disabled>请选择</option>
              {clocks.map((c, j) => <option key={j} value={c.clockId}>{c.clockId}</option>)}
            </select></label>}
            {!!cap?.outputs.length && !continuous && <label>输出单位
              <select data-testid="control-template-block-unit" data-block-id={part.id} disabled={!!external}
                value={external?.unit ?? unit} onChange={e => patch({ blocks: replace(blocks, i, { unit: e.target.value }) })}>{units}</select></label>}
          </div>
          {cap?.inputs.map(portId => sourceRow({ componentId: part.id, portId }))}
          {!continuous && (part.type === 'Scope' ? scopeInputPorts(part).map(p => p.portId)
            : part.type === 'Sum' ? Array.from(new Set([...(cap?.optionalInputs ?? []), ...sumInputPorts(part).slice(2).map(p => p.portId)]))
            : cap?.optionalInputs)
            ?.map(portId => sourceRow({ componentId: part.id, portId }, true))}
        </section>;
      })}
      {outputs.map(p => sourceRow({ portId: p.key }))}
      {!!candidates(draft).length && <>
        <div className="ct-heading"><strong>允许实例覆盖的参数</strong></div>
        <p>勾选后，每个引用实例都可设置独立值。同名参数会同时作用于列出的块。</p>
        <div className="ct-params">{candidates(draft).map(([name, items]) =>
          <label key={name}><input type="checkbox" data-testid="control-template-parameter" data-parameter-id={name}
            checked={draft.exposed.includes(name)} onChange={e => patch({
              exposed: e.target.checked ? [...draft.exposed, name] : draft.exposed.filter(k => k !== name),
            })} /> {name} = {items[0].value}（{items.map(item => item.block).join('、')}）</label>)}
        </div>
      </>}
      <footer>
        {issue && <span role="alert" className="sev-error" data-testid="control-template-error">{issue}</span>}
        <button className="btn" data-testid="control-template-close" onClick={onClose}>取消</button>
        <button className="btn btn-primary" data-testid="control-template-apply" disabled={!template}
          onClick={() => template && onApply(template)}>另存为 .ddea</button>
      </footer>
    </div>
  </StudioDialog>;
}
