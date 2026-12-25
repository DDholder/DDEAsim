import React, { useEffect, useState } from 'react';
import { formatSIValue, OPEN_LOOP_REPLAY_LABEL, OscilloscopeCanvas, type TimeWindowRange } from '@ddea/scope';
import { isSwitchingDeviceType, type SchematicDocument } from '@ddea/canvas';
import type {
  DiagnosticItem,
  DoublePulseMetrics,
  L2ShortWindowResult,
  ModelDiffReport,
  ParasiticPolicy,
  ShortWindowPreview,
} from '../bridge.js';

function isFiniteNum(v: unknown): v is number {
  return typeof v === 'number' && Number.isFinite(v);
}

function fmtNum(v: unknown, digits: number, suffix = ''): string {
  if (!isFiniteNum(v)) return '—';
  return `${v.toFixed(digits)}${suffix}`;
}

export interface ModelL2PanelProps {
  document: SchematicDocument;
  modelDiff: ModelDiffReport | null;
  doublePulseResult: L2ShortWindowResult | null;
  selectedWindow: TimeWindowRange | null;
  shortWindowPreview: ShortWindowPreview | null;
  l2Result: L2ShortWindowResult | null;
  activeRunId?: string;
  availableGateSignals: readonly string[];
  onPreviewDiff: () => void;
  onLoadDoublePulse: (componentId?: string, recordPath?: string) => void;
  onPreviewShortWindow: (params: {
    startTime: number;
    endTime: number;
    gateSignalId?: string;
    componentId?: string;
    preRunS?: number;
    tempC?: number;
    parasiticPolicy?: ParasiticPolicy;
  }) => void;
  onRunShortWindow: (params: {
    recordPath?: string;
    startTime: number;
    endTime: number;
    gateSignalId?: string;
    componentId?: string;
    preRunS?: number;
    tempC?: number;
    parasiticPolicy?: ParasiticPolicy;
  }) => void;
  onSelectComponent: (componentId: string) => void;
  onEnableScopeBoxSelect?: () => void;
  onShowL2InScope?: (result: L2ShortWindowResult) => void;
}

const DiagnosticsBanner: React.FC<{ diagnostics?: readonly DiagnosticItem[]; testId?: string }> = ({
  diagnostics,
  testId,
}) => {
  if (!diagnostics || diagnostics.length === 0) return null;
  return (
    <div className="error-banner" data-testid={testId}>
      <ul className="diag-list">
        {diagnostics.map((d, idx) => (
          <li key={idx}>
            <code>{d.code ?? 'l2.diag'}</code>
            {d.componentId ? ` [${d.componentId}]` : ''}: {d.message}
            {d.suggestion ? ` (${d.suggestion})` : ''}
          </li>
        ))}
      </ul>
    </div>
  );
};

function canDisplay(result: L2ShortWindowResult): boolean {
  if (result.source === 'p4') {
    return result.status === 'completed' && result.evidence?.ok === true &&
      result.evidence.status === 'completed' && result.convergenceStatus === 'converged';
  }
  return result.convergenceStatus !== 'failed' && (!result.status || result.status === 'completed');
}

type P4Evidence = {
  solver?: string;
  samples?: number;
  model?: { subcircuit: string; sha256: string };
  diff?: { componentId: string; pins: { D: string; G: string; S: string } };
  replay?: { source: { runId: string; digest: string }; gates: unknown[] };
  initialization?: { currentErrorA: number; voltageErrorV: number };
  metrics?: { windows: { kind: string; startS: number; endS: number; energyJ: number }[] };
};

// 记录有自己的观察时域。即使没有打开 L1，也能直接检查纳秒级换流细节。
const RecordScope: React.FC<{ result: L2ShortWindowResult; replay: boolean }> = ({ result, replay }) => {
  const [expanded, setExpanded] = useState(false);
  const [view, setView] = useState([result.windowStart, result.windowEnd]);
  const [cursor, setCursor] = useState<number | null>(null);
  const testId = replay ? 'l2-replay-scope' : 'l2-dpt-scope';
  return (
    <>
      <button
        type="button"
        className="btn btn-xs btn-secondary"
        data-testid={`${testId}-btn`}
        aria-expanded={expanded}
        onClick={() => setExpanded(!expanded)}
      >
        {expanded ? '收起' : '查看'}{replay ? '开环短窗' : '双脉冲'}记录波形
      </button>
      {expanded && (
        <div data-testid={testId}>
          {replay && <span className="badge badge-incomplete" data-testid="scope-open-loop-banner">{OPEN_LOOP_REPLAY_LABEL}</span>}
          <span className="empty-hint"> 滚轮缩放，双击复位{cursor !== null && ` · 游标 ${formatSIValue(cursor, 's')}`}</span>
          <div style={{ height: replay ? 480 : 360 }}>
            <OscilloscopeCanvas
              fixtureId={result.runId}
              signals={result.dataset.signals}
              events={result.dataset.events}
              viewStart={view[0]}
              viewEnd={view[1]}
              bounds={{ minTime: result.windowStart, maxTime: result.windowEnd }}
              cursor1={cursor}
              cursor2={null}
              activeCursor={1}
              onViewChange={(start, end) => setView([start, end])}
              onCursorChange={(_, time) => setCursor(time)}
              onResetView={() => setView([result.windowStart, result.windowEnd])}
            />
          </div>
        </div>
      )}
    </>
  );
};

const ResultSource: React.FC<{ result: L2ShortWindowResult; testId: string }> = ({ result, testId }) => {
  const complete = canDisplay(result);
  const status = complete ? 'completed' : result.status === 'cancelled' ? 'cancelled' : 'failed';
  const evidence = result.evidence as P4Evidence | undefined;
  const { model, diff, replay, initialization, metrics } = evidence ?? {};
  const source = result.source ?? 'unknown';
  return (
    <div data-testid={testId} data-source={source} data-status={status}>
      {source === 'p4' ? (
        complete ? (
          <>
            <strong>P4 真实求解记录 · {evidence?.solver} · 已收敛 · 未经实物校准</strong>
            <div>观察段：{evidence?.samples} 点 · {replay ? 'L1 时标' : '瞬态时标'} · 仅导入记录，不重新求解</div>
            <details>
              <summary>器件、初态与能量窗</summary>
              {diff && <div>{diff.componentId} · D→{diff.pins.D}、G→{diff.pins.G}、S→{diff.pins.S} · 驱动参考 S</div>}
              {model && <div>{model.subcircuit} · 模型摘要 <code>{model.sha256}</code></div>}
              {replay && initialization && (
                <>
                  <div>L1 运行标识：{replay.source.runId} · 摘要 <code>{replay.source.digest}</code></div>
                  <div>预运行 {formatSIValue(result.preRunS, 's')} · 右侧初态 · 门极沿 {replay.gates.length} 个</div>
                  <div>初态误差：{formatSIValue(initialization.currentErrorA, 'A')} / {formatSIValue(initialization.voltageErrorV, 'V')}</div>
                </>
              )}
              {metrics?.windows.map((w, i) => (
                <div key={i}>
                  {w.kind === 'on' ? '开通' : '关断'}窗口：[{formatSIValue(w.startS, 's')}, {formatSIValue(w.endS, 's')}] · {formatSIValue(w.energyJ, 'J')}
                </div>
              ))}
              <div>按有符号功率积分；无完整窗口的能量显示为“—”。</div>
            </details>
          </>
        ) : <strong>P4 记录{status === 'cancelled' ? '已取消' : '导入失败'}，未采用样例。</strong>
      ) : (
        <strong>
          {source === 'sample' ? '双脉冲样例' : source === 'approximation' ? '近似重放' : '来源未核实'}
          {complete ? ' · 非 P4 求解记录，不代表实物校准' : '失败'}
        </strong>
      )}
    </div>
  );
};

const MetricsCard: React.FC<{
  title: string;
  metrics?: Partial<DoublePulseMetrics> | null;
  testId: string;
}> = ({ title, metrics, testId }) => {
  const m = metrics ?? {};
  return (
    <div className="a3-card" data-testid={testId}>
      <div className="panel-title">{title}</div>
      <div className="a4-metrics-grid">
        <div className="inspector-kv">
          <span>Vds 峰值</span>
          <code>{fmtNum(m.vdsPeakV, 2, ' V')}</code>
        </div>
        <div className="inspector-kv">
          <span>dv/dt</span>
          <code>{fmtNum(m.dvDtVPerNs, 3, ' V/ns')}</code>
        </div>
        <div className="inspector-kv">
          <span>di/dt</span>
          <code>{fmtNum(m.diDtAPerNs, 3, ' A/ns')}</code>
        </div>
        <div className="inspector-kv">
          <span>Eon</span>
          <code>{isFiniteNum(m.eOnJ) ? formatSIValue(m.eOnJ, 'J') : '—'}</code>
        </div>
        <div className="inspector-kv">
          <span>Eoff</span>
          <code>{isFiniteNum(m.eOffJ) ? formatSIValue(m.eOffJ, 'J') : '—'}</code>
        </div>
        <div className="inspector-kv">
          <span>温度 / 策略</span>
          <code>
            {isFiniteNum(m.tempC) ? `${m.tempC} °C` : '—'} · {m.parasiticPolicy ?? '—'}
          </code>
        </div>
        <div className="inspector-kv">
          <span>Rg（开通 / 关断）</span>
          <code>
            {isFiniteNum(m.rgOnOhm) ? `${m.rgOnOhm} Ω` : '—'} /{' '}
            {isFiniteNum(m.rgOffOhm) ? `${m.rgOffOhm} Ω` : '—'}
          </code>
        </div>
        <div className="inspector-kv">
          <span>Vgs（开通 / 关断）</span>
          <code>
            {isFiniteNum(m.vgsOnV) ? `${m.vgsOnV} V` : '—'} /{' '}
            {isFiniteNum(m.vgsOffV) ? `${m.vgsOffV} V` : '—'}
          </code>
        </div>
      </div>
      <div className="empty-hint">模型来源：{m.modelSource ?? '—'}</div>
    </div>
  );
};

export const ModelL2Panel: React.FC<ModelL2PanelProps> = ({
  document,
  modelDiff,
  doublePulseResult,
  selectedWindow,
  shortWindowPreview,
  l2Result,
  activeRunId,
  availableGateSignals,
  onPreviewDiff,
  onLoadDoublePulse,
  onPreviewShortWindow,
  onRunShortWindow,
  onSelectComponent,
  onEnableScopeBoxSelect,
  onShowL2InScope,
}) => {
  const switchingComponents = (document.components ?? []).filter((c) =>
    isSwitchingDeviceType(c.type),
  );
  const [componentId, setComponentId] = useState<string>(switchingComponents[0]?.id ?? 'Q1');
  const [gateSignalId, setGateSignalId] = useState<string>(availableGateSignals[0] ?? 'duty');
  const [startText, setStartText] = useState<string>('0.00001');
  const [endText, setEndText] = useState<string>('0.00002');
  const [preRunText, setPreRunText] = useState<string>('0.000002');
  const [tempText, setTempText] = useState<string>('125');
  const [parasiticPolicy, setParasiticPolicy] = useState<ParasiticPolicy>('keep');
  const [recordPath, setRecordPath] = useState('');
  const replaySourceId = (l2Result?.evidence as P4Evidence | undefined)?.replay?.source?.runId;
  const canOverlay = l2Result?.source !== 'p4' || Boolean(activeRunId && activeRunId === replaySourceId);

  useEffect(() => {
    if (selectedWindow && selectedWindow.endTime > selectedWindow.startTime) {
      setStartText(String(selectedWindow.startTime));
      setEndText(String(selectedWindow.endTime));
    }
  }, [selectedWindow?.startTime, selectedWindow?.endTime]);

  useEffect(() => {
    if (availableGateSignals.length > 0 && !availableGateSignals.includes(gateSignalId)) {
      setGateSignalId(availableGateSignals[0]);
    }
  }, [availableGateSignals, gateSignalId]);

  const buildShortWindowParams = () => {
    const startTime = Number(startText);
    const endTime = Number(endText);
    const preRunS = Number(preRunText);
    const tempC = Number(tempText);
    return {
      startTime: Number.isFinite(startTime) ? startTime : 0,
      endTime: Number.isFinite(endTime) ? endTime : 1e-5,
      gateSignalId: gateSignalId.trim() || undefined,
      componentId: componentId.trim() || undefined,
      preRunS: Number.isFinite(preRunS) && preRunS >= 0 ? preRunS : 0,
      tempC: Number.isFinite(tempC) ? tempC : 25,
      parasiticPolicy,
    };
  };

  const allDiffDiagnostics = modelDiff
    ? [
        ...modelDiff.diagnostics,
        ...modelDiff.items.flatMap((it) => it.diagnostics ?? []),
      ]
    : [];

  return (
    <div className="a4-panel" data-testid="model-l2-panel">
      <div className="a4-toolbar">
        <div className="toolbar-group">
          <button
            type="button"
            className="btn btn-primary"
            onClick={onPreviewDiff}
            data-testid="l2-preview-diff-btn"
          >
            预览 L1/L2 差异
          </button>
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => onLoadDoublePulse(componentId || undefined)}
            data-testid="l2-load-dpt-btn"
          >
            加载双脉冲样例 (DPT)
          </button>
          {onEnableScopeBoxSelect && (
            <button
              type="button"
              className="btn"
              onClick={onEnableScopeBoxSelect}
              data-testid="l2-goto-box-select-btn"
            >
              在示波器框选短窗
            </button>
          )}
        </div>
        <div className="toolbar-group">
          {modelDiff && (
            <span
              className={`badge ${modelDiff.ok ? 'badge-complete' : 'badge-error'}`}
              data-testid="l2-diff-status-badge"
            >
              {modelDiff.ok
                ? `L1/L2 差异校验通过（${modelDiff.items.length} 个器件）`
                : `L1/L2 差异错误（${allDiffDiagnostics.length} 项）`}
            </span>
          )}
          <span className="badge badge-incomplete" data-testid="l2-open-loop-badge">
            {OPEN_LOOP_REPLAY_LABEL}
          </span>
        </div>
      </div>

      <div className="a4-section">
        <div className="panel-title">导入已执行的 P4 器件记录</div>
        <div className="toolbar-group">
          <label className="tuning-ctl">
            <span>本机记录目录或 manifest.json</span>
            <input className="a3-input" data-testid="l2-record-path" value={recordPath}
              onChange={(e) => setRecordPath(e.target.value)} />
          </label>
          <button type="button" className="btn btn-primary" data-testid="l2-import-dpt-btn"
            disabled={!recordPath.trim()} onClick={() => onLoadDoublePulse(undefined, recordPath.trim())}>
            导入双脉冲记录
          </button>
          <button type="button" className="btn btn-primary" data-testid="l2-import-window-btn"
            disabled={!recordPath.trim()} onClick={() => onRunShortWindow({ ...buildShortWindowParams(), recordPath: recordPath.trim() })}>
            导入开环短窗记录
          </button>
        </div>
        <div className="empty-hint">以记录中的模型、驱动和窗口为准，不使用当前表单参数。导入失败不会改用样例。</div>
      </div>

      {/* L1/L2 Model Diff Table & Diagnostics */}
      <div className="a4-section">
        <div className="panel-title">L1 / L2 器件模型差异</div>
        {!modelDiff ? (
          <div className="empty-hint">
            请在属性检查器中为开关器件绑定 <code>l2Model</code>，或点击
            <strong>预览 L1/L2 差异</strong>以静态检查引脚映射、驱动参考端、寄生参数与折叠网络冲突（不执行网表）。
          </div>
        ) : (
          <>
            <table className="data-table" data-testid="l2-diff-table">
              <thead>
                <tr>
                  <th>器件</th>
                  <th>L1 模型</th>
                  <th>L2 模型 / 子电路</th>
                  <th>驱动参考</th>
                  <th>Rg（通/断）</th>
                  <th>Vgs（通/断）</th>
                  <th>温度</th>
                  <th>寄生策略</th>
                  <th>引脚映射</th>
                  <th>状态</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {modelDiff.items.map((item) => (
                  <tr key={item.componentId}>
                    <td>
                      <code>{item.componentId}</code> ({item.componentType})
                    </td>
                    <td>{item.l1Model ?? '—'}</td>
                    <td>
                      {item.l2ModelId ?? '—'}
                      {item.subcktName ? ` / ${item.subcktName}` : ''}
                    </td>
                    <td>{item.driveRef ?? '—'}</td>
                    <td>
                      {item.rgOnOhm ?? '—'} / {item.rgOffOhm ?? '—'} Ω
                    </td>
                    <td>
                      {item.vgsOnV ?? '—'} / {item.vgsOffV ?? '—'} V
                    </td>
                    <td>{item.tempC ?? '—'} °C</td>
                    <td>
                      {item.parasiticPolicy ?? 'keep'}
                      {item.foldedNodes && item.foldedNodes.length > 0
                        ? ` (${item.foldedNodes.join(', ')})`
                        : ''}
                    </td>
                    <td>
                      {item.pinMapping
                        ? Object.entries(item.pinMapping)
                            .map(([k, v]) => `${k}→${v}`)
                            .join(', ')
                        : '—'}
                    </td>
                    <td>
                      <span
                        className={`badge ${
                          item.status === 'ok'
                            ? 'badge-complete'
                            : item.status === 'warning'
                              ? 'badge-incomplete'
                              : 'badge-error'
                        }`}
                      >
                        {item.status === 'ok'
                          ? '正常'
                          : item.status === 'warning'
                            ? '警告'
                            : '错误'}
                      </span>
                    </td>
                    <td>
                      <button
                        type="button"
                        className="btn btn-xs"
                        onClick={() => onSelectComponent(item.componentId)}
                      >
                        定位
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>

            {allDiffDiagnostics.length > 0 && (
              <div className="error-banner" data-testid="l2-diff-diagnostics">
                <ul className="diag-list">
                  {allDiffDiagnostics.map((d, idx) => (
                    <li key={idx}>
                      <code>{d.code ?? 'model.diag'}</code>
                      {d.componentId ? ` [${d.componentId}]` : ''}：{d.message}
                      {d.suggestion ? `（${d.suggestion}）` : ''}
                      {d.componentId && (
                        <button
                          type="button"
                          className="btn btn-xs"
                          style={{ marginLeft: 8 }}
                          onClick={() => onSelectComponent(d.componentId!)}
                        >
                          在原理图高亮
                        </button>
                      )}
                    </li>
                  ))}
                </ul>
              </div>
            )}

            {modelDiff.netlistPreview && (
              <details>
                <summary className="panel-title" style={{ cursor: 'pointer' }}>
                  静态 SPICE 网表预览
                </summary>
                <pre className="a4-pre" data-testid="l2-netlist-preview">
                  {modelDiff.netlistPreview}
                </pre>
              </details>
            )}
          </>
        )}
      </div>

      {/* Double-Pulse Test (DPT) View */}
      {doublePulseResult && (
        <div className="a4-section" data-testid="l2-dpt-section">
          <div className="panel-title-row">
            <span className="panel-title">
              双脉冲测试 (DPT) · {doublePulseResult.runId}
            </span>
          </div>
          <ResultSource result={doublePulseResult} testId="l2-dpt-source" />
          {canDisplay(doublePulseResult) && doublePulseResult.dataset?.signals?.length > 0 && (
            <RecordScope key={doublePulseResult.runId} result={doublePulseResult} replay={false} />
          )}
          <DiagnosticsBanner
            diagnostics={doublePulseResult.diagnostics}
            testId="l2-dpt-diagnostics"
          />
          {canDisplay(doublePulseResult) && <MetricsCard
            title="DPT 开关瞬态指标"
            metrics={doublePulseResult.metrics}
            testId="l2-dpt-metrics"
          />}
        </div>
      )}

      {/* L1 Short-Window Extraction & Open-Loop L2 Replay */}
      <div className="a4-section" data-testid="l2-short-window-section">
        <div className="panel-title-row">
          <span className="panel-title">短窗门极提取与开环 L2 重放</span>
          <span className="empty-hint">
            仅开环重放：读取已提交的 L1 门极沿，不向 L1 状态反馈。
          </span>
        </div>

        <div className="a4-form-grid">
          <label className="tuning-ctl">
            <span>器件</span>
            <input
              type="text"
              className="a3-input a3-input-sm"
              value={componentId}
              onChange={(e) => setComponentId(e.target.value)}
            />
          </label>
          <label className="tuning-ctl">
            <span>门极信号</span>
            <input
              type="text"
              className="a3-input a3-input-sm"
              data-testid="l2-gate-signal-input"
              value={gateSignalId}
              onChange={(e) => setGateSignalId(e.target.value)}
            />
          </label>
          <label className="tuning-ctl">
            <span>起始时间 (s)</span>
            <input
              type="text"
              className="a3-input a3-input-sm"
              data-testid="l2-window-start-input"
              value={startText}
              onChange={(e) => setStartText(e.target.value)}
            />
          </label>
          <label className="tuning-ctl">
            <span>结束时间 (s)</span>
            <input
              type="text"
              className="a3-input a3-input-sm"
              data-testid="l2-window-end-input"
              value={endText}
              onChange={(e) => setEndText(e.target.value)}
            />
          </label>
          <label className="tuning-ctl">
            <span>预演时长 (s)</span>
            <input
              type="text"
              className="a3-input a3-input-sm"
              value={preRunText}
              onChange={(e) => setPreRunText(e.target.value)}
            />
          </label>
          <label className="tuning-ctl">
            <span>温度 (°C)</span>
            <input
              type="text"
              className="a3-input a3-input-sm"
              value={tempText}
              onChange={(e) => setTempText(e.target.value)}
            />
          </label>
          <label className="tuning-ctl">
            <span>寄生参数策略</span>
            <select
              className="a3-input a3-input-sm"
              value={parasiticPolicy}
              onChange={(e) => setParasiticPolicy(e.target.value as ParasiticPolicy)}
            >
              <option value="keep">保留 (keep)</option>
              <option value="open">开路 (open)</option>
              <option value="short">短路 (short)</option>
            </select>
          </label>
        </div>

        <div className="toolbar-group">
          <button
            type="button"
            className="btn"
            onClick={() => onPreviewShortWindow(buildShortWindowParams())}
            data-testid="l2-preview-window-btn"
          >
            预览 L1 短窗
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => onRunShortWindow(buildShortWindowParams())}
            data-testid="l2-run-window-btn"
          >
            生成近似开环波形（非 P4 求解）
          </button>
        </div>

        {shortWindowPreview && (
          <div className="a3-card" data-testid="l2-window-preview-card">
            <div className="panel-title">
              短窗预览（{formatSIValue(shortWindowPreview.durationS, 's')} ·{' '}
              {OPEN_LOOP_REPLAY_LABEL}）
            </div>
            <div className="a4-metrics-grid">
              <div className="inspector-kv">
                <span>时间窗口</span>
                <code>
                  [{formatSIValue(shortWindowPreview.startTime, 's')},{' '}
                  {formatSIValue(shortWindowPreview.endTime, 's')}]
                </code>
              </div>
              <div className="inspector-kv">
                <span>初始 Vbus / Iload</span>
                <code>
                  {fmtNum(shortWindowPreview.initialBusVoltageV, 2, ' V')} /{' '}
                  {fmtNum(shortWindowPreview.initialCurrentA, 2, ' A')}
                </code>
              </div>
              <div className="inspector-kv">
                <span>初始门极 / 预演时长</span>
                <code>
                  {shortWindowPreview.initialGateLevel} ·{' '}
                  {formatSIValue(shortWindowPreview.preRunS, 's')}
                </code>
              </div>
              <div className="inspector-kv">
                <span>门极跳变沿</span>
                <code>{shortWindowPreview.gateTransitions.length}</code>
              </div>
            </div>
            {shortWindowPreview.gateTransitions.length > 0 && (
              <table className="data-table">
                <thead>
                  <tr>
                    <th>时间</th>
                    <th>极限侧</th>
                    <th>跳变</th>
                  </tr>
                </thead>
                <tbody>
                  {shortWindowPreview.gateTransitions.map((g, i) => (
                    <tr key={i}>
                      <td>{formatSIValue(g.time, 's')}</td>
                      <td>{g.side ?? '—'}</td>
                      <td>
                        {g.fromLevel ?? '?'} → {g.toLevel ?? g.value ?? '?'}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        )}

        {l2Result && l2Result.kind !== 'dpt' && (
          <div className="a4-section" data-testid="l2-replay-result-card">
            <div className="incomplete-banner">
              <div className="incomplete-banner-main">
                <span className="incomplete-banner-title">
                  {l2Result.openLoopLabel || OPEN_LOOP_REPLAY_LABEL}
                </span>
                <span className="incomplete-banner-meta">
                  运行标识：{l2Result.runId}
                  {canDisplay(l2Result) && <> · 窗口=[{formatSIValue(l2Result.windowStart, 's')}, {formatSIValue(l2Result.windowEnd, 's')}]</>}
                </span>
              </div>
              {onShowL2InScope && canOverlay && canDisplay(l2Result) && l2Result.dataset?.signals?.length > 0 && (
                <button
                  type="button"
                  className="btn btn-diag-open"
                  onClick={() => onShowL2InScope(l2Result)}
                  data-testid="l2-overlay-scope-btn"
                >
                  在示波器叠加开环波形
                </button>
              )}
            </div>
            <ResultSource result={l2Result} testId="l2-replay-source" />
            {l2Result.source === 'p4' && canDisplay(l2Result) && l2Result.dataset?.signals?.length > 0 && (
              <>
                <RecordScope key={l2Result.runId} result={l2Result} replay />
                {!canOverlay && <div className="empty-hint">仅可与来源运行标识相同的 L1 记录叠加。</div>}
              </>
            )}
            <DiagnosticsBanner
              diagnostics={l2Result.diagnostics}
              testId="l2-replay-diagnostics"
            />
            {canDisplay(l2Result) && <MetricsCard
              title="开环 L2 开关指标"
              metrics={l2Result.metrics}
              testId="l2-replay-metrics"
            />}
          </div>
        )}
      </div>
    </div>
  );
};
