import type { DiscreteEventRecord } from '@ddea/scope';
import { useMemo, useState } from 'react';

const labels: Record<string, string> = {
  error: '误差', trial: '积分候选值', integral: '积分', unclamped: '限幅前', frozen: '积分冻结',
  saturated: '饱和', stored: '存储值', output: '输出', filter: '滤波状态', reset: '复位',
  enabled: '使能', derivative: '微分项', limited: '限幅', previous: '上一拍',
};

function values(value: unknown, translate: boolean) {
  if (!value || typeof value !== 'object') return '—';
  return Object.entries(value).map(([name, v]) => {
    const caption = translate && Object.hasOwn(labels, name) ? labels[name] : name;
    return `${caption}=${v === true ? '是' : v === false ? '否' : JSON.stringify(v)}`;
  }).join('，') || '—';
}

export function instancePath(event: DiscreteEventRecord) {
  const path = event.stateChanges?.path;
  return Array.isArray(path) ? path.join('/') : undefined;
}

export function eventValue(value: unknown) {
  return value && typeof value === 'object' ? values(value, false) : String(value ?? '—');
}

/** 以记录中的实例分段、时钟和块输出区分同名来源，不将全局事件序号当作局部任务序号。 */
export function controlEventIndex(events: DiscreteEventRecord[]) {
  const groups = new Map<string, { label: string; rows: Map<number, number> }>();
  events.forEach((event, i) => {
    const { path, clockId, sequence } = event.stateChanges ?? {};
    if (!Array.isArray(path) || typeof clockId !== 'string' || typeof sequence !== 'number') return;
    const id = JSON.stringify([path, clockId, event.source]);
    const group = groups.get(id) ?? {
      label: `${path.join('/')} · ${clockId} · ${event.source}`, rows: new Map<number, number>(),
    };
    group.rows.set(sequence, i);
    groups.set(id, group);
  });
  return groups;
}

export function JointEventSearch({ events, onLocate }: {
  events: DiscreteEventRecord[];
  onLocate: (index: number) => void;
}) {
  const groups = useMemo(() => controlEventIndex(events), [events]);
  const [source, setSource] = useState('');
  const [sequence, setSequence] = useState('0');
  if (!groups.size) return null;
  const options = [...groups.entries()];
  const key = groups.has(source) ? source : options[0][0];
  const index = sequence === '' ? undefined : groups.get(key)?.rows.get(Number(sequence));
  return <div className="joint-event-search">
    <select aria-label="实例、时钟与控制块" data-testid="joint-event-source" value={key}
      onChange={e => setSource(e.currentTarget.value)}>
      {options.map(([id, group]) => <option key={id} value={id}>{group.label}</option>)}
    </select>
    <input type="number" min={0} step={1} aria-label="任务序号" data-testid="joint-event-sequence" value={sequence}
      onChange={e => setSequence(e.currentTarget.value)} />
    <button type="button" className="btn btn-xs" data-testid="joint-event-locate" disabled={index === undefined}
      onClick={() => index !== undefined && onLocate(index)}>{index === undefined ? '未记录' : '定位该拍'}</button>
  </div>;
}

/** 只展示工作进程发布的离散事件，独立于示波器降采样与当前画布修订。 */
export function ControlEventDetails({ event }: { event: DiscreteEventRecord }) {
  const data = event.stateChanges;
  if (!data) return null;
  const path = instancePath(event);
  return <div className="control-event" data-testid="control-event-details" data-source={event.source}
    data-instance-path={path} data-sequence={event.key.sequence} data-task-sequence={data.sequence == null ? undefined : String(data.sequence)}>
    <strong>{path && `${path} · `}{event.source}
      {data.drive != null && ` · 驱动 ${String(data.drive)}`}
      {data.clockId != null && ` · 时钟 ${String(data.clockId)}`}
      {data.sequence != null && ` · 任务序号 ${String(data.sequence)}`}</strong>
    <div>{event.key.time} s · 微步 {event.key.microstep} · {event.source === 'cblock.step'
      ? `间隔 ${data.dtTicks} ps · 输出 ${eventValue(data.outputs)}` : `t⁻ ${eventValue(data.left)} → t⁺ ${eventValue(data.right)}`}</div>
    {data.inputs != null && <div>输入 {values(data.inputs, false)}</div>}
    {data.state != null && <div>状态 {values(data.state, true)}</div>}
  </div>;
}
