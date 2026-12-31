import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { WorkbenchBridge, type CircuitCompileReport } from '../src/bridge.js';
import { defaultSmallSignal, smallSignalConfig, smallSignalSources, type SmallSignalResult } from '../src/smallSignal.js';
import { SmallSignalPanel, SmallSignalResponse } from '../src/components/SmallSignalPanel.js';
import { createBlankWorkspace } from '../src/workbenchState.js';

const config = {
  sourceId: 'Vin', outputId: 'V["out","0"]', frequenciesHz: [100, 300, 1000], amplitude: 0.01,
  warmupCycles: 4, measureCycles: 3, samplesPerCycle: 64,
};
const result: SmallSignalResult = {
  format: 'ddea.small-signal/1', method: 'L1_injection', modelDigest: 'm', planDigest: 'd',
  sourceId: config.sourceId, outputId: config.outputId, inputUnit: 'V', outputUnit: 'V', bias: 12,
  amplitude: config.amplitude, points: config.frequenciesHz.map(frequencyHz => ({
    frequencyHz, valid: frequencyHz !== 300, gainDb: frequencyHz === 300 ? 999 : -6.0206,
    phaseDeg: 0, relativeMismatch: frequencyHz === 300 ? 0.15 : 1e-8, settlingError: 0,
    diagnostics: frequencyHz === 300 ? ['未通过线性区检验'] : [],
  })),
};

function setup() {
  const postMessage = vi.fn();
  vi.stubGlobal('window', { chrome: { webview: { postMessage } } });
  const bridge = new WorkbenchBridge({
    onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError: vi.fn(),
  });
  const last = () => postMessage.mock.calls.at(-1)![0];
  const frozenDocument = createBlankWorkspace('circuit').history.present;
  frozenDocument.components = [
    { id: 'Vin', type: 'Voltage', value: 12 }, { id: 'Iin', type: 'Current', value: 1 },
    { id: 'PWM', type: 'Voltage', pwmDrive: 'pulse' }, { id: 'u', type: 'Current', signalControl: 's' },
    { id: 'step', type: 'Voltage', value: 15 }, { id: 'meter', type: 'Ammeter' },
  ];
  frozenDocument.experiment!.sources = [{ component: 'step', value: 10, time: 1e-4 }];
  const input = { frozenDocument, frozenRevision: 4, planDigest: 'd', config };
  const reply = (patch = {}) => bridge.dispatchIncoming({
    protocolVersion: '1.0', type: 'circuit.sweepResult.v1',
    payload: { requestId: last().payload.requestId, frozenRevision: 4, planDigest: 'd', result, ...patch },
  });
  return { bridge, input, last, reply };
}

describe('V2 通用电路小信号分析', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('使用独立源和已记录的物理通道，回显单位、直流原值及半幅', () => {
    const { input } = setup();
    expect(smallSignalSources(input.frozenDocument).map(c => c.id)).toEqual(['Vin', 'Iin']);
    const state = { form: defaultSmallSignal, busy: false, result: undefined, error: '', change: vi.fn(), run: vi.fn(), cancel: vi.fn() };
    const report: CircuitCompileReport = { requestId: 'r', frozenRevision: 4, ok: true, planDigest: 'd', diagnostics: [],
      channels: [{ id: 'G1', side: 'right', unit: '1' }, { id: 'Y1', kind: 'control', side: 'right', unit: 'V' },
        { id: config.outputId, kind: 'voltage', side: 'right', unit: 'V' }] };
    const html = renderToStaticMarkup(<SmallSignalPanel input={input} report={report} state={state} />);
    expect(html).toContain('原值 12');
    expect(html).toContain('0.005');
    expect(html).toContain('V[&quot;out&quot;,&quot;0&quot;]');
    expect(html).not.toMatch(/value="(G1|Y1|PWM|meter)"/);
    report.channels = [];
    const empty = renderToStaticMarkup(<SmallSignalPanel input={input} report={report} state={state} />);
    expect(empty).toContain('接入示波器');
    expect(empty).toMatch(/data-testid="small-signal-run" disabled/);
  });

  it('允许显式零工作点，拒绝乱序、重复频点和无效周期', () => {
    const fields = { ...defaultSmallSignal, sourceId: 'Vin', outputId: config.outputId, frequencies: '100，300 1000' };
    expect(smallSignalConfig(fields)).toEqual(config);
    expect(smallSignalConfig({ ...fields, bias: '0' })).toEqual({ ...config, bias: 0 });
    for (const patch of [{ frequencies: '200 100' }, { frequencies: '1,1' }, { frequencies: '' }, { frequencies: '1 NaN' },
      { amplitude: '0' }, { bias: 'Infinity' }, { warmupCycles: '129' }, { measureCycles: '1' }, { samplesPerCycle: '15' }]) {
      expect(typeof smallSignalConfig({ ...fields, ...patch })).toBe('string');
    }
  });

  it('只发布当前请求、模型计划和频点一致的完整结果，取消后丢弃迟到回执', async () => {
    const { bridge, input, last, reply } = setup();
    const pending = bridge.sweepCircuit(input);
    const requestId = last().payload.requestId;
    expect(last()).toMatchObject({ type: 'circuit.sweep.v1', payload: input });
    expect(last().payload).not.toHaveProperty('sourcePath');
    bridge.cancelCircuitSweep();
    expect(last()).toMatchObject({ type: 'circuit.sweepCancel.v1', payload: { requestId } });
    await expect(pending).rejects.toThrow('取消');
    const next = bridge.sweepCircuit({ ...input, sourcePath: 'D:/abc.ddec' });
    expect(last().payload.sourcePath).toBe('D:/abc.ddec');
    reply({ requestId, error: '旧请求' });
    reply();
    await expect(next).resolves.toEqual(result);
    for (const patch of [{ frozenRevision: 9 }, { planDigest: 'x' }, { result: { ...result, planDigest: 'old' } },
      { result: { ...result, outputId: 'other' } }, { result: { ...result, points: result.points.slice(1) } },
      { result: { ...result, points: result.points.map(p => ({ ...p, gainDb: null })) } }]) {
      const retry = bridge.sweepCircuit(input);
      reply(patch);
      await expect(retry).rejects.toThrow('回执');
    }
    const failed = bridge.sweepCircuit(input);
    reply({ error: '计算量超限' });
    await expect(failed).rejects.toThrow('计算量超限');
  });

  it('重新预检同一修订时立即结束旧扫频等待', async () => {
    const { bridge, input } = setup();
    const sweep = bridge.sweepCircuit(input);
    const review = bridge.compileCircuit(input);
    await expect(sweep).rejects.toThrow('重新预检');
    bridge.cancelCircuitCompile();
    await expect(review).rejects.toThrow('取消');
  });

  it('无效点不贡献幅相或跨点连线，保留偏差与诊断', () => {
    const html = renderToStaticMarkup(<SmallSignalResponse result={result} />);
    expect(html).toContain('有效频点 2 / 3');
    expect(html).toContain('未通过线性区检验');
    expect(html).not.toContain('>999<');
    expect(html.match(/<circle/g)).toHaveLength(4);
    expect(html.match(/<line /g)).toHaveLength(6);
    const invalid = renderToStaticMarkup(<SmallSignalResponse result={{ ...result, points: [result.points[1]] }} />);
    expect(invalid).not.toContain('<svg');
  });
});
