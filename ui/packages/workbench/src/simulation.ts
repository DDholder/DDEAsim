import type { ComponentDecl, SchematicDocument } from '@ddea/canvas';
import type { DeviceSolveRequest, L2ShortWindowResult } from './bridge.js';
import { resistanceError } from './resistance.js';

export type SimulationLevel = 'L0' | 'L1' | 'L2';
export type DeviceSettings = {
  kind: DeviceSolveRequest['kind'];
  startUs: string;
  endUs: string;
  preRunUs: string;
  cardPath: string;
  fastDrive?: boolean;
  spicePath: string;
};

export const defaultDevice: DeviceSettings = {
  kind: 'shortWindow', startUs: '9999', endUs: '10008.5', preRunUs: '2', cardPath: '', spicePath: '',
};

type ReplayModel = Pick<SchematicDocument, 'components' | 'experiment'>;

// 这里只做运行前提示。阻值、门极和初态一律由宿主从已校验的冻结记录提取。
function windowProblem(model: ReplayModel, origin: number, end: number): string | undefined {
  const exp = model.experiment;
  if (typeof exp?.endTime !== 'number' || !Number.isFinite(exp.endTime)) return '短窗需要有效的 L1 停止时间。';
  const last = Math.round(exp.endTime * 1e7);
  if (end > last) return `短窗终点不能超过 L1 停止时间 ${last / 10} µs。`;
  const checkSource = (id: string, source: ComponentDecl) => {
    if (!['Constant', 'Step'].includes(source.type)) return `负载 ${id} 由连续或周期信号控制，L2 短窗只支持恒定阻值或窗口外的阶跃。`;
    const error = resistanceError(source);
    if (error) return `负载 ${id}：${error}`;
    if (source.type !== 'Step') return;
    // G1 与宿主 BuckTiming::ticks 采用同一时间量化规则，包括短窗外的阶跃。
    const position = Number(source.stepTime) / 1e-7;
    const tick = Math.round(position);
    if (!Number.isSafeInteger(tick) || position < 0 || Math.abs(position - tick) > 1e-8) {
      return `负载 ${id} 的阶跃时间须为非负的 100 ns 整数倍。`;
    }
    if (source.initialValue === source.finalValue) return;
    if (origin < tick && tick <= end) {
      return `短窗及预运行不能跨越负载 ${id} 在 ${tick / 10} µs 的阶跃。`;
    }
  };
  const components = model.components ?? [];
  const signals: ComponentDecl[] = Array.isArray(exp.signals) ? exp.signals : [];
  if (exp.step !== undefined) {
    if (signals.length) return '旧版负载阶跃与显式阻值信号不能混用。';
    const step = exp.step as Record<string, unknown> | null;
    const load = components.find(c => c.type === 'R' && c.id === step?.component);
    if (!step || !load) return '旧版负载阶跃必须指定已连接的电阻。';
    const error = checkSource(load.id, { id: load.id, type: 'Step', stepTime: step.time,
      initialValue: load.value, finalValue: step.value });
    if (error) return error;
  }
  for (const c of components) {
    if (c.type !== 'VariableResistor') continue;
    const sources = signals.filter(s => s?.id === c.resistanceSource);
    const source = sources[0];
    if (sources.length !== 1 || !source || typeof c.resistanceSource !== 'string') {
      return `负载 ${c.id} 需要唯一的阶跃或常量信号，阻值须为正。`;
    }
    const error = checkSource(c.id, source);
    if (error) return error;
  }
}

// G1 门极记录以 100 ns 为一拍，时间必须能精确落到原始记录上。
export function deviceRequest(settings: DeviceSettings, requestId: string, model?: ReplayModel): DeviceSolveRequest | string {
  const { kind, cardPath, spicePath } = settings;
  const ticks = (text: string) => {
    const n = Number(text) * 10;
    return text.trim() && Math.abs(n - Math.round(n)) < 1e-8 ? Math.round(n) : NaN;
  };
  const startTick = ticks(settings.startUs);
  const endTick = ticks(settings.endUs);
  const preRunTicks = ticks(settings.preRunUs);
  if (kind === 'shortWindow') {
    if (![startTick, endTick, preRunTicks].every(Number.isSafeInteger)) return '短窗与预运行时间须为 0.1 µs 的整数倍。';
    if (preRunTicks <= 0 || startTick < preRunTicks || startTick >= endTick) {
      return '短窗起点须早于终点，预运行时间须为正且不能超过起点。';
    }
    if (model) {
      const error = windowProblem(model, startTick - preRunTicks, endTick);
      if (error) return error;
    }
  }
  return {
    kind, requestId,
    startTick: kind === 'dpt' ? 0 : startTick,
    endTick: kind === 'dpt' ? 0 : endTick,
    preRunTicks: kind === 'dpt' ? 0 : preRunTicks,
    ...(cardPath.trim() && { cardPath: cardPath.trim() }),
    ...(!cardPath.trim() && settings.fastDrive && { fastDrive: true }),
    ...(spicePath.trim() && { spicePath: spicePath.trim() }),
  };
}

export function verifiedDeviceResult(request: DeviceSolveRequest, result: L2ShortWindowResult): boolean {
  if (result.requestId !== request.requestId || result.kind !== request.kind || result.source !== 'p4' ||
      result.status !== 'completed' || result.evidence?.ok !== true || result.evidence.status !== 'completed' ||
      result.convergenceStatus !== 'converged' || !result.dataset.signals.length) return false;
  const replay = result.evidence.replay as { source?: { runId?: string } } | undefined;
  return request.kind === 'dpt' || (result.openLoopReplay && !!request.runId && replay?.source?.runId === request.runId);
}
