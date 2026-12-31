import { describe, expect, it, vi } from 'vitest';
import { WorkbenchBridge, type DeviceSolveRequest, type L2ShortWindowResult } from '../src/bridge.js';
import { defaultDevice, deviceRequest, verifiedDeviceResult } from '../src/simulation.js';

describe('桌面 L2 求解请求', () => {
  it('V2 按提交序号取窗，既不下发推算时标也不让区间混入独立测试', () => {
    const model = { experiment: { wiringVersion: 2, endTime: 2.35e-5, samplePeriod: 1e-6 } };
    const settings = { ...defaultDevice, startCommit: '3', endCommit: '25', startUs: '0.005' };
    expect(deviceRequest(settings, 'v2', model)).toEqual({
      requestId: 'v2', kind: 'shortWindow', startTick: 0, endTick: 0, preRunTicks: 0,
      continuousWindow: { originCommit: 1, startCommit: 3, endCommit: 25 },
    });
    for (const patch of [{ originCommit: '0' }, { startCommit: '1' }, { endCommit: '3' }, { endCommit: '3.1' }]) {
      expect(deviceRequest({ ...settings, ...patch }, 'bad', model)).toContain('提交序号');
    }
    expect(deviceRequest({ ...settings, kind: 'dpt' }, 'test', model)).not.toHaveProperty('continuousWindow');
  });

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
    { startUs: '10009' }, { preRunUs: '0' },
  ])('拒绝非法短窗或预运行：%j', patch => {
    expect(typeof deviceRequest({ ...defaultDevice, ...patch }, 'bad')).toBe('string');
  });

  it('普通电阻不虚构阶跃，停止时间由当前 L1 决定，工况不写入请求', () => {
    const model = { experiment: { endTime: 0.03 }, components: [{ id: 'R2', type: 'R', value: 8 }] };
    const settings = { ...defaultDevice, startUs: '4998', endUs: '5000' };
    expect(deviceRequest(settings, 'r', model)).toEqual({
      requestId: 'r', kind: 'shortWindow', startTick: 49980, endTick: 50000, preRunTicks: 20,
    });
    expect(deviceRequest({ ...settings, startUs: '29990', endUs: '30000' }, 'r', model)).toHaveProperty('endTick', 300000);
    expect(deviceRequest({ ...settings, endUs: '30000.1' }, 'r', model)).toContain('30000 µs');
  });

  it('按真实阶跃检查预运行与闭区间终点，起点右极限和等值阶跃允许重放', () => {
    const load = { id: 'R2', type: 'R', value: 8 };
    const step = { component: 'R2', time: 0.003, value: 4 };
    const model = { experiment: { endTime: 0.02, step }, components: [load] };
    const request = (startUs: string, endUs: string) => deviceRequest({ ...defaultDevice, startUs, endUs }, 'r', model);
    expect(request('2998', '3000')).toContain('3000 µs');
    expect(request('3001.9', '3010')).toContain('R2');
    expect(request('3002', '3010')).toHaveProperty('startTick', 30020);
    step.value = 8;
    expect(request('2998', '3000')).toHaveProperty('endTick', 30000);
  });

  it('逐支路检查显式可变电阻，拒绝悬空或未知的负载信号', () => {
    const settings = { ...defaultDevice, startUs: '2999', endUs: '3010' };
    const components = ['a', 'b', 'b'].map((resistanceSource, i) => ({
      id: `R${i}`, type: 'VariableResistor', resistanceSource,
    }));
    const constant = { id: 'a', type: 'Constant', value: 8 };
    const step = { id: 'b', type: 'Step', stepTime: 0.003, initialValue: 10, finalValue: 2 };
    const request = (...signals: unknown[]) => deviceRequest(settings, 'r', { components, experiment: { endTime: 0.01, signals } });
    expect(request(constant, step)).toContain('3000 µs');
    for (const stepTime of [0, 0.01, 0.04]) expect(request(constant, { ...step, stepTime })).toHaveProperty('endTick', 30100);
    expect(request(constant)).toContain('R1');
    expect(request(constant, { id: 'b', type: 'Ramp', initialValue: 12, startTime: 0, slope: 1 })).toContain('L2 短窗');
    expect(request(constant, { ...step, type: 'Sine' })).toContain('R1');
    expect(request(constant, { ...step, stepTime: 1.5e-7 })).toContain('100 ns');
    expect(request(constant, { ...step, stepTime: 2e-7 })).toHaveProperty('endTick', 30100);
    expect(request(constant, { ...step, stepTime: 0.01500005 })).toContain('100 ns');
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
    const continuousWindow = { originCommit: 1, startCommit: 3, endCommit: 25 };
    const v2 = { ...request, continuousWindow };
    const replay = { ...continuousWindow, gates: [{}], source: { runId: 'l1', digest: 'abc', engine: 'circuit-l1/1' } };
    const observed = { ...result, evidence: { ...result.evidence, replay } };
    expect(verifiedDeviceResult(v2, result)).toBe(false);
    expect(verifiedDeviceResult(request, observed)).toBe(false);
    expect(verifiedDeviceResult(v2, observed)).toBe(true);
    expect(verifiedDeviceResult({ ...v2, continuousWindow: { ...continuousWindow, startCommit: 4 } }, observed)).toBe(false);
    const changes: Partial<L2ShortWindowResult>[] = [
      { requestId: 'old' }, { kind: 'dpt' }, { source: 'sample' }, { source: 'approximation' },
      { status: 'cancelled' }, { status: 'failed' }, { openLoopReplay: false },
      { convergenceStatus: 'failed' }, { evidence: { ...result.evidence, ok: false } },
      { dataset: { ...result.dataset, signals: [] } },
    ];
    for (const patch of changes) expect(verifiedDeviceResult(request, { ...result, ...patch })).toBe(false);
  });
});
