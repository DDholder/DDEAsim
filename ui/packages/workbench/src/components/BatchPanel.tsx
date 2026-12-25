import React, { useMemo, useState } from 'react';
import { formatSIValue } from '@ddea/scope';
import type {
  BatchCaseResult,
  BatchCaseStatus,
  BatchSuiteSpec,
  BatchSummary,
  EnergyBreakdownData,
  RunLoadedMetadata,
  ThdResultData,
} from '../bridge.js';
import { normalizeBatchSummary, sortBatchCasesByCaseId } from '../workbenchState.js';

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

  const filteredCases = useMemo(() => {
    if (!normalized) return [];
    const sorted = sortBatchCasesByCaseId(normalized.cases);
    if (statusFilter === 'all') return sorted;
    return sorted.filter((c) => c.status === statusFilter);
  }, [normalized, statusFilter]);

  const thdEntries = useMemo(() => extractThdEntries(runMeta?.metrics), [runMeta?.metrics]);
  const energyBreakdown = useMemo(() => extractEnergyBreakdown(runMeta?.metrics), [runMeta?.metrics]);

  const handleRunCustomSuite = () => {
    if (!suiteJsonText.trim()) return;
    try {
      const parsed = JSON.parse(suiteJsonText) as BatchSuiteSpec;
      if (!parsed || !Array.isArray(parsed.cases)) {
        setSuiteError('Suite JSON must contain a "cases" array.');
        return;
      }
      setSuiteError(null);
      onRunBatch(parsed);
    } catch (err) {
      setSuiteError(err instanceof Error ? err.message : String(err));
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
            placeholder="Batch manifest/summary path (optional)"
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
            Load Batch…
          </button>
          {normalized?.running && normalized.batchId && (
            <button
              type="button"
              className="btn btn-danger"
              onClick={() => onCancelBatch(normalized.batchId!)}
              data-testid="batch-cancel-btn"
            >
              Cancel Batch
            </button>
          )}
        </div>

        <div className="toolbar-group">
          <label className="tuning-ctl" style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <span>Filter</span>
            <select
              className="a3-input a3-input-sm"
              value={statusFilter}
              onChange={(e) => setStatusFilter(e.target.value as StatusFilter)}
              data-testid="batch-status-filter"
            >
              <option value="all">All ({normalized?.totalCases ?? 0})</option>
              <option value="completed">Completed ({normalized?.completedCount ?? 0})</option>
              <option value="failed">Failed ({normalized?.failedCount ?? 0})</option>
              <option value="cancelled">Cancelled ({normalized?.cancelledCount ?? 0})</option>
              <option value="not_executed">Not Executed ({normalized?.notExecutedCount ?? 0})</option>
            </select>
          </label>
          <button
            type="button"
            className="btn"
            disabled={!normalized}
            onClick={() => onExportReport('json')}
            data-testid="batch-export-json-btn"
          >
            Export JSON
          </button>
          <button
            type="button"
            className="btn"
            disabled={!normalized}
            onClick={() => onExportReport('markdown')}
            data-testid="batch-export-md-btn"
          >
            Export MD
          </button>
          <button
            type="button"
            className="btn"
            disabled={!normalized}
            onClick={() => onExportReport('html')}
            data-testid="batch-export-html-btn"
          >
            Export HTML
          </button>
        </div>
      </div>

      {/* Overall Pass / Incomplete Guard Banner (NEVER green if any case failed/cancelled/not_executed) */}
      {normalized && (
        <div
          className={normalized.allPassed ? 'preservation-banner' : 'incomplete-banner'}
          data-testid="batch-overall-banner"
          data-all-passed={normalized.allPassed ? 'true' : 'false'}
        >
          <div className="incomplete-banner-main">
            <span className="incomplete-banner-title">
              {normalized.allPassed
                ? `BATCH PASSED (${normalized.completedCount}/${normalized.totalCases} completed)`
                : `BATCH INCOMPLETE / ATTENTION REQUIRED`}
            </span>
            <span className="incomplete-banner-meta">
              completed={normalized.completedCount} · failed={normalized.failedCount} · cancelled=
              {normalized.cancelledCount} · not_executed={normalized.notExecutedCount}
              {normalized.running ? ' · RUNNING' : ''}
            </span>
          </div>
          <span
            className={`badge ${normalized.allPassed ? 'badge-complete' : 'badge-error'}`}
          >
            {normalized.allPassed ? 'ALL PASSED' : 'NOT ALL PASSED'}
          </span>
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
          <div className="a3-card">
            <div className="panel-title">Median Elapsed</div>
            <code>
              {isFiniteNum(normalized.medianElapsedMs)
                ? `${normalized.medianElapsedMs.toFixed(1)} ms`
                : '—'}
            </code>
          </div>
          <div className="a3-card">
            <div className="panel-title">P95 Elapsed</div>
            <code>
              {isFiniteNum(normalized.p95ElapsedMs)
                ? `${normalized.p95ElapsedMs.toFixed(1)} ms`
                : '—'}
            </code>
          </div>
          <div className="a3-card">
            <div className="panel-title">Max Peak Memory</div>
            <code>{formatBytes(normalized.maxPeakMemoryBytes)}</code>
          </div>
          <div className="a3-card">
            <div className="panel-title">Total Disk Output</div>
            <code>{formatBytes(normalized.totalOutputBytes)}</code>
          </div>
        </div>
      )}

      {/* Case Table (strictly sorted by caseId) */}
      <div className="a4-section">
        <div className="panel-title">
          Batch Cases (Sorted by <code>caseId</code>)
        </div>
        {!normalized ? (
          <div className="empty-hint">
            Load a batch summary/suite manifest or submit a BatchSuiteSpec JSON below to run
            asynchronous sweep cases.
          </div>
        ) : (
          <table className="data-table" data-testid="batch-cases-table">
            <thead>
              <tr>
                <th>caseId</th>
                <th>Status</th>
                <th>Parameters</th>
                <th>Key Metrics</th>
                <th>Elapsed</th>
                <th>Peak Mem</th>
                <th>Output</th>
                <th>Drill-Down</th>
              </tr>
            </thead>
            <tbody>
              {filteredCases.map((c) => (
                <tr key={c.caseId} data-case-id={c.caseId}>
                  <td>
                    <code>{c.caseId}</code>
                    {c.seed !== undefined && (
                      <div className="empty-hint">seed={c.seed}</div>
                    )}
                  </td>
                  <td>
                    <span className={`badge ${statusBadgeClass(c.status)}`}>{c.status}</span>
                    {c.notExecutedReason && (
                      <div className="empty-hint">{c.notExecutedReason}</div>
                    )}
                    {c.dependsOnCaseId && (
                      <div className="empty-hint">dep: {c.dependsOnCaseId}</div>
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
                  <td>{formatBytes(c.peakMemoryBytes)}</td>
                  <td>{formatBytes(c.outputBytes)}</td>
                  <td>
                    <button
                      type="button"
                      className="btn btn-xs btn-primary"
                      onClick={() => onDrillDownCase(c)}
                      data-testid={`batch-drill-btn-${c.caseId}`}
                    >
                      {c.runDir
                        ? 'Open Run'
                        : c.l2Result
                          ? 'Inspect L2'
                          : `Diagnostics (${c.diagnostics.length})`}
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
          Run Batch Suite JSON (Async Worker Pool)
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
              Run Batch Suite
            </button>
          </div>
        </div>
      </details>

      {/* THD & Energy Breakdown Viewer Panel */}
      <div className="a4-section" data-testid="thd-energy-panel">
        <div className="panel-title">THD &amp; Energy Breakdown Viewer</div>
        {thdEntries.length === 0 && !energyBreakdown ? (
          <div className="empty-hint">
            Load or drill down into a run containing <code>compute_thd</code> or{' '}
            <code>compute_energy_breakdown</code> metrics to inspect harmonic spectrum and piecewise
            energy balance.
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
                    THD Analysis · {sigId} (
                    {isFiniteNum(thd.thdPercent) ? `${thd.thdPercent.toFixed(3)}%` : '—'})
                  </div>
                  <div className="a4-metrics-grid">
                    <div className="inspector-kv">
                      <span>Fundamental</span>
                      <code>
                        {isFiniteNum(thd.fundamentalHz) ? `${thd.fundamentalHz.toFixed(2)} Hz` : '—'}{' '}
                        · {isFiniteNum(thd.fundamentalRms) ? `${thd.fundamentalRms.toFixed(4)} RMS` : '—'}
                      </code>
                    </div>
                    <div className="inspector-kv">
                      <span>DC Offset</span>
                      <code>{isFiniteNum(thd.dcOffset) ? thd.dcOffset.toFixed(5) : '—'}</code>
                    </div>
                    <div className="inspector-kv">
                      <span>Window / Cycles</span>
                      <code>
                        [{isFiniteNum(thd.windowStart) ? formatSIValue(thd.windowStart, 's') : '—'},{' '}
                        {isFiniteNum(thd.windowEnd) ? formatSIValue(thd.windowEnd, 's') : '—'}] ·{' '}
                        {thd.cycleCount ?? '—'} cyc
                      </code>
                    </div>
                    <div className="inspector-kv">
                      <span>Strategy / Rate</span>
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
                          <th>Harmonic</th>
                          <th>RMS</th>
                          <th>% of Fund</th>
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
                  Piecewise Energy Balance (η ={' '}
                  {isFiniteNum(energyBreakdown.efficiency)
                    ? `${(energyBreakdown.efficiency * 100).toFixed(2)}%`
                    : '—'}
                  )
                </div>
                <table className="data-table">
                  <tbody>
                    <tr>
                      <td>Input Energy (Pin)</td>
                      <td>{formatSIValue(energyBreakdown.inputEnergyJ, 'J')}</td>
                    </tr>
                    <tr>
                      <td>Output Energy (Pout)</td>
                      <td>{formatSIValue(energyBreakdown.outputEnergyJ, 'J')}</td>
                    </tr>
                    <tr>
                      <td>Explicit Losses</td>
                      <td>{formatSIValue(energyBreakdown.explicitLossEnergyJ, 'J')}</td>
                    </tr>
                    <tr>
                      <td>Stored Energy (Start → End)</td>
                      <td>
                        {formatSIValue(energyBreakdown.storedEnergyStartJ, 'J')} →{' '}
                        {formatSIValue(energyBreakdown.storedEnergyEndJ, 'J')} (Δ=
                        {formatSIValue(energyBreakdown.deltaStoredEnergyJ, 'J')})
                      </td>
                    </tr>
                    <tr>
                      <td>Balance Residual</td>
                      <td>
                        <code>{formatSIValue(energyBreakdown.balanceResidualJ, 'J')}</code>
                      </td>
                    </tr>
                    <tr>
                      <td>Window</td>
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
