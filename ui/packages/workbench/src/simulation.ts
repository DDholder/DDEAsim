import type { DeviceSolveRequest, L2ShortWindowResult } from './bridge.js';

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

// G1 门极记录以 100 ns 为一拍，时间必须能精确落到原始记录上。
export function deviceRequest(settings: DeviceSettings, requestId: string): DeviceSolveRequest | string {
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
    if (preRunTicks < 0 || startTick < preRunTicks || startTick >= endTick || endTick > 200000) {
      return '请在 0 至 20000 µs 内设置短窗，预运行时间不能为负或超过起点。';
    }
    if (startTick - preRunTicks < 50000 && endTick >= 50000) return '短窗及预运行不能跨越 5000 µs 的负载阶跃。';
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
