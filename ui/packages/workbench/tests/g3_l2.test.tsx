import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { OPEN_LOOP_REPLAY_LABEL } from '@ddea/scope';
import { WorkbenchBridge, type L2ShortWindowResult } from '../src/bridge.js';
import { DeviceControls } from '../src/components/DeviceControls.js';
import { DeviceResult, ModelL2Panel } from '../src/components/ModelL2Panel.js';
import { defaultDevice } from '../src/simulation.js';
import { createDemoCircuitDocument } from './exampleDocuments.js';

function receive(overrides: Record<string, unknown> = {}): L2ShortWindowResult {
  const onL2Result = vi.fn();
  const bridge = new WorkbenchBridge({
    onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(),
    onExportError: vi.fn(), onL2Result,
  });
  bridge.dispatchIncoming({
    protocolVersion: '1.0', id: 'p4', type: 'l2.result',
    payload: {
      kind: 'shortWindow', source: 'p4', status: 'completed', runId: 'id-1',
      convergenceStatus: 'converged', windowStart: 0.01, windowEnd: 0.01001, preRunS: 2e-6,
      metrics: { vdsPeakV: 32.34, dvDtVPerNs: 13.103, eOnJ: null, eOffJ: null },
      evidence: {
        ok: true, status: 'completed', solver: 'ngspice-46', samples: 2,
        replay: { source: { runId: 'buck-1', digest: '摘要' }, gates: [] },
        initialization: { currentErrorA: 0.0005, voltageErrorV: 0.00001 }, metrics: { windows: [] },
      },
      dataset: { signals: [{ descriptor: { id: 'vdsV', unit: 'V' },
        samples: [{ time: 0.01, value: 32.34 }, { time: 0.01001, value: 2 }] }] },
      ...overrides,
    },
  });
  return onL2Result.mock.calls[0][0];
}

function render(result: L2ShortWindowResult, activeRunId?: string) {
  return renderToStaticMarkup(<ModelL2Panel
    document={createDemoCircuitDocument()} modelDiff={null} availableGateSignals={[]} activeRunId={activeRunId}
    doublePulseResult={result.kind === 'dpt' ? result : null} selectedWindow={null}
    shortWindowPreview={null} l2Result={result.kind === 'shortWindow' ? result : null}
    onPreviewDiff={vi.fn()} onLoadDoublePulse={vi.fn()} onPreviewShortWindow={vi.fn()}
    onRunShortWindow={vi.fn()} onSelectComponent={vi.fn()} onShowL2InScope={vi.fn()}
  />);
}

describe('P4 器件记录接入', () => {
  it('V2 真实记录保留 L1 标识、实际提交窗口和永久开环标签', () => {
    const base = receive();
    const result = receive({ requestId: 'test', evidence: { ...base.evidence, replay: {
      source: { engine: 'circuit-l1/1', runId: 'v2-run-1', digest: 'digest', switchId: 'Q1', loadId: 'R1', loadOhm: 24 },
      originCommit: 1, startCommit: 11, endCommit: 101, gates: [{}],
    } } });
    const html = renderToStaticMarkup(<DeviceResult result={result} full={false} expand={vi.fn()} />);
    for (const term of [OPEN_LOOP_REPLAY_LABEL, 'l2-v2-source', 'v2-run-1', '开关 Q1', '第 11 至 101 次提交']) {
      expect(html).toContain(term);
    }
  });
  it('电气短窗只列出已记录的器件状态，选择前不能重放', () => {
    const document = createDemoCircuitDocument();
    document.experiment = { ...document.experiment, wiringVersion: 2 };
    document.components = [{ id: 'Q1', type: 'IGBT', gate: 'g' }, { id: 'P', type: 'PWM' }];
    const html = renderToStaticMarkup(<ModelL2Panel
      document={document} modelDiff={null} availableGateSignals={['G["P"]', 'G["Q1"]']}
      doublePulseResult={null} selectedWindow={null} shortWindowPreview={null} l2Result={null}
      onPreviewDiff={vi.fn()} onLoadDoublePulse={vi.fn()} onPreviewShortWindow={vi.fn()}
      onRunShortWindow={vi.fn()} onSelectComponent={vi.fn()}
    />);
    expect(html).toContain('G[&quot;Q1&quot;]');
    expect(html).not.toContain('G[&quot;P&quot;]');
    expect(html).toMatch(/<button[^>]+disabled=""[^>]*data-testid="l2-run-window-btn"/);
  });
  it('默认卡提示另配原厂文件，自选卡不预判型号', () => {
    const controls = (cardPath: string) => renderToStaticMarkup(<DeviceControls
      settings={{ ...defaultDevice, cardPath }} onChange={vi.fn()} busy={false} selection={null}
    />);
    const html = controls('');
    for (const text of ['TI CSD18543Q3A', 'SLPM286', 'configure_ti.ps1', '未经实物校准', 'DemoNMOS 演示模型']) {
      expect(html).toContain(text);
    }
    expect(controls('D:/演示卡.json')).not.toContain('SLPM286');
  });

  it.each(['shortWindow', 'dpt'])('%s 取开关节点对地采样的峰谷值，保留第 6 或第 4 轨', kind => {
    const base = receive();
    const ids = kind === 'dpt' ? ['vdsV', 'idsA', 'vgsV'] : ['vdsV', 'idsA', 'vgsV', 'iLA', 'voutV'];
    const signals = [...ids, 'vswV'].map(id => ({
      descriptor: { id, name: id === 'vswV' ? 'Vsw' : id, unit: id.endsWith('V') ? 'V' : 'A' },
      samples: (id === 'vswV' ? [0, -1.234, 26.345, 24] : [0, 32.34, 2, 0])
        .map((value, i) => ({ time: 0.01 + i * 1e-6, value })),
    }));
    const result = receive({ kind, openLoopReplay: kind !== 'dpt', dataset: { signals }, evidence: {
      ...base.evidence, samples: 4, replay: kind === 'dpt' ? undefined : base.evidence?.replay,
      model: { subcircuit: 'CSD18543Q3A', origin: 'TI SLPM286', sha256: '摘要' },
    } });
    expect(result.dataset.signals[ids.length].descriptor).toMatchObject({ id: 'vswV', name: 'Vsw', unit: 'V' });
    const direct = renderToStaticMarkup(<DeviceResult result={result} full={false} expand={vi.fn()} />);
    expect(direct).toContain(`data-track-count="${ids.length + 1}"`);
    if (kind === 'shortWindow') expect(direct).toContain('min-height:480px');
    for (const html of [direct, render(result)]) {
      for (const text of ['CSD18543Q3A', 'TI SLPM286', 'ngspice 兼容转换', '未经实物校准', '开关节点对地电压',
        'Vsw 峰值', '26.345 V', 'Vsw 谷值', '-1.234 V', 'Vds 峰值', '32.34 V']) {
        expect(html).toContain(text);
      }
      expect(html).not.toContain('演示模型');
    }
  });

  it('旧演示卡缺少 Vsw 不用 Vds 替代，型号或来源单独匹配都不宣称原厂转换', () => {
    const { evidence } = receive();
    const source = (subcircuit: string, origin?: string) => render(receive({
      evidence: { ...evidence, model: { subcircuit, origin, sha256: '摘要' } },
    }));
    const demo = source('DemoNMOS');
    expect(demo).toContain('DemoNMOS · 演示模型');
    expect(demo).toContain('未经实物校准');
    expect(demo).toContain('Vds 峰值');
    expect(demo).not.toContain('Vsw');
    for (const html of [demo, source('CSD18543Q3A'), source('其他型号', 'TI SLPM286')]) {
      expect(html).not.toContain('原厂模型');
    }
  });

  it('两个已有入口透传记录路径及工况标识，空路径不隐式改成样例请求', () => {
    const postMessage = vi.fn();
    vi.stubGlobal('window', { chrome: { webview: { postMessage, addEventListener: vi.fn() } } });
    try {
      const bridge = new WorkbenchBridge({
        onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError: vi.fn(),
      });
      const params = { recordPath: 'D:/记录/工况', expectedRunId: 'id-1' };
      bridge.loadDoublePulse(params);
      bridge.runShortWindow(params);
      bridge.loadDoublePulse({ recordPath: '' });
      expect(postMessage.mock.calls[0][0]).toMatchObject({ type: 'l2.loadDoublePulse', payload: params });
      expect(postMessage.mock.calls[1][0]).toMatchObject({ type: 'l2.runShortWindow', payload: params });
      expect(postMessage.mock.calls[2][0].payload.recordPath).toBe('');
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('保留 L1 时标、真实来源、初态、永久标签及未测能量', () => {
    const result = receive();
    expect(result.dataset.signals[0].samples[0].time).toBe(0.01);
    expect(result.metrics?.eOnJ).toBeNull();
    const html = render(result);
    for (const id of ['l2-record-path', 'l2-import-dpt-btn', 'l2-import-window-btn', 'l2-replay-source', 'l2-replay-scope-btn']) {
      expect(html).toContain(`data-testid="${id}"`);
    }
    expect(html).not.toContain('l2-overlay-scope-btn');
    expect(render(result, 'buck-2')).not.toContain('l2-overlay-scope-btn');
    expect(render(result, 'buck-1')).toContain('l2-overlay-scope-btn');
    for (const text of ['P4 真实求解记录', 'ngspice-46', '未经实物校准', 'buck-1', '初态误差', '13.103 V/ns', OPEN_LOOP_REPLAY_LABEL]) {
      expect(html).toContain(text);
    }
  });

  it('双脉冲不冒充短窗，样例和近似波形不冒充求解', () => {
    const pulse = receive({ kind: 'dpt', openLoopReplay: false });
    expect(pulse.openLoopReplay).toBe(false);
    expect(render(pulse)).toContain('data-testid="l2-dpt-source" data-source="p4"');
    expect(render(pulse)).toContain('l2-dpt-scope-btn');
    expect(render(pulse, 'buck-1')).not.toContain('l2-overlay-scope-btn');
    for (const source of ['sample', 'approximation']) {
      const html = render(receive({ source, convergenceStatus: 'notRun' }));
      expect(html).toContain('非 P4 求解记录');
      expect(html).not.toContain('已收敛');
    }
  });

  it('失败、取消或终态冲突均隐藏残留指标和叠加按钮', () => {
    for (const result of [receive({ status: 'failed' }), receive({ status: 'cancelled' }),
      receive({ evidence: { ok: false, status: 'completed' } }), receive({ evidence: { ok: true, status: 'failed' } })]) {
      const html = render(result);
      expect(html).toContain(OPEN_LOOP_REPLAY_LABEL);
      expect(html).toContain('未采用样例');
      expect(html).not.toContain('l2-overlay-scope-btn');
      expect(html).not.toContain('l2-replay-scope-btn');
      expect(html).not.toContain('l2-replay-metrics');
    }
  });
});
