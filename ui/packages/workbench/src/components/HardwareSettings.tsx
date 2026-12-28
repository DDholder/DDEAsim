import type { SchematicDocument } from '@ddea/canvas';
import { circuitNodes } from '../circuitExperiment.js';
import type { Measurement } from '../coupling.js';
import { hardwarePeriod, type HardwareDriver, type Protection } from '../hardwareDrive.js';
import { choice, number, pairs, replace } from './JointFields.js';

interface Props {
  doc: SchematicDocument;
  driver: HardwareDriver;
  index: number;
  analog: Measurement[];
  onChange: (driver: HardwareDriver) => void;
}

export function HardwareSettings({ doc, driver: d, index, analog, onChange }: Props) {
  const { adc, isr } = d;
  if (!adc || !isr) return <p className="sev-error">缺少 ADC 或 ISR 设置。请修复工程，或重新选择硬件模式并配置参数。</p>;
  const key = (field: string) => `hardware-${field}-${index}`;
  const edit = (fields: Partial<HardwareDriver>) => onChange({ ...d, ...fields });
  const sample = (fields: Partial<typeof adc>) => edit({ adc: { ...adc, ...fields } });
  const period = hardwarePeriod(d);
  const unit = doc.ports.find(p => p.portId === adc.portId)?.unit ?? '';
  const low = d.lowDrive;
  const writes = Array.isArray(d.periodWrites) ? d.periodWrites : [];
  const queue = (rows: typeof writes) => {
    const next: HardwareDriver = { ...d, periodWrites: rows };
    if (!rows.length) delete next.periodWrites;
    onChange(next);
  };
  const count = (ticks: number) => Number((ticks * d.tickSeconds * 1e6).toPrecision(7));
  return <section data-testid={key('settings')}>
    <h4>计数器与影子装载</h4>
    <div className="settings-grid">
      {number('硬件时基（s）', key('tick'), d.tickSeconds, tickSeconds => edit({ tickSeconds }))}
      {number('互补死区（计数）', key('dead'), d.deadTicks, deadTicks => edit({ deadTicks }))}
      {choice('对齐方式', key('alignment'), d.alignment, [['edge', '边沿对齐'], ['center', '中心对齐']],
        mode => edit(mode === 'edge' ? { alignment: 'edge', loadPoint: 'zero' } : { alignment: 'center' }))}
      {choice('装载点', key('load'), d.loadPoint, d.alignment === 'center'
        ? [['zero', '零点'], ['peak', '峰值'], ['zeroAndPeak', '零点和峰值']] : [['zero', '零点']],
        loadPoint => edit({ loadPoint: loadPoint as HardwareDriver['loadPoint'] }))}
      <label>互补低管标识<input className="a3-input" data-testid={key('low')} placeholder="留空仅使用主门极" value={low ?? ''}
        onChange={e => {
          const next: HardwareDriver = { ...d, lowDrive: e.currentTarget.value };
          if (!next.lowDrive) delete next.lowDrive;
          onChange(next);
        }} /></label>
    </div>
    {Number.isFinite(period) && period >= 2 && <p data-testid={key('period')}>
      初始周期 {period} 个计数（{count(period)} µs）。同一时刻先装载旧影子值，再写入新值。
    </p>}
    {low && <p>请在下方为 {low} 选择低管。清空标识或切换调制方式会断开低管门极。</p>}
    <h4>ADC 采样与量化</h4>
    <div className="settings-grid">
      {choice('采样端口', key('adc-port'), adc.portId, pairs(analog.map(m => m.portId)), portId => sample({ portId }))}
      {choice('锁存侧', key('side'), adc.side, [['left', '左极限 t⁻'], ['right', '右极限 t⁺']],
        side => sample({ side: side === 'right' ? 'right' : 'left' }))}
      {number('窗口（计数）', key('window'), adc.windowTicks, windowTicks => sample({ windowTicks }))}
      {number('转换（计数）', key('conversion'), adc.conversionTicks, conversionTicks => sample({ conversionTicks }))}
      {number(`量程下限（${unit}）`, key('lower'), adc.lower, lower => sample({ lower }))}
      {number(`量程上限（${unit}）`, key('upper'), adc.upper, upper => sample({ upper }))}
      {number('分辨率（位）', key('bits'), adc.bits, bits => sample({ bits }))}
      {choice('量化方式', key('rounding'), adc.rounding, [['nearest', '就近取整'], ['floor', '向下取整']],
        rounding => sample({ rounding: rounding === 'nearest' ? 'nearest' : 'floor' }))}
    </div>
    <h4>ISR 触发与写回</h4>
    <div className="settings-grid">
      {number('写回延迟（计数）', key('delay'), isr.writeDelayTicks, writeDelayTicks => edit({ isr: { ...isr, writeDelayTicks } }))}
      {choice('忙时处理', key('busy'), isr.busy, [['drop', '丢弃请求'], ['coalesce', '保留最新挂起请求']],
        busy => edit({ isr: { ...isr, busy: busy === 'drop' ? 'drop' : 'coalesce' } }))}
    </div>
    {[d.tickSeconds, adc.windowTicks, adc.conversionTicks, isr.writeDelayTicks].every(Number.isFinite) &&
      <p data-testid={key('latency')}>按配置，空闲时从触发到结果就绪需 {count(adc.windowTicks + adc.conversionTicks)} µs，
        再经 {count(isr.writeDelayTicks)} µs 写回。实际时刻见示波器的外设时序。</p>}
    <details><summary>变频写入（{writes.length}）</summary>
      {writes.map((w, i) => {
        const patch = (fields: Partial<typeof w>) => queue(replace(writes, i, { ...w, ...fields }));
        return <div className="settings-grid" key={i}>
          {number('写入时刻（计数）', key(`write-${i}`), w?.tick, tick => patch({ tick }))}
          {number('周期（计数）', key(`period-${i}`), w?.periodTicks, periodTicks => patch({ periodTicks }))}
          {number('比较值（计数）', key(`compare-${i}`), w?.compareTicks, compareTicks => patch({ compareTicks }))}
          <button type="button" className="btn" onClick={() => queue(writes.filter((_, j) => i !== j))}>移除写入</button>
        </div>;
      })}
      <button type="button" className="btn" data-testid={key('add-write')} onClick={() =>
        queue([...writes, { tick: (writes.at(-1)?.tick ?? 0) + 1, periodTicks: period,
          compareTicks: Math.round(d.initialDuty * period / (d.alignment === 'center' ? 2 : 1)) }])}>添加变频写入</button>
    </details>
    <ProtectionSettings doc={doc} index={index} protection={d.protection} onChange={protection => {
      const next = { ...d, protection };
      if (!protection) delete next.protection;
      onChange(next);
    }} />
    <p>切换为理想或同步 PWM 时会移除本驱动的外设、变频写入与保护设置。</p>
  </section>;
}

function ProtectionSettings({ doc, index, protection: p, onChange }: {
  doc: SchematicDocument; index: number; protection?: Protection; onChange: (p?: Protection) => void;
}) {
  const key = (field: string) => `hardware-protection-${field}-${index}`;
  const nodes = pairs(circuitNodes(doc));
  const branches = pairs((doc.components ?? []).filter(c => c.type === 'L' || c.type === 'R').map(c => c.id));
  const unit = p?.kind === 'voltage' ? 'V' : 'A';
  return <details open={!!p}><summary>阈值保护 · {p ? '已配置' : '未启用'}</summary>
    <div className="settings-grid">
      {choice('保护类型', key('kind'), p?.kind ?? '', [['', '未启用'], ['current', '支路电流'], ['voltage', '差分电压']], kind => {
        if (!kind) return onChange();
        const defaults = { direction: 'rising' as const, latched: false, threshold: 1, release: 0.9 };
        onChange(kind === 'current' ? { ...defaults, kind, component: '', sign: 1 } : { ...defaults, kind: 'voltage', p: '', n: '' });
      })}
      {p?.kind === 'current' && <>
        {choice('支路', key('branch'), p.component, branches, component => onChange({ ...p, component }))}
        {choice('电流方向', key('sign'), String(p.sign), [['1', '正端 → 负端'], ['-1', '负端 → 正端']],
          sign => onChange({ ...p, sign: sign === '1' ? 1 : -1 }))}
      </>}
      {p?.kind === 'voltage' && <>
        {choice('正端', key('positive'), p.p, nodes, v => onChange({ ...p, p: v }))}
        {choice('负端', key('negative'), p.n, nodes, n => onChange({ ...p, n }))}
      </>}
      {p && <>
        {choice('触发方向', key('direction'), p.direction, [['rising', '上升穿越'], ['falling', '下降穿越']],
          direction => onChange({ ...p, direction: direction === 'rising' ? 'rising' : 'falling' }))}
        {number(`触发阈值（${unit}）`, key('threshold'), p.threshold, threshold => onChange({ ...p, threshold }))}
        {number(`释放阈值（${unit}）`, key('release'), p.release, release => onChange({ ...p, release }))}
        <label className="power-option"><input type="checkbox" data-testid={key('latched')} checked={p.latched}
          onChange={e => onChange({ ...p, latched: e.currentTarget.checked })} />触发后保持锁存</label>
      </>}
    </div>
  </details>;
}
