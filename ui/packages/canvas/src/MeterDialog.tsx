import { useEffect, useMemo, useRef, useState } from 'react';
import { insertMeter, measurementChoices, type ElectricalPickup, type MeterType } from './autoMeasurement.js';
import type { CanvasCommand } from './history.js';
import type { SchematicDocument } from './types.js';

export function MeterDialog({ doc, pickup, execute, close }: {
  doc: SchematicDocument;
  pickup: ElectricalPickup;
  execute: (command: CanvasCommand) => void;
  close: () => void;
}) {
  const element = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = element.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  const choices = useMemo(() => measurementChoices(doc, pickup), [doc, pickup]);
  const [type, setType] = useState<MeterType>('MeasurementProbe');
  const [reverse, setReverse] = useState(false);
  const [reference, setReference] = useState(choices.reference?.node ?? '');
  const [branch, setBranch] = useState(choices.branches.length === 1 ? choices.branches[0].key : '');
  const [targetId, setTarget] = useState(choices.targets.find(c => c.id === pickup.terminal?.instanceId)?.id ??
    (choices.targets.length === 1 ? choices.targets[0].id : ''));
  const [error, setError] = useState('');
  const active = choices.branches.find(b => b.key === branch);
  const target = choices.targets.find(c => c.id === targetId);
  const voltage = type === 'MeasurementProbe', current = type === 'Ammeter';
  const ready = voltage ? !!choices.references.get(reference) : current ? !!active : !!target;
  const hint = voltage ? reference && `正端（+）${reverse ? reference : pickup.graph.netId}　负端（−）${reverse ? pickup.graph.netId : reference}`
    : current ? active && '正方向　' + (reverse ? active.label.split(' → ').reverse().join(' → ') : active.label)
      : target && `电压为 ${target.p} − ${target.n}，电流以 ${reverse ? 'n → p' : 'p → n'} 为正。`;
  return <dialog ref={element} className="studio-dialog" data-testid="meter-dialog" aria-label="插入测量元件"
    onCancel={close} onKeyDown={e => e.stopPropagation()}
    style={{ width: 400, maxWidth: '90vw', padding: 20, color: 'var(--text, CanvasText)', backgroundColor: 'var(--panel, Canvas)' }}>
    <form style={{ display: 'grid', gridTemplateColumns: 'minmax(0, 1fr)', gap: 14, fontSize: 13, overflowWrap: 'anywhere' }} onSubmit={event => {
      event.preventDefault();
      if (!ready) return;
      try {
        const command = insertMeter(doc, pickup, { type, reverse, reference, branch, targetId });
        execute(command);
        close();
      } catch (err) { setError(err instanceof Error ? err.message : '测量接线失败。'); }
    }}>
      <strong style={{ fontSize: 15 }}>测量节点 {pickup.graph.netId} · 接入 {pickup.scope.instanceId} 的第 {pickup.scope.portId.slice(2)} 通道</strong>
      <label>测量类型　<select className="a3-input" data-testid="meter-type" value={type}
        onChange={e => { setType(e.target.value as MeterType); setReverse(false); setError(''); }}>
        <option value="MeasurementProbe">电压（V）</option>
        <option value="Ammeter">支路电流（A）</option>
        <option value="PowerMeter">瞬时功率（W）</option>
        <option value="EnergyMeter">累计能量（J）</option>
      </select></label>
      {voltage ? <label>参考节点　<select className="a3-input" data-testid="meter-reference" value={reference} onChange={e => setReference(e.target.value)}>
        <option value="">请选择参考点</option>
        {[...choices.references].map(([node, pin]) => <option key={node} value={node}>{node}（{pin.instanceId}.{pin.portId}）</option>)}
      </select></label> : current ? <label>串入支路　<select className="a3-input" data-testid="meter-branch" value={branch} onChange={e => setBranch(e.target.value)}>
        <option value="">请选择具体支路</option>
        {choices.branches.map(b => <option key={b.key} value={b.key}>{b.label}</option>)}
      </select></label> : <label>被测元件　<select className="a3-input" data-testid="meter-component" value={targetId} onChange={e => setTarget(e.target.value)}>
        <option value="">请选择具体元件</option>
        {choices.targets.map(c => <option key={c.id} value={c.id}>{c.id}（{c.p} → {c.n}）</option>)}
      </select></label>}
      <label><input type="checkbox" data-testid="meter-reverse" checked={reverse} onChange={e => setReverse(e.target.checked)} />
        {voltage ? '交换正负表笔' : current ? '反转电流表方向' : '输出为正（默认吸收为正）'}</label>
      <div style={{ lineHeight: 1.6 }}>{hint || (voltage ? '请选择本地参考点。' : current
        ? choices.branches.length ? '此处有分支，请选择电流表所在的线段。' : '此处不能串入电流表，请选择支路上两端均已连接的导线。'
        : '按元件端电压和支路电流测量。')}</div>
      {error && <div role="alert">{error}</div>}
      <div style={{ display: 'flex', gap: 8, justifyContent: 'flex-end' }}>
        <button className="btn" type="button" data-testid="cancel-meter" onClick={close}>取消</button>
        <button className="btn btn-primary" data-testid="insert-meter" disabled={!ready}>插表并接线</button>
      </div>
    </form>
  </dialog>;
}
