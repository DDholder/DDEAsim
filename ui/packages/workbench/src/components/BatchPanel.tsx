import React, { useMemo, useState } from 'react';
import { formatSIValue, OPEN_LOOP_REPLAY_LABEL } from '@ddea/scope';
import type {
  BatchCaseResult,
  BatchCaseStatus,
  BatchSuiteSpec,
  BatchSummary,
  EnergyBreakdownData,
  RunLoadedMetadata,
  ThdResultData,
} from '../bridge.js';
import { normalizeBatchSummary } from '../workbenchState.js';
import { StudyTable } from './StudyDetails.js';

export interface BatchPanelProps {
  batchSummary: BatchSummary | null;
  runMeta: RunLoadedMetadata | null;
  reportExportStatus?: { ok: boolean; format?: string; outputPath?: string; message: string } | null;
  onLoadBatch: (path?: string) => void;
  onRunBatch: (spec: BatchSuiteSpec) => void;
  onCancelBatch: (batchId: string) => void;
  onDrillDownCase: (caseResult: BatchCaseResult) => void;
  onExportReport: (format: 'json' | 'markdown' | 'html') => void;
}

type StatusFilter = 'all' | BatchCaseStatus;

function isFiniteNum(v: unknown): v is number {
  return typeof v === 'number' && Number.isFinite(v);
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / (1024 ** 3)).toFixed(2)} GiB`;
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 ** 2)).toFixed(2)} MiB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${Math.round(bytes)} B`;
}

function formatPeak(bytes: number): string {
  return bytes > 0 ? formatBytes(bytes) : '未采集';
}

function drillLabel(c: BatchCaseResult): string {
  if (c.runDir) return '打开运行';
  if (c.status === 'completed' && c.resultFormat === 'ddea.l2/1' && c.attemptDir &&
      c.resultRunId && typeof c.openLoop === 'boolean') {
    return c.openLoop ? '打开开环短窗' : '打开双脉冲';
  }
  return c.l2Result ? '查看 L2' : `查看诊断 (${c.diagnostics.length})`;
}

function statusBadgeClass(status: BatchCaseStatus): string {
  switch (status) {
    case 'completed':
      return 'badge-complete';
    case 'failed':
      return 'badge-error';
    case 'cancelled':
    case 'not_executed':
      return 'badge-incomplete';
  }
}

function formatBatchStatus(status: BatchCaseStatus): string {
  switch (status) {
    case 'completed':
      return '已完成';
    case 'failed':
      return '失败';
    case 'cancelled':
      return '已取消';
    case 'not_executed':
      return '未执行';
  }
}

function extractThdEntries(metrics: RunLoadedMetadata['metrics'] | undefined): Array<[string, ThdResultData]> {
  if (!metrics?.thd) return [];
  const raw = metrics.thd as Record<string, unknown>;
  if (typeof raw.thdPercent === 'number') {
    return [['signal', raw as unknown as ThdResultData]];
  }
  return Object.entries(raw)
    .filter(([, val]) => val && typeof val === 'object' && 'thdPercent' in (val as object))
    .map(([k, val]) => [k, val as ThdResultData]);
}

function extractEnergyBreakdown(
  metrics: RunLoadedMetadata['metrics'] | undefined,
): EnergyBreakdownData | null {
  if (!metrics) return null;
  const candidate = metrics.energyBreakdown ?? metrics.energy;
  if (candidate && typeof candidate === 'object' && 'inputEnergyJ' in candidate) {
    return candidate;
  }
  return null;
}

export const BatchPanel: React.FC<BatchPanelProps> = ({
  batchSummary,
  runMeta,
  reportExportStatus,
  onLoadBatch,
  onRunBatch,
  onCancelBatch,
  onDrillDownCase,
  onExportReport,
}) => {
  const [statusFilter, setStatusFilter] = useState<StatusFilter>('all');
  const [manifestPath, setManifestPath] = useState<string>('');
  const [suiteJsonText, setSuiteJsonText] = useState<string>('');
  const [suiteError, setSuiteError] = useState<string | null>(null);

  const normalized = useMemo(
    () => (batchSummary ? normalizeBatchSummary(batchSummary) : null),
    [batchSummary],
  );
  const platformReport = normalized?.sourceFormat === 'ddea.batch/1';
  const passed = normalized?.allPassed && !normalized.running;

  const filteredCases = useMemo(() => {
    if (!normalized) return [];
    if (statusFilter === 'all') return normalized.cases;
    return normalized.cases.filter((c) => c.status === statusFilter);
  }, [normalized, statusFilter]);

  const thdEntries = useMemo(() => extractThdEntries(runMeta?.metrics), [runMeta?.metrics]);
  const energyBreakdown = useMemo(() => extractEnergyBreakdown(runMeta?.metrics), [runMeta?.metrics]);

  const handleRunCustomSuite = () => {
    if (!suiteJsonText.trim()) return;
    try {
      const parsed = JSON.parse(suiteJsonText) as BatchSuiteSpec;
      if (!parsed || !Array.isArray(parsed.cases)) {
        setSuiteError('套件 JSON 必须包含 "cases" 数组。');
        return;
      }
      if ('maxParallel' in parsed || parsed.cases.some((c) => !c?.projectPath || 'status' in c)) {
        setSuiteError('这里只运行离线分析套件。平台批次请先执行，再从上方加载 summary.json。');
        return;
      }
      setSuiteError(null);
      onRunBatch(parsed);
    } catch {
      setSuiteError('无法读取套件，请检查 JSON 格式。');
    }
  };

  return (
    <div className="a4-panel" data-testid="batch-panel">
      {/* Toolbar */}
      <div className="a4-toolbar">
        <div className="toolbar-group">
          <input
            type="text"
            className="a3-input a3-input-sm"
            style={{ width: 220 }}
            placeholder="批量摘要或离线套件路径（可选）"
            value={manifestPath}
            onChange={(e) => setManifestPath(e.target.value)}
            data-testid="batch-path-input"
          />
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => onLoadBatch(manifestPath.trim() || undefined)}
            data-testid="batch-load-btn"
          >
            加载批量结果…
          </button>
          {normalized?.running && normalized.batchId && (
            <button
              type="button"
              className="btn btn-danger"
              onClick={() => onCancelBatch(normalized.batchId!)}
              data-testid="batch-cancel-btn"
            >
              取消批量任务
            </button>
          )}
        </div>

        <div className="toolbar-group">
          <label className="tuning-ctl" style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <span>筛选</span>
            <select
              className="a3-input a3-input-sm"
              value={statusFilter}
              onChange={(e) => setStatusFilter(e.target.value as StatusFilter)}
              data-testid="batch-status-filter"
            >
              <option value="all">全部 ({normalized?.totalCases ?? 0})</option>
              <option value="completed">已完成 ({normalized?.completedCount ?? 0})</option>
              <option value="failed">失败 ({normalized?.failedCount ?? 0})</option>
              <option value="cancelled">已取消 ({normalized?.cancelledCount ?? 0})</option>
              <option value="not_executed">未执行 ({normalized?.notExecutedCount ?? 0})</option>
            </select>
          </label>
          <button
            type="button"
            className="btn"
            disabled={!normalized}
            onClick={() => onExportReport('json')}
            data-testid="batch-export-json-btn"
          >
            导出 JSON
          </button>
          <button
            type="button"
            className="btn"
            disabled={!normalized}
            onClick={() => onExportReport('markdown')}
            data-testid="batch-export-md-btn"
          >
            导出 MD
          </button>
          <button
            type="button"
            className="btn"
            disabled={!normalized}
            onClick={() => onExportReport('html')}
            data-testid="batch-export-html-btn"
          >
            导出 HTML
          </button>
        </div>
      </div>

      {/* Overall Pass / Incomplete Guard Banner (NEVER green if any case failed/cancelled/not_executed) */}
      {normalized && (
        <div
          className={passed ? 'preservation-banner' : 'incomplete-banner'}
          data-testid="batch-overall-banner"
          data-all-passed={passed ? 'true' : 'false'}
        >
          <div className="incomplete-banner-main">
            <span className="incomplete-banner-title">
              {passed
                ? `批量全部通过（${normalized.completedCount}/${normalized.totalCases} 已完成）`
                : '批量未完成 / 需关注'}
            </span>
            <span className="incomplete-banner-meta">
              已完成={normalized.completedCount} · 失败={normalized.failedCount} · 已取消=
              {normalized.cancelledCount} · 未执行={normalized.notExecutedCount}
              {normalized.running ? ' · 运行中' : ''}
            </span>
          </div>
          <span
            className={`badge ${passed ? 'badge-complete' : 'badge-error'}`}
          >
            {passed ? '全部通过' : '未全部通过'}
          </span>
        </div>
      )}

      {normalized?.diagnostics?.map((diag, index) => (
        <div className="error-banner" key={index} data-testid="batch-diagnostic">
          {diag.message}
        </div>
      ))}

      {platformReport && (
        <div className="empty-hint" data-testid="batch-source">
          平台批量结果 · 耗时分位数统计已完成和失败工况，峰值为已采集的单个工作进程最大值，不含宿主。
        </div>
      )}

      {reportExportStatus && (
        <div className={reportExportStatus.ok ? 'preservation-banner' : 'error-banner'}>
          {reportExportStatus.message}
        </div>
      )}

      {/* Resource Stats Summary */}
      {normalized && (
        <div className="a4-metrics-grid" data-testid="batch-resource-stats">
          {isFiniteNum(normalized.elapsedMs) && (
            <div className="a3-card">
              <div className="panel-title">整批耗时</div>
              <code>{normalized.elapsedMs} ms</code>
            </div>
          )}
          <div className="a3-card">
            <div className="panel-title">中位耗时</div>
            <code>
              {normalized.completedCount + normalized.failedCount > 0 && isFiniteNum(normalized.medianElapsedMs)
                ? `${normalized.medianElapsedMs} ms`
                : '—'}
            </code>
          </div>
          <div className="a3-card">
            <div className="panel-title">P95 耗时</div>
            <code>
              {normalized.completedCount + normalized.failedCount > 0 && isFiniteNum(normalized.p95ElapsedMs)
                ? `${normalized.p95ElapsedMs} ms`
                : '—'}
            </code>
          </div>
          <div className="a3-card">
            <div className="panel-title">最大峰值内存</div>
            <code>{formatPeak(normalized.maxPeakMemoryBytes)}</code>
          </div>
          <div className="a3-card">
            <div className="panel-title">总磁盘输出</div>
            <code>{normalized.outputUnavailable ? '未采集' : formatBytes(normalized.totalOutputBytes)}</code>
          </div>
        </div>
      )}

      {/* Case Table (strictly sorted by caseId) */}
      <StudyTable cases={filteredCases} onDrill={onDrillDownCase} />
      <div className="a4-section">
        <div className="panel-title">
          批量用例（按 <code>caseId</code> 排序）
        </div>
        {!normalized ? (
          <div className="empty-hint">
            请加载平台批量结果 summary.json 或已有批量摘要，也可在下方运行离线分析套件。
          </div>
        ) : (
          <table className="data-table" data-testid="batch-cases-table">
            <thead>
              <tr>
                <th>用例 ID (caseId)</th>
                <th>状态</th>
                <th>参数</th>
                <th>关键指标</th>
                <th>耗时</th>
                <th>峰值内存</th>
                <th>输出大小</th>
                <th>下钻</th>
              </tr>
            </thead>
            <tbody>
              {filteredCases.map((c) => (
                <tr key={c.caseId} data-case-id={c.caseId} data-status={c.status}>
                  <td>
                    <code>{c.caseId}</code>
                    {c.study && <div className="empty-hint">专项 {c.study.kind === 'pfc' ? 'PFC' : 'LLC'} · {c.study.caseId}</div>}
                    {c.seed !== undefined && (
                      <div className="empty-hint">种子={c.seed}</div>
                    )}
                    {c.runId && <div className="empty-hint">调度尝试：{c.runId}</div>}
                    {c.resultRunId && <div className="empty-hint">求解记录：{c.resultRunId}</div>}
                  </td>
                  <td>
                    <span className={`badge ${statusBadgeClass(c.status)}`}>
                      {formatBatchStatus(c.status)}
                    </span>
                    {c.openLoop && <div className="empty-hint">{OPEN_LOOP_REPLAY_LABEL}</div>}
                    {(c.reason || c.notExecutedReason || c.diagnostics[0]?.message) && (
                      <div className="empty-hint" data-testid="batch-case-detail">
                        {c.reason ? `平台记录：${c.reason}` : c.notExecutedReason || c.diagnostics[0]?.message}
                      </div>
                    )}
                    {(c.dependsOn?.length || c.dependsOnCaseId) && (
                      <div className="empty-hint" data-testid="batch-dependencies">
                        前置：{c.dependsOn?.join('、') || c.dependsOnCaseId}
                      </div>
                    )}
                  </td>
                  <td className="reg-cell">
                    {Object.keys(c.parameters ?? {}).length > 0
                      ? Object.entries(c.parameters)
                          .map(([k, v]) => `${k}=${v}`)
                          .join(', ')
                      : '—'}
                  </td>
                  <td>
                    {c.metrics
                      ? [
                          isFiniteNum(c.metrics.voutMean)
                            ? `Vout=${c.metrics.voutMean.toFixed(3)}V`
                            : null,
                          isFiniteNum(c.metrics.thdPercent)
                            ? `THD=${c.metrics.thdPercent.toFixed(2)}%`
                            : null,
                          isFiniteNum(c.metrics.efficiency)
                            ? `η=${(c.metrics.efficiency * 100).toFixed(2)}%`
                            : null,
                          isFiniteNum(c.metrics.vdsPeakV)
                            ? `VdsPk=${c.metrics.vdsPeakV.toFixed(1)}V`
                            : null,
                        ]
                          .filter(Boolean)
                          .join(' · ') || '—'
                      : '—'}
                  </td>
                  <td>{isFiniteNum(c.elapsedMs) ? `${c.elapsedMs} ms` : '—'}</td>
                  <td>{formatPeak(c.peakMemoryBytes)}</td>
                  <td>{c.outputUnavailable ? '未采集' : formatBytes(c.outputBytes)}</td>
                  <td>
                    <button
                      type="button"
                      className="btn btn-xs btn-primary"
                      onClick={() => onDrillDownCase(c)}
                      data-testid={`batch-drill-btn-${c.caseId}`}
                    >
                      {drillLabel(c)}
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      {/* Custom BatchSuiteSpec Runner */}
      <details className="a3-card">
        <summary className="panel-title" style={{ cursor: 'pointer' }}>
          运行自定义离线分析套件 JSON（只分析已有记录和波形，工程仅做转换检查）
        </summary>
        <div className="inline-add-col">
          <textarea
            className="cblock-header-textarea"
            style={{ minHeight: 84 }}
            placeholder='{"batchId":"v10_pfc","maxConcurrency":2,"cases":[{"caseId":"case_01","projectPath":"..."}]}'
            value={suiteJsonText}
            onChange={(e) => setSuiteJsonText(e.target.value)}
            data-testid="batch-suite-textarea"
          />
          {suiteError && <div className="error-banner">{suiteError}</div>}
          <div className="toolbar-group">
            <button
              type="button"
              className="btn btn-primary"
              disabled={!suiteJsonText.trim()}
              onClick={handleRunCustomSuite}
              data-testid="batch-run-btn"
            >
              启动批量套件
            </button>
          </div>
        </div>
      </details>

      {/* THD & Energy Breakdown Viewer Panel */}
      <div className="a4-section" data-testid="thd-energy-panel">
        <div className="panel-title">THD 与能量分解视图</div>
        {thdEntries.length === 0 && !energyBreakdown ? (
          <div className="empty-hint">
            请加载或下钻至包含 <code>compute_thd</code> 或{' '}
            <code>compute_energy_breakdown</code> 指标的运行记录，以查看谐波频谱与分段能量平衡。
          </div>
        ) : (
          <div className="a4-two-col">
            {thdEntries.map(([sigId, thd]) => {
              const harmonics = Object.entries(thd.harmonicRms ?? {}).sort(
                (a, b) => Number(a[0]) - Number(b[0]),
              );
              return (
                <div key={sigId} className="a3-card" data-testid={`thd-card-${sigId}`}>
                  <div className="panel-title">
                    THD 谐波分析 · {sigId}（
                    {isFiniteNum(thd.thdPercent) ? `${thd.thdPercent.toFixed(3)}%` : '—'}）
                  </div>
                  <div className="a4-metrics-grid">
                    <div className="inspector-kv">
                      <span>基波</span>
                      <code>
                        {isFiniteNum(thd.fundamentalHz) ? `${thd.fundamentalHz.toFixed(2)} Hz` : '—'}{' '}
                        · {isFiniteNum(thd.fundamentalRms) ? `${thd.fundamentalRms.toFixed(4)} RMS` : '—'}
                      </code>
                    </div>
                    <div className="inspector-kv">
                      <span>直流偏置</span>
                      <code>{isFiniteNum(thd.dcOffset) ? thd.dcOffset.toFixed(5) : '—'}</code>
                    </div>
                    <div className="inspector-kv">
                      <span>窗口 / 周期数</span>
                      <code>
                        [{isFiniteNum(thd.windowStart) ? formatSIValue(thd.windowStart, 's') : '—'},{' '}
                        {isFiniteNum(thd.windowEnd) ? formatSIValue(thd.windowEnd, 's') : '—'}] ·{' '}
                        {thd.cycleCount ?? '—'} 周期
                      </code>
                    </div>
                    <div className="inspector-kv">
                      <span>重采样策略 / 采样率</span>
                      <code>
                        {thd.antialiasStrategy || '—'} ·{' '}
                        {isFiniteNum(thd.resampleRateHz)
                          ? `${(thd.resampleRateHz / 1e3).toFixed(1)} kHz`
                          : '—'}
                      </code>
                    </div>
                  </div>
                  {harmonics.length > 0 && (
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>谐波阶次</th>
                          <th>RMS</th>
                          <th>占基波比例</th>
                        </tr>
                      </thead>
                      <tbody>
                        {harmonics.slice(0, 12).map(([order, rms]) => (
                          <tr key={order}>
                            <td>H{order}</td>
                            <td>{isFiniteNum(rms) ? rms.toPrecision(4) : '—'}</td>
                            <td>
                              {isFiniteNum(rms) && isFiniteNum(thd.fundamentalRms) && thd.fundamentalRms > 0
                                ? `${((rms / thd.fundamentalRms) * 100).toFixed(2)}%`
                                : '—'}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  )}
                </div>
              );
            })}

            {energyBreakdown && (
              <div className="a3-card" data-testid="energy-breakdown-card">
                <div className="panel-title">
                  分段能量平衡（η ={' '}
                  {isFiniteNum(energyBreakdown.efficiency)
                    ? `${(energyBreakdown.efficiency * 100).toFixed(2)}%`
                    : '—'}
                  ）
                </div>
                <table className="data-table">
                  <tbody>
                    <tr>
                      <td>输入能量 (Pin)</td>
                      <td>{formatSIValue(energyBreakdown.inputEnergyJ, 'J')}</td>
                    </tr>
                    <tr>
                      <td>输出能量 (Pout)</td>
                      <td>{formatSIValue(energyBreakdown.outputEnergyJ, 'J')}</td>
                    </tr>
                    <tr>
                      <td>显式损耗能量</td>
                      <td>{formatSIValue(energyBreakdown.explicitLossEnergyJ, 'J')}</td>
                    </tr>
                    <tr>
                      <td>储能变化（初值 → 末值）</td>
                      <td>
                        {formatSIValue(energyBreakdown.storedEnergyStartJ, 'J')} →{' '}
                        {formatSIValue(energyBreakdown.storedEnergyEndJ, 'J')} (Δ=
                        {formatSIValue(energyBreakdown.deltaStoredEnergyJ, 'J')})
                      </td>
                    </tr>
                    <tr>
                      <td>能量平衡残差</td>
                      <td>
                        <code>{formatSIValue(energyBreakdown.balanceResidualJ, 'J')}</code>
                      </td>
                    </tr>
                    <tr>
                      <td>统计窗口</td>
                      <td>
                        [{formatSIValue(energyBreakdown.windowStart, 's')},{' '}
                        {formatSIValue(energyBreakdown.windowEnd, 's')}]
                      </td>
                    </tr>
                  </tbody>
                </table>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
