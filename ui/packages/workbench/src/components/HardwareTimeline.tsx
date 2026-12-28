import type { DiscreteEventRecord } from '@ddea/scope';
import { useMemo, useState } from 'react';
import { sampleIndex, sampleTrace } from '../hardwareTrace.js';
import { eventValue } from './ControlEventDetails.js';
import { StudioDialog } from './StudioTools.js';

interface Props {
  events: DiscreteEventRecord[];
  selected?: DiscreteEventRecord | null;
  onLocate: (index: number) => void;
}

const level = (v: unknown) => v === 1 ? '高' : v === 0 ? '低' : '未记录';
const microseconds = (time: number) => Number((time * 1e6).toPrecision(12));
const edge = (e: DiscreteEventRecord) => `${eventValue(e.stateChanges?.left)} → ${eventValue(e.stateChanges?.right)}`;

export function hardwareReading(event: DiscreteEventRecord): string {
  const v = event.stateChanges ?? {};
  switch (event.source) {
    case 'adc.latch': return `t⁻ ${v.left}，t⁺ ${v.right}，采样值 ${v.sample}`;
    case 'adc.ready': return `量化码 ${v.code}，量化值 ${v.right}，${v.saturated ? '饱和' : '未饱和'}`;
    case 'isr.start': return `间隔 ${v.dtTicks}，就绪 ${v.readyTick}，预计写回 ${v.writeTick}，截止 ${v.deadlineTick}${v.missedDeadline ? '（超期）' : ''}`;
    case 'control.sample': return `${Array.isArray(v.path) ? v.path.join('/') : ''} · 输入 ${eventValue(v.inputs)} · 输出 ${eventValue(v.outputs)}`;
    case 'isr.write': return `占空比 ${v.right}，影子比较值 ${v.shadow}，影子周期 ${v.shadowPeriod}，使能 ${v.enable}`;
    case 'pwm.load': return `活动比较值 ${edge(event)}，周期 ${v.period}，周期版本 ${v.version}，使能 ${v.enable}`;
    case 'pwm.write': return `影子比较值 ${edge(event)}，影子周期 ${v.shadowPeriod}`;
    case 'pwm.compare': return `${v.down ? '向下' : '向上'}计数至 ${v.right}`;
  }
  if (event.source?.startsWith('gate.')) return `${level(v.left)} → ${level(v.right)}`;
  if (event.source?.startsWith('protection.')) {
    return `${v.right === 1 ? '触发' : '释放'}，测量 ${v.value} ${v.unit}，阈值 ${v.threshold} ${v.unit}，时间误差界 ${v.timeTolerance} s`;
  }
  return edge(event);
}

export function HardwareTimeline({ events, selected, onLocate }: Props) {
  const initial = useMemo(() => sampleIndex(events, selected), [events, selected]);
  const [source, setSource] = useState(initial.drive);
  const [sequence, setSequence] = useState(String(initial.ordinal));
  const drive = initial.groups.has(source) ? source : initial.drive;
  const samples = initial.groups.get(drive) ?? [];
  const ordinal = sequence === '' ? -1 : Number(sequence);
  const sample = samples[ordinal];
  const trace = useMemo(() => sample && sampleTrace(events, drive, sample), [events, drive, sample]);
  if (!samples.length) return <p>当前记录没有 ADC 触发事件。</p>;
  return <section className="hardware-timeline" data-testid="hardware-timeline">
    <div className="hardware-navigation">
      <label>驱动 <select className="a3-input" data-testid="hardware-drive" value={drive}
        onChange={e => { setSource(e.currentTarget.value); setSequence('0'); }}>
        {[...initial.groups.keys()].map(id => <option key={id} value={id}>{id}</option>)}
      </select></label>
      <label>采样序号 <input type="number" min={0} max={samples.length - 1} className="a3-input" value={sequence}
        data-testid="hardware-sample" onChange={e => setSequence(e.currentTarget.value)} /></label>
      <span>共 {samples.length} 拍，从 0 开始</span>
      <button className="btn" type="button" disabled={!sample || ordinal < 1} onClick={() => setSequence(String(ordinal - 1))}>上一拍</button>
      <button className="btn" type="button" disabled={!sample || ordinal + 1 >= samples.length}
        onClick={() => setSequence(String(ordinal + 1))}>下一拍</button>
    </div>
    {trace ? <>
      <p data-testid="hardware-status">{trace.state}
        {trace.load >= 0 && ` 区间末主门极为${level(trace.gate)}${trace.low ? `，低管 ${trace.low} 为${level(trace.complement)}` : ''}。`}
      </p>
      <table>
        <thead><tr><th>事件与定位</th><th>时间（µs）</th><th>硬件计数</th><th>提交值</th></tr></thead>
        <tbody>{trace.rows.map(({ index, event, active, label }) =>
          <tr key={index} data-testid="hardware-event" data-source={event.source} data-sequence={event.key.sequence}
            data-tick={event.stateChanges?.hardwareTick as number | undefined} data-commit={trace.load === index}
            data-active={active} data-late={event.stateChanges?.missedDeadline === true}>
            <td><button type="button" title={`定位到事件 ${event.key.sequence} · ${event.source}`}
              onClick={() => onLocate(index)}>{label}</button></td>
            <td title={`${event.key.time} s`}>{microseconds(event.key.time)}</td>
            <td>{String(event.stateChanges?.hardwareTick ?? '—')}</td>
            <td>{hardwareReading(event)}</td>
          </tr>)}</tbody>
      </table>
      <p>点击事件可将游标移到原始记录。硬件计数只显示设备上报的值，保护及实际门极按仿真时间定位。</p>
    </> : <p role="alert">本次记录未包含该采样序号。</p>}
  </section>;
}

export function HardwareTimingButton(props: Props) {
  const [open, show] = useState(false);
  return <>
    <button type="button" className="btn" data-testid="hardware-timing" onClick={() => show(true)}>外设时序</button>
    {open && <StudioDialog title="逐拍查看 ADC、ISR 与门极" onClose={() => show(false)}>
      <HardwareTimeline {...props} onLocate={index => { props.onLocate(index); show(false); }} />
    </StudioDialog>}
  </>;
}
