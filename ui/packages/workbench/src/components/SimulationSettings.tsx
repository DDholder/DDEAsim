import { useState } from 'react';
import type { SchematicDocument } from '@ddea/canvas';
import type { TimeWindowRange } from '@ddea/scope';
import { defaultDevice, deviceRequest, type DeviceSettings, type SimulationLevel } from '../simulation.js';
import { defaultCircuitTime, isCircuitL1 } from '../circuitExperiment.js';
import { CircuitSimulation, circuitSettingsIssue } from './CircuitSimulation.js';
import { DeviceControls } from './DeviceControls.js';
import { StudioDialog } from './StudioTools.js';

export interface RunSettings {
  level: SimulationLevel;
  device: DeviceSettings;
  stop: string;
  step: string;
  breakpoint: string;
  expand: boolean;
  method: 'zoh' | 'tustin';
  lower: string;
  upper: string;
  points: string;
}

export const defaultRun: RunSettings = {
  level: 'L1', device: defaultDevice, stop: '1', step: '0.001', breakpoint: '', expand: true,
  method: 'zoh', lower: '1', upper: '100000', points: '121',
};

export function settingsError(s: RunSettings, local: boolean, channels: number, doc?: SchematicDocument) {
  if (local) {
    const step = Number(s.step), stop = Number(s.stop);
    if (![step, stop].every(n => Number.isFinite(n) && n > 0) || step > stop) return '停止时间和步长须为正数，步长不能超过停止时间。';
    const count = Math.floor(stop / step + 1e-9) + 1;
    if (count > 100001 || count * channels > 500000) return '采样点过多，请增大步长或缩短仿真时间（每路最多 100001 点，总计最多 500000 点）。';
  } else if (s.level === 'L0') {
    if (!(Number(s.lower) > 0 && Number(s.upper) > Number(s.lower) && Number.isFinite(Number(s.upper)))) return '角频率范围须满足 0 < 起点 < 终点。';
    if (!Number.isInteger(Number(s.points)) || Number(s.points) < 3 || Number(s.points) > 2000) return '频点数须为 3 至 2000 的整数。';
  } else if (s.level === 'L2') {
    const request = deviceRequest(s.device, 'check', doc);
    if (typeof request === 'string') return request;
  } else if (s.breakpoint.trim() && !(Number.isSafeInteger(Number(s.breakpoint)) && Number(s.breakpoint) > 0)) {
    return '断点拍数须为正整数，不设断点请留空。';
  }
}

export function frequencyGrid(s: RunSettings) {
  const lo = Math.log(Number(s.lower)), hi = Math.log(Number(s.upper));
  return Array.from({ length: Number(s.points) }, (_, i) => Math.exp(lo + (hi - lo) * i / (Number(s.points) - 1)));
}

export function SimulationSettings({ document: doc, local, settings, selection, onClose, onApply, reason }: {
  document: SchematicDocument; local: boolean; settings: RunSettings; selection: TimeWindowRange | null;
  onClose: () => void; onApply: (next: RunSettings, draft: SchematicDocument) => void; reason?: string;
}) {
  const [s, update] = useState(settings);
  const [draft, setDraft] = useState(doc);
  const generic = !local && isCircuitL1(doc);
  const circuit = generic && s.level === 'L1';
  const restore = () => {
    if (local) update({ ...s, stop: defaultRun.stop, step: defaultRun.step, expand: defaultRun.expand });
    else if (s.level === 'L0') update({ ...s, method: defaultRun.method, lower: defaultRun.lower, upper: defaultRun.upper, points: defaultRun.points });
    else if (circuit) {
      setDraft({ ...draft, experiment: { ...draft.experiment, ...defaultCircuitTime } });
      update({ ...s, breakpoint: '' });
    } else if (s.level === 'L1') {
      update({ ...s, breakpoint: '', expand: defaultRun.expand });
    }
    else update({ ...s, device: generic ? { ...defaultDevice, kind: 'dpt' } : defaultDevice });
  };
  const error = (circuit || draft !== doc ? circuitSettingsIssue(draft, s.breakpoint) : undefined)
    ?? settingsError(s, local, draft.components?.length ?? 0, draft);
  const changeLevel = (level: SimulationLevel) => update({
    ...s, level, device: generic && level === 'L2' && s.device.kind === 'shortWindow'
      ? { ...s.device, kind: 'dpt' } : s.device,
  });
  const field = (key: 'step' | 'stop' | 'lower' | 'upper' | 'points' | 'breakpoint', label: string) => (
    <label>{label}<input type="number" className="a3-input" value={s[key]} step="any" min="0"
      placeholder={key === 'breakpoint' ? '留空连续运行' : undefined}
      data-testid={key === 'breakpoint' ? 'job-breakpoint-input' : `simulation-${key}`}
      onChange={e => update({ ...s, [key]: e.target.value })} /></label>);
  const display = <label>完成后显示<select className="a3-input" data-testid="simulation-display"
    value={s.expand ? 'scope' : 'drawer'} onChange={e => update({ ...s, expand: e.target.value === 'scope' })}>
    <option value="scope">新窗口</option><option value="drawer">嵌入画布下方</option>
  </select></label>;
  return <StudioDialog title="仿真设置" onClose={onClose}>
    <form className={circuit ? 'simulation-form circuit-settings' : 'simulation-form'} noValidate onSubmit={e => { e.preventDefault(); if (!error) onApply(s, draft); }}>
      {local ? <>
        <strong>{doc.kind === 'control' ? '控制图' : '本地信号'}时域仿真 · 固定步长</strong>
        <div className="settings-grid">{field('stop', '停止时间（s）')}{field('step', '采样步长（s）')}{display}</div>
        {!error && <span>从 0 s 开始，每路 {Math.floor(Number(s.stop) / Number(s.step) + 1e-9) + 1} 个采样点。</span>}
        <div className="empty-hint">按连线在本地逐拍计算。不调用原生求解器，也不执行 C-Block。</div>
      </> : <>
        {doc.kind === 'circuit' && <label>仿真档位<select value={s.level} data-testid="simulation-level" className="a3-input"
          onChange={e => changeLevel(e.target.value as SimulationLevel)}>
          <option value="L0">L0 · 平均小信号</option><option value="L1">L1 · 工程实验</option><option value="L2">L2 · 器件瞬态</option>
        </select></label>}
        {circuit ? <CircuitSimulation draft={draft} run={s} set={setDraft} update={update} />
          : s.level === 'L0' ? <div className="settings-grid">
          {field('lower', '起始角频率（rad/s）')}{field('upper', '终止角频率（rad/s）')}{field('points', '对数频点数')}
          <label>离散化方法<select value={s.method} className="a3-input" onChange={e => update({ ...s, method: e.target.value as RunSettings['method'] })}>
            <option value="zoh">ZOH · 零阶保持</option><option value="tustin">Tustin · 双线性变换</option>
          </select></label>
        </div> : s.level === 'L2' ? <DeviceControls allowReplay={!generic} settings={s.device} selection={selection} busy={false} onChange={device => update({ ...s, device })} /> : <>
          <div className="settings-grid">{field('breakpoint', '断点拍数')}{display}</div>
        </>}
        {s.level === settings.level && reason && !error && <span className="empty-hint">{reason}</span>}
      </>}
      {error && <div className="sev-error" role="alert">{error}</div>}
      <footer className="settings-actions">
        <button type="button" className="btn" onClick={restore}>{circuit ? '恢复默认时钟' : '恢复默认'}</button>
        <button type="button" className="btn" onClick={onClose}>取消</button>
        <button type="submit" data-testid="simulation-apply" className="btn btn-primary" disabled={!!error}>应用设置</button>
      </footer>
    </form>
  </StudioDialog>;
}
