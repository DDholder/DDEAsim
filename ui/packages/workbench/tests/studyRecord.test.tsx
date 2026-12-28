import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { WorkbenchBridge, type BatchCaseResult, type StudyRecord } from '../src/bridge.js';
import { StudyPath, StudyTable, studyIdentity, studyValues } from '../src/components/StudyDetails.js';

const pfc: StudyRecord = {
  kind: 'pfc', caseId: 'warm-160', snapshotSha256: 'frozen', framesSha256: 'frames',
  summary: { design: { start: 'warm', load_ohm: 160 }, mean_bus_v: 399.9991,
    peak_abs_current_a: 7.5, thd: { ratio: 0.0680465 }, voltage_limited_periods: 0, current_limited_periods: 1,
    energy: { input_j: 203, output_j: 199, loss_j: 4, stored_delta_j: 0, imbalance_j: 1e-10 },
    warmup_ns: 25000000, blocked_periods: 0, locked_periods: 10000 },
};
const llc: StudyRecord = {
  kind: 'llc', caseId: 'critical', summary: { requested_hz: 120000, actual_hz: 119999.04000767, load_ohm: 10,
    dead_time_ns: 142, fine: { gain: 1.002197, phase_deg: 0.298068, high: { verdict: 'Critical', margin_ns: 0 },
      low: { verdict: 'Failed', margin_ns: -5 } } },
};
const row = (study: StudyRecord, caseId: string): BatchCaseResult => ({
  caseId, study, runId: 'attempt', resultRunId: 'solve', resultFormat: 'ddea.study-record/1', simulated: true, runDir: 'study',
  status: 'completed', parameters: {}, elapsedMs: 1, peakMemoryBytes: 0, outputBytes: 1, diagnostics: [],
});

describe('专项记录的批次与单案查看', () => {
  it('保留 PFC 母线精度、THD 比值、峰值、限幅和预热时间，无效窗展示原因', () => {
    expect(studyValues(pfc)).toMatchObject({ 母线均值: '399.9991 V', THD: '6.80465 %', 电流峰值: '7.5 A', 预热: '25 ms',
      电压环限幅: '0 拍', 电流环限幅: '1 拍', 输入能量: '203 J', 能量残差: '1.000e-10 J' });
    expect(studyValues({ ...pfc, summary: { ...pfc.summary, blocked_periods: 6, thd: null, thd_reason: '故障窗口' } }))
      .toMatchObject({ THD: '故障窗口', 封波: '6 拍' });
    expect(studyValues({ ...pfc, summary: {} }).THD).toBe('无有效窗口');
  });

  it('请求频率与实际频率分列，两侧的 ZVS 结果分别展示，不混入失败工况', () => {
    const cases = [row(llc, 'zvs'), row(pfc, 'warm'), { ...row(pfc, 'cancel'), status: 'cancelled' as const }];
    const html = renderToStaticMarkup(<StudyTable cases={cases} onDrill={vi.fn()} />);
    for (const item of ['120000 Hz', '119999.04 Hz', '临界', '失效', '-5 ns', 'study-open-zvs', 'study-open-warm', '399.9991 V']) {
      expect(html).toContain(item);
    }
    expect(html).not.toContain('study-open-cancel');
    expect(renderToStaticMarkup(<StudyPath onOpen={vi.fn()} />)).toContain('只读打开记录');
  });

  it('下钻使用求解 ID 和原案摘要标识，直接打开维持旧协议', () => {
    const postMessage = vi.fn();
    vi.stubGlobal('window', { chrome: { webview: { postMessage } } });
    try {
      const bridge = new WorkbenchBridge({ onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError: vi.fn() });
      bridge.loadRunPath('study', studyIdentity(row(pfc, 'attempt-name')));
      bridge.loadRunPath('single');
      expect(postMessage.mock.calls[0][0]).toMatchObject({ type: 'run.loadPath', payload: { path: 'study', study: {
        caseId: 'warm-160', kind: 'pfc', runId: 'solve', framesSha256: 'frames', snapshotSha256: 'frozen',
      } } });
      expect(postMessage.mock.calls[0][0].payload.study).not.toHaveProperty('summary');
      expect(postMessage.mock.calls[1][0].payload).toEqual({ path: 'single' });
    } finally { vi.unstubAllGlobals(); }
  });
});
