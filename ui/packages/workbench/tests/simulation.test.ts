import { describe, expect, it, vi } from 'vitest';
import { WorkbenchBridge, type DeviceSolveRequest, type L2ShortWindowResult } from '../src/bridge.js';
import { defaultDevice, deviceRequest, verifiedDeviceResult } from '../src/simulation.js';

describe('桌面 L2 求解请求', () => {
  it('将微秒换成原始门极拍，不从前端指定求解器授权摘要或记录目录', () => {
    expect(deviceRequest(defaultDevice, 'one')).toEqual({
      requestId: 'one', kind: 'shortWindow', startTick: 99990, endTick: 100085, preRunTicks: 20,
    });
    expect(deviceRequest({ ...defaultDevice, kind: 'dpt', endUs: '', spicePath: '  D:/ngspice.dll  ',
      cardPath: '  D:/模型/工况.json ' }, 'two')).toEqual({
      requestId: 'two', kind: 'dpt', startTick: 0, endTick: 0, preRunTicks: 0,
      spicePath: 'D:/ngspice.dll', cardPath: 'D:/模型/工况.json',
    });
  });

  it.each([
    { endUs: '' }, { startUs: '10.05' }, { preRunUs: '-0.1' }, { startUs: '0.5' },
    { startUs: '10009' }, { endUs: '20000.1' }, { startUs: '5001.9' }, { startUs: '4998', endUs: '5000' },
  ])('拒绝非法短窗或预运行跨越阶跃：%j', patch => {
    expect(typeof deviceRequest({ ...defaultDevice, ...patch }, 'bad')).toBe('string');
  });

  it('只接受本次已收敛且来源匹配的开环记录', () => {
    const request = { ...deviceRequest(defaultDevice, 'test') as DeviceSolveRequest, runId: 'l1' };
    const bridge = new WorkbenchBridge({
      onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError: vi.fn(),
    });
    const send = vi.spyOn(bridge, 'send');
    bridge.solveDevice(request);
    bridge.cancelDevice(request.requestId);
    expect(send.mock.calls).toEqual([['l2.solve', request], ['l2.cancel', { requestId: 'test' }]]);
    const result = {
      requestId: 'test', kind: 'shortWindow', status: 'completed', convergenceStatus: 'converged',
      source: 'p4', openLoopReplay: true, dataset: { signals: [{ descriptor: { id: 'vdsV' } }] },
      evidence: { ok: true, status: 'completed', replay: { source: { runId: 'l1' } } },
    } as L2ShortWindowResult;
    expect(verifiedDeviceResult(request, result)).toBe(true);
    expect(verifiedDeviceResult({ ...request, runId: 'old' }, result)).toBe(false);
    const changes: Partial<L2ShortWindowResult>[] = [
      { requestId: 'old' }, { kind: 'dpt' }, { source: 'sample' }, { source: 'approximation' },
      { status: 'cancelled' }, { status: 'failed' }, { openLoopReplay: false },
      { convergenceStatus: 'failed' }, { evidence: { ...result.evidence, ok: false } },
      { dataset: { ...result.dataset, signals: [] } },
    ];
    for (const patch of changes) expect(verifiedDeviceResult(request, { ...result, ...patch })).toBe(false);
  });
});
