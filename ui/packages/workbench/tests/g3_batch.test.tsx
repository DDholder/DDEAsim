import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { BatchCaseResult, BatchSummary } from '../src/bridge.js';
import { BatchPanel } from '../src/components/BatchPanel.js';

function row(caseId: string, status: BatchCaseResult['status'], extra: Partial<BatchCaseResult>): BatchCaseResult {
  return { caseId, status, parameters: {}, elapsedMs: 0, peakMemoryBytes: 0, outputBytes: 0, diagnostics: [], ...extra };
}

function panel(cases: BatchCaseResult[], extra: Partial<BatchSummary> = {}) {
  const batchSummary: BatchSummary = {
    sourceFormat: 'ddea.batch/1', elapsedMs: 10.375, medianElapsedMs: 0.375, p95ElapsedMs: 0.625,
    maxPeakMemoryBytes: 4194304, totalOutputBytes: 4096, cases,
    // 即使输入计数已过时，含取消、失败、未执行的批次也不可显示全部通过。
    totalCases: 1, completedCount: 1, failedCount: 0, cancelledCount: 0, notExecutedCount: 0, allPassed: true,
    ...extra,
  };
  return renderToStaticMarkup(
    <BatchPanel batchSummary={batchSummary} runMeta={null} onLoadBatch={vi.fn()} onRunBatch={vi.fn()}
      onCancelBatch={vi.fn()} onDrillDownCase={vi.fn()} onExportReport={vi.fn()} />,
  );
}

describe('平台批量报告', () => {
  it('按工况排序，区分两类器件记录和工程记录，保留原始精度与实测峰值', () => {
    const html = panel([
      row('window', 'completed', { resultFormat: 'ddea.l2/1', openLoop: true, attemptDir: 'a', runId: 'try-a',
        resultRunId: 'solve-a', dependsOn: ['buck', 'pulse'], elapsedMs: 0.125, peakMemoryBytes: 4194304 }),
      row('pulse', 'completed', { resultFormat: 'ddea.l2/1', openLoop: false, attemptDir: 'b', resultRunId: 'solve-b' }),
      row('buck', 'completed', { runDir: 'c/record' }),
    ]);
    expect(html).toContain('data-all-passed="true"');
    expect(html.indexOf('data-case-id="buck"')).toBeLessThan(html.indexOf('data-case-id="window"'));
    expect(html).toContain('data-testid="batch-source"');
    expect(html).toContain('data-testid="batch-dependencies">前置：buck、pulse');
    expect(html).toContain('data-testid="batch-drill-btn-window">打开开环短窗');
    expect(html).toContain('data-testid="batch-drill-btn-pulse">打开双脉冲');
    expect(html).toContain('data-testid="batch-drill-btn-buck">打开运行');
    for (const marker of ['开环重放（不向 L1 反馈）', '10.375 ms', '0.375 ms', '0.125 ms', '0.625 ms', '4.00 MiB', '未采集', 'try-a', 'solve-a']) {
      expect(html).toContain(marker);
    }
  });

  it('保留失败、取消和前置跳过原因，不提供失败记录的求解下钻', () => {
    const html = panel([
      row('failure', 'failed', { resultFormat: 'ddea.l2/1', attemptDir: 'd', reason: '测量失败 <路径>', outputUnavailable: true }),
      row('cancel', 'cancelled', { reason: '求解器取消' }),
      row('skip', 'not_executed', { reason: '前置失败', dependsOn: ['failure', 'cancel'] }),
    ], { maxPeakMemoryBytes: 0, outputUnavailable: true });
    expect(html).toContain('data-all-passed="false"');
    expect(html).toContain('data-status="not_executed"');
    expect(html).toContain('测量失败 &lt;路径&gt;');
    expect(html).toContain('求解器取消');
    expect(html).toContain('前置失败');
    expect(html).toContain('前置：failure、cancel');
    expect(html).not.toContain('打开双脉冲');
    expect(html).not.toContain('4.0 KiB');
  });

  it('兼容单前置字段，进度消息与加载失败均不显示全部通过', () => {
    const progress = panel([row('a', 'completed', { dependsOnCaseId: 'old' })], { sourceFormat: undefined, running: true });
    expect(progress).toContain('前置：old');
    expect(progress).toContain('data-all-passed="false"');
    expect(progress).not.toContain('data-testid="batch-source"');
    const failed = panel([], { diagnostics: [{ message: '工况 ID 重复' }] });
    expect(failed).toContain('data-testid="batch-diagnostic">工况 ID 重复');
    expect(failed).toContain('data-all-passed="false"');
  });
});
