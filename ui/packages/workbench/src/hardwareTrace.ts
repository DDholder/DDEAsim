import type { DiscreteEventRecord as Event } from '@ddea/scope';

type Sample = { tick: number; index: number };
const trigger = (e: Event) => e.source === 'adc.trigger' || e.source === 'adc.drop';
const samePath = (a: unknown, b: unknown) => Array.isArray(a) && Array.isArray(b) &&
  a.length === b.length && a.every((part, i) => part === b[i]);

export function hasHardwareSamples(events: Event[]) {
  return events.some(e => trigger(e) && typeof e.stateChanges?.hardwareTick === 'number');
}

/** 从已选的实际门极边沿或装载事件反查生效的写回。同计数的新写入不属于这次装载。 */
function activeWrite(events: Event[], event?: Event | null) {
  if (!event) return;
  const gate = event.source?.startsWith('gate.') ? event.source.slice(5) : undefined;
  if (gate === undefined && event.source !== 'pwm.load' && event.source !== 'pwm.compare') return;
  let load: Record<string, unknown> | undefined;
  for (let i = events.length - 1; i >= 0; i--) {
    const row = events[i], data = row.stateChanges;
    if (!data || row.key.sequence > event.key.sequence || typeof data.hardwareTick !== 'number') continue;
    if (!load) {
      if (row.source !== 'pwm.load') continue;
      if (gate !== undefined ? gate === data.drive || gate === data.lowDrive : data.drive === event.stateChanges?.drive) load = data;
    } else if (data.drive === load.drive && data.hardwareTick < Number(load.hardwareTick)) {
      if (row.source === 'isr.write') return data;
      if (row.source === 'pwm.write') return;
    }
  }
}

/** 保留被拒绝的采样。选择依据是本次记录中的驱动、触发计数和分段路径，不读取当前工程。 */
export function sampleIndex(events: Event[], selected?: Event | null) {
  const groups = new Map<string, Sample[]>();
  let initial = activeWrite(events, selected) ?? selected?.stateChanges;
  events.forEach((event, index) => {
    const data = event.stateChanges;
    if (!data || typeof data.drive !== 'string' || typeof data.hardwareTick !== 'number') return;
    if (event.source === 'control.sample' && selected && data.tick === selected.stateChanges?.tick &&
        samePath(data.path, selected.stateChanges?.path)) initial = data;
    if (!trigger(event)) return;
    const samples = groups.get(data.drive) ?? [];
    samples.push({ tick: data.hardwareTick, index });
    groups.set(data.drive, samples);
  });
  const drive = typeof initial?.drive === 'string' && groups.has(initial.drive)
    ? initial.drive : groups.keys().next().value ?? '';
  const ordinal = groups.get(drive)?.findIndex(s => s.tick === (initial?.sourceTick ?? initial?.hardwareTick)) ?? -1;
  return { groups, drive, ordinal: Math.max(0, ordinal) };
}

interface Stage {
  index: number;
  event: Event;
  active: boolean;
  label: string;
}

const captions: Record<string, string> = {
  'adc.trigger': 'ADC 触发', 'adc.drop': 'ADC 忙，采样丢弃', 'adc.latch': '锁存',
  'adc.ready': '结果就绪', 'isr.start': 'ISR 开始', 'isr.drop': 'ISR 忙，请求丢弃',
  'isr.coalesce': '合并挂起请求', 'isr.pending': '请求挂起', 'control.sample': '控制器采样',
  'isr.write': 'ISR 结束与写回', 'pwm.load': '载波装载', 'pwm.compare': '计数器比较', 'pwm.write': '变频写入',
};

/** 只关联真实提交的事件。装载取严格早于本计数的最后一次写入，不能按周期长度推测。 */
export function sampleTrace(events: Event[], drive: string, sample: Sample) {
  const linked = new Set<number>([sample.index]);
  const ctx = events[sample.index];
  let control: Event | undefined;
  let write = -1, load = -1, replaced = -1, until = Infinity;
  let queued = false, superseded = -1;
  let low = '';
  for (let i = sample.index; i < events.length; i++) {
    const event = events[i], data = event.stateChanges;
    if (!data || data.drive !== drive) continue;
    if (data.sourceTick === sample.tick) {
      linked.add(i);
      if (event.source === 'isr.pending' || event.source === 'isr.coalesce') queued = true;
      if (event.source === 'isr.start') queued = false;
      if (event.source === 'control.sample') control = event;
      if (event.source === 'isr.write') write = i;
      if (event.source === 'isr.drop') break;
    } else if (queued && event.source === 'isr.coalesce') {
      superseded = i;
      linked.add(i);
      break;
    }
    if (write < 0 || i <= write || replaced >= 0) continue;
    if (load < 0 && (event.source === 'isr.write' || event.source === 'pwm.write')) {
      replaced = i;
      linked.add(i);
      break;
    }
    if (event.source === 'pwm.load' && Number(data.hardwareTick) > Number(events[write].stateChanges?.hardwareTick)) {
      if (load >= 0) { until = event.key.time; break; }
      load = i;
      linked.add(i);
      if (typeof data.lowDrive === 'string') low = data.lowDrive;
    }
  }
  const loadedAt = load >= 0 ? events[load].key.time : Infinity;
  const rows: Stage[] = [];
  const path = control?.stateChanges?.path;
  const end = load >= 0 ? until : events[Math.max(...linked)].key.time;
  let gate: unknown, complement: unknown;
  for (let i = 0; i < events.length; i++) {
    const event = events[i], data = event.stateChanges, source = event.source ?? '';
    const time = event.key.time;
    if (load >= 0 ? time >= end : time > end) break;
    const main = source === 'gate.' + drive;
    const secondary = !!low && source === 'gate.' + low;
    const active = time >= loadedAt;
    if (main && !active) gate = data?.right;
    if (secondary && !active) complement = data?.right;
    if (time < ctx.key.time) continue;
    const related = data && control && data.tick === control.stateChanges?.tick && samePath(path, data.path) &&
      typeof data.clockId === 'string';
    const context = (main || secondary || source === 'protection.' + drive || source === 'fault.' + drive ||
      (data?.drive === drive && ['pwm.load', 'pwm.compare', 'pwm.write'].includes(source)));
    if (!linked.has(i) && !related && !context) continue;
    const label = i === load ? '本拍命令装载' : i === replaced ? '写回被覆盖' : i === superseded ? '请求被替代'
      : main ? '实际主门极' : secondary ? '实际低管门极'
      : source === 'protection.' + drive ? '保护' : source === 'fault.' + drive ? '故障'
      : captions[source] ?? source;
    if (main && active) gate = data?.right;
    if (secondary && active) complement = data?.right;
    rows.push({ index: i, event, label, active });
  }
  const dropped = rows.some(r => r.event.source === 'isr.drop');
  const state = ctx.source === 'adc.drop' ? 'ADC 正忙，本拍未采样。'
    : dropped ? 'ISR 正忙，本次请求已丢弃。'
    : superseded >= 0 ? '挂起请求已被更新的采样替代，本拍未执行。'
    : replaced >= 0 ? '本次写回在装载前被覆盖，未生效。'
    : write < 0 ? '记录中尚无本拍写回。'
    : load < 0 ? '已写入影子寄存器，记录中尚无后续装载。'
    : '本拍命令已装载。下方列出下一次装载前的实际门极变化。';
  return { rows, state, load, write, replaced, gate, low, complement };
}
