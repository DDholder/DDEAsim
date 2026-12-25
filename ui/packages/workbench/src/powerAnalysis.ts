import type { SignalDescriptor, SignalSeries } from '@ddea/scope';

export const powerRoles = { input: '电源输入', load: '输出负载', loss: '内部损耗' };
type Role = keyof typeof powerRoles;
type Channel = { role: Role; component: string; kind: 'power' | 'energy' };

/** 编译器以 JSON 数组编码用途、元件标识，标识本身也可能包含引号或逗号。 */
export function powerChannel({ id, quantity, unit }: SignalDescriptor): Channel | undefined {
  const power = quantity === 'power' && unit === 'W' && id.startsWith('P[');
  const energy = quantity === 'energy' && unit === 'J' && id.startsWith('E[');
  if (!power && !energy) return;
  try {
    const pair = JSON.parse(id.slice(1));
    if (!Array.isArray(pair) || pair.length !== 2) return;
    const [role, component] = pair;
    if ((role === 'loss' || role === 'load' || role === 'input') && typeof component === 'string') {
      return { role, component, kind: power ? 'power' : 'energy' };
    }
  } catch { /* 导入的其它功率通道不参与电路汇总。 */ }
}

type PowerRow = {
  role: Role; component: string; powerId?: string; power?: number; energy?: number; average?: number;
};

/** 取积分器累积能量计算平均值，不对显示窗口、抽稀波形或开关边沿重复采样求算术均值。 */
export function powerReport(signals: SignalSeries[]) {
  const pairs = new Map<string, PowerRow>();
  const totals = { input: 0, load: 0, loss: 0 };
  let time: number | undefined;
  let consistent = true;
  let hasLoad = false;
  for (const signal of signals) {
    const channel = powerChannel(signal.descriptor);
    if (!channel) continue;
    const { component, role, kind } = channel;
    const key = signal.descriptor.id.slice(1);
    const row: PowerRow = pairs.get(key) ?? { component, role };
    pairs.set(key, row);
    const sample = signal.samples.at(-1) ?? signal.lastSample;
    if (!sample || !Number.isFinite(sample.value) || !Number.isFinite(sample.time)) {
      consistent = false;
      continue;
    }
    time ??= sample.time;
    if (time !== sample.time || row[kind] !== undefined) consistent = false;
    row[kind] = sample.value;
    if (kind === 'power') row.powerId = signal.descriptor.id;
    else {
      totals[role] += sample.value;
      if (role === 'load') hasLoad = true;
      if (sample.time > 0) row.average = sample.value / sample.time;
    }
  }
  if (!pairs.size) return;
  const rows = Array.from(pairs.values());
  if (!consistent || rows.some(row => row.energy === undefined || row.power === undefined) ||
      !Object.values(totals).every(Number.isFinite)) return { issue: '功率与能量记录缺失或末帧不一致。' } as const;
  const duration = time ?? 0;
  const efficiency = totals.load / totals.input * 100;
  const reason = duration <= 0 ? '尚无有效统计时长。' : !hasLoad ? '未指定输出负载。'
    : totals.input <= 0 ? '净输入能量不为正。' : !Number.isFinite(efficiency) ? '效率超出数值范围。' : undefined;
  return { rows, duration, totals, reason, efficiency: reason ? undefined : efficiency };
}
