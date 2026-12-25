import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { OPEN_LOOP_REPLAY_LABEL } from '@ddea/scope';
import { WorkbenchBridge, type L2ShortWindowResult } from '../src/bridge.js';
import { ModelL2Panel } from '../src/components/ModelL2Panel.js';
import { createDemoCircuitDocument } from '../src/workbenchState.js';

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
