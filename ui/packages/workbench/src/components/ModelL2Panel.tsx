import React, { useEffect, useState } from 'react';
import { formatSIValue, OPEN_LOOP_REPLAY_LABEL, OscilloscopeCanvas, type TimeWindowRange } from '@ddea/scope';
import { isSwitchingDeviceType, type SchematicDocument } from '@ddea/canvas';
import { deviceModelLabel } from '../engineeringParameters.js';
import {
  addRulerToState,
  getRulerDeltaInfo,
  moveRulerInState,
  removeRulerFromState,
  selectRulerInState,
  setDeltaPairSlotInState,
  swapDeltaPairInState,
  toggleRulerValuesInState,
  type ScopeRulerState,
} from '../scopeRulers.js';
import { ScopeReadingsTable, ScopeRulerStrip } from './ScopeRulerBar.js';
import type {
  DiagnosticItem,
  DoublePulseMetrics,
  L2ShortWindowResult,
  ModelDiffReport,
  P4Evidence,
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
  children?: React.ReactNode;
  document: SchematicDocument;
  modelDiff: ModelDiffReport | null;
  doublePulseResult: L2ShortWindowResult | null;
  selectedWindow: TimeWindowRange | null;
  shortWindowPreview: ShortWindowPreview | null;
  l2Result: L2ShortWindowResult | null;
  activeRunId?: string;
  availableGateSignals: readonly string[];
  busVoltageSignals?: readonly string[];
  inductorCurrentSignals?: readonly string[];
  onPreviewDiff: () => void;
  onLoadDoublePulse: (componentId?: string, recordPath?: string) => void;
  onPreviewShortWindow: (params: {
    startTime: number;
    endTime: number;
    gateSignalId?: string;
    busVoltageSignalId?: string;
    inductorCurrentSignalId?: string;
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
    busVoltageSignalId?: string;
    inductorCurrentSignalId?: string;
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

function modelLabel(model: P4Evidence['model']): string {
  if (model?.subcircuit === 'CSD18543Q3A' && model.origin === 'TI SLPM286') {
    return `${model.subcircuit} · ${model.origin} 原厂模型（经 ngspice 兼容转换）`;
  }
  if (model?.subcircuit === 'DemoNMOS') return 'DemoNMOS · 演示模型';
  return model?.subcircuit ? `${model.subcircuit} · 模型来源未核实` : '模型来源未核实';
}

function switchNodeRange(result: L2ShortWindowResult) {
  // 旧卡不一定采集了开关节点，不能用 Vds 或母线电压推算。
  if (result.source !== 'p4') return;
  const signal = result.dataset?.signals.find(s => s.descriptor.id === 'vswV');
  if (signal?.descriptor.unit !== 'V' || !signal.samples.length) return;
  let peak = -Infinity, valley = Infinity;
  for (const { value } of signal.samples) {
    if (!isFiniteNum(value)) return;
    peak = Math.max(peak, value);
    valley = Math.min(valley, value);
  }
  return { peak, valley };
}

// 记录有自己的观察时域。即使没有打开 L1，也能直接检查纳秒级换流细节。
const RecordScope: React.FC<{ result: L2ShortWindowResult; replay: boolean; direct?: boolean }> = ({ result, replay, direct }) => {
  const [expanded, setExpanded] = useState(!!direct);
  const [view, setView] = useState([result.windowStart, result.windowEnd]);
  const [rulerState, setRulerState] = useState<ScopeRulerState>({
    rulers: [],
    activeRulerId: null,
    deltaPair: null,
    showRulerValues: true,
  });
  useEffect(() => {
    setView([result.windowStart, result.windowEnd]);
    setRulerState({ rulers: [], activeRulerId: null, deltaPair: null, showRulerValues: true });
  }, [result.runId, result.windowStart, result.windowEnd]);
  const testId = replay ? 'l2-replay-scope' : 'l2-dpt-scope';
  const reset = () => setView([result.windowStart, result.windowEnd]);
  const windows = result.evidence?.metrics?.windows ?? [];
  const minHeight = result.dataset.signals.length >= 6 ? 480 : undefined;
  const deltaInfo = getRulerDeltaInfo(rulerState);
  const activeRuler = rulerState.rulers.find((r) => r.id === rulerState.activeRulerId) ?? rulerState.rulers[0] ?? null;
  return (
    <>
      {!direct && <button
        type="button"
        className="btn btn-xs btn-secondary"
        data-testid={`${testId}-btn`}
        aria-expanded={expanded}
        onClick={() => setExpanded(!expanded)}
      >
        {expanded ? '收起' : '查看'}{replay ? '开环短窗' : '双脉冲'}记录波形
      </button>}
      {expanded && (
        <div data-testid={direct ? 'l2-solved-scope' : testId}>
          {replay && <span className="badge badge-incomplete" data-testid="scope-open-loop-banner">{OPEN_LOOP_REPLAY_LABEL}</span>}
          <span className="empty-hint">
            {' '}拖动可横纵平移，滚轮缩放，双击复位
            {activeRuler && ` · ${activeRuler.label} ${(activeRuler.time * 1e6).toFixed(4)} µs`}
          </span>
          {direct && <div className="toolbar-group device-windows">
            <button type="button" className="btn btn-xs" onClick={reset}>全时段</button>
            {windows.map((w, i) => <button type="button" className="btn btn-xs" key={i} data-testid={`l2-edge-${i}`}
              onClick={() => setView([w.startS, w.endS])}>
              {w.kind === 'on' ? '开通' : '关断'} · {formatSIValue(w.energyJ, 'J')}
            </button>)}
          </div>}
          <div className="record-plot" style={{ minHeight, height: direct ? 'clamp(370px, 44vh, 520px)' : replay ? 480 : 360 }}>
            <OscilloscopeCanvas
              fixtureId={result.runId}
              useSignalNames={result.source === 'p4'}
              signals={result.dataset.signals}
              events={result.dataset.events}
              viewStart={view[0]}
              viewEnd={view[1]}
              bounds={{ minTime: result.windowStart, maxTime: result.windowEnd }}
              cursor1={rulerState.rulers[0]?.time ?? null}
              cursor2={rulerState.rulers[1]?.time ?? null}
              activeCursor={1}
              rulers={rulerState.rulers}
              activeRulerId={rulerState.activeRulerId}
              deltaPair={rulerState.deltaPair}
              showRulerValues={rulerState.showRulerValues}
              onViewChange={(start, end) => setView([start, end])}
              onCursorChange={(_, time) => setRulerState((prev) => moveRulerInState(prev, prev.activeRulerId ?? 'c1', time))}
              onRulerChange={(id, time) => setRulerState((prev) => moveRulerInState(prev, id, time))}
              onSelectRuler={(id) => setRulerState((prev) => selectRulerInState(prev, id))}
              onResetView={reset}
            />
          </div>
          <ScopeRulerStrip
            rulers={rulerState.rulers}
            activeRulerId={rulerState.activeRulerId}
            deltaPair={rulerState.deltaPair}
            deltaInfo={deltaInfo}
            viewSpan={view[1] - view[0]}
            showRulerValues={rulerState.showRulerValues}
            onAddRuler={() => setRulerState((prev) => addRulerToState(prev, view[0], view[1]))}
            onRemoveRuler={(id) => setRulerState((prev) => removeRulerFromState(prev, id))}
            onSelectRuler={(id) => setRulerState((prev) => selectRulerInState(prev, id))}
            onChangeDeltaSlot={(slot, id) => setRulerState((prev) => setDeltaPairSlotInState(prev, slot, id))}
            onSwapDeltaPair={() => setRulerState(swapDeltaPairInState)}
            onToggleRulerValues={() => setRulerState(toggleRulerValuesInState)}
          />
          {rulerState.rulers.length > 0 && (
            <div className="record-ruler-readings">
              <ScopeReadingsTable
                signals={result.dataset.signals}
                rulers={rulerState.rulers}
                activeRulerId={rulerState.activeRulerId}
                deltaInfo={deltaInfo}
                viewSpan={view[1] - view[0]}
                showWindowMetrics={false}
                useSignalNames={result.source === 'p4'}
                onSelectRuler={(id) => setRulerState((prev) => selectRulerInState(prev, id))}
                onRemoveRuler={(id) => setRulerState((prev) => removeRulerFromState(prev, id))}
              />
            </div>
          )}
        </div>
      )}
    </>
  );
};

const ResultSource: React.FC<{ result: L2ShortWindowResult; testId: string }> = ({ result, testId }) => {
  const complete = canDisplay(result);
  const status = complete ? 'completed' : result.status === 'cancelled' ? 'cancelled' : 'failed';
  const evidence = result.evidence;
  const { model, diff, replay, initialization, metrics } = evidence ?? {};
  const source = result.source ?? 'unknown';
  return (
    <div data-testid={testId} data-source={source} data-status={status}>
      {source === 'p4' ? (
        complete ? (
          <>
            <strong>P4 真实求解记录 · {evidence?.solver} · 已收敛</strong>
            <div data-testid={`${testId}-model`}>{modelLabel(model)} · 未经实物校准</div>
            <div>观察段：{evidence?.samples} 点 · {replay ? 'L1 时标' : '瞬态时标'} · {result.requestId ? '本次运行' : '仅导入记录，不重新求解'}</div>
            {replay?.source?.engine === 'circuit-l1/1' && <div data-testid="l2-v2-source">
              V2 · 开关 {replay.source.switchId} · 负载 {replay.source.loadId}
              {replay.source.loadOhm !== undefined && `（${formatSIValue(replay.source.loadOhm, 'Ω')}）`}
              {' · '}预运行自第 {replay.originCommit} 次提交 · 观察第 {replay.startCommit} 至 {replay.endCommit} 次提交
              （{formatSIValue(result.windowStart, 's')} 至 {formatSIValue(result.windowEnd, 's')}）
            </div>}
            <details>
              <summary>器件、初态与能量窗</summary>
              {diff && <div>{diff.componentId} · D→{diff.pins.D}、G→{diff.pins.G}、S→{diff.pins.S} · 驱动参考 S</div>}
              {model && <div>{model.subcircuit}{model.adapter && ` · 转换器 ${model.adapter}`} · 模型摘要 <code>{model.sha256}</code></div>}
              {replay && initialization && (
                <>
                  <div>L1 运行标识：{replay.source.runId} · 摘要 <code>{replay.source.digest}</code></div>
                  <div>预运行 {formatSIValue(result.preRunS, 's')} · 右侧初态 · 门极沿 {replay.gates.length} 个</div>
                  <div>初态误差：{formatSIValue(initialization.currentErrorA, 'A')} / {formatSIValue(initialization.voltageErrorV, 'V')}</div>
                </>
              )}
              {metrics?.windows.map((w, i) => (
                <div key={i}>
                  {w.kind === 'on' ? '开通' : '关断'}窗口：[{(w.startS * 1e6).toFixed(4)}, {(w.endS * 1e6).toFixed(4)}] µs · {formatSIValue(w.energyJ, 'J')}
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
  result: L2ShortWindowResult;
  testId: string;
}> = ({ title, result, testId }) => {
  const m: Partial<DoublePulseMetrics> = result.metrics ?? {};
  const sw = React.useMemo(() => switchNodeRange(result), [result]);
  const { model, diff } = result.evidence ?? {};
  const ti = model?.origin === 'TI SLPM286' && model.subcircuit === 'CSD18543Q3A';
  const lead = diff?.parasitics?.drainL;
  const freewheelPeak = ti && sw && isFiniteNum(diff?.busV)
    ? (result.openLoopReplay ? sw.peak : diff.busV - sw.valley) : undefined;
  return (
    <div className="a3-card" data-testid={testId}>
      <div className="panel-title">{title}</div>
      {sw && <div className="empty-hint">Vsw 为开关节点对地电压，Vds 为漏源电压。峰值和谷值取自整个观察段。</div>}
      {ti && lead && <div>外部回路 {lead.policy === 'keep' ? fmtNum(lead.valueH * 1e9, 2, ' nH') : '短接'} · 5 mΩ · 每管焊盘 8 pF（估计值）</div>}
      {isFiniteNum(freewheelPeak) && <div>续流对管 Vds 峰值：{fmtNum(freewheelPeak, 3, ' V')}（{result.openLoopReplay ? 'Vsw' : '母线电压 − Vsw'}）</div>}
      {ti && Math.max(freewheelPeak ?? 0, m.vdsPeakV ?? 0) >= 60 && <div className="sev-warning" data-testid="l2-overvoltage">
        超出 60 V 额定值：请复核驱动、寄生和缓冲网络。击穿区的峰值与能量不可作为选型依据。
      </div>}
      <div className="a4-metrics-grid">
        {sw && <>
          <div className="inspector-kv">
            <span>Vsw 峰值</span>
            <code data-testid={`${testId}-vsw-peak`}>{fmtNum(sw.peak, 3, ' V')}</code>
          </div>
          <div className="inspector-kv">
            <span>Vsw 谷值</span>
            <code data-testid={`${testId}-vsw-valley`}>{fmtNum(sw.valley, 3, ' V')}</code>
          </div>
        </>}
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

export function DeviceResult({ result, full, expand, overlay }: {
  result: L2ShortWindowResult; full: boolean; expand: () => void; overlay?: () => void;
}) {
  const target = React.useRef<HTMLElement>(null);
  useEffect(() => { target.current?.scrollIntoView({ block: 'start' }); }, [result, full]);
  if (!canDisplay(result) || result.source !== 'p4') return null;
  const replay = result.kind === 'shortWindow';
  return (
    <section ref={target} className="a4-section device-result" data-testid="l2-direct-result">
      <div className="panel-title-row">
        <strong>L2 · {replay ? 'Buck 器件短窗' : '双脉冲测试'}</strong>
        {replay && <span className="badge badge-incomplete">{OPEN_LOOP_REPLAY_LABEL}</span>}
        {overlay && <button type="button" className="btn" data-testid="l2-direct-overlay" onClick={overlay}
          title="虚线按各自幅值缩放，仅比较时序">与 L1 对齐时标</button>}
        <button type="button" className="btn" onClick={expand}>{full ? '恢复高度' : '放大查看'}</button>
      </div>
      <ResultSource result={result} testId="l2-direct-source" />
      <RecordScope key={result.runId} result={result} replay={replay} direct />
      <MetricsCard title="本次求解 · 开关瞬态指标" testId="l2-direct-metrics" result={result} />
      {result.recordPath && <span className="empty-hint">记录目录：{result.recordPath}</span>}
    </section>
  );
}

export const ModelL2Panel: React.FC<ModelL2PanelProps> = ({
  children,
  document,
  modelDiff,
  doublePulseResult,
  selectedWindow,
  shortWindowPreview,
  l2Result,
  activeRunId,
  availableGateSignals,
  busVoltageSignals = [],
  inductorCurrentSignals = [],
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
  const wired = document.experiment?.wiringVersion === 2;
  const deviceLabels = new Map(switchingComponents.map(c => [c.id, deviceModelLabel(c, wired)]));
  const [componentId, setComponentId] = useState('');
  const [gateSignalId, setGateSignalId] = useState('');
  const [bus, setBus] = useState('');
  const [coil, setCoil] = useState('');
  const gateDevices = availableGateSignals.flatMap(signal => {
    if (!wired) return [{ signal, device: '' }];
    if (!signal.startsWith('G[')) return [];
    try {
      const value: unknown = JSON.parse(signal.slice(1));
      if (!Array.isArray(value) || value.length !== 1 || typeof value[0] !== 'string') return [];
      const device = value[0];
      if (!device.includes('/') && !switchingComponents.some(c => c.id === device && c.type !== 'Diode')) return [];
      return [{ signal, device }];
    } catch { return []; }
  });
  const gate = gateDevices.find(item => item.signal === gateSignalId);
  const selectedDevice = wired ? gate?.device : componentId.trim();
  const [startText, setStartText] = useState<string>('0.00001');
  const [endText, setEndText] = useState<string>('0.00002');
  const [preRunText, setPreRunText] = useState<string>('0.000002');
  const [tempText, setTempText] = useState<string>('125');
  const [parasiticPolicy, setParasiticPolicy] = useState<ParasiticPolicy>('keep');
  const [recordPath, setRecordPath] = useState('');
  const replaySourceId = l2Result?.evidence?.replay?.source?.runId;
  const canOverlay = l2Result?.source !== 'p4' || Boolean(activeRunId && activeRunId === replaySourceId);

  useEffect(() => {
    if (selectedWindow && selectedWindow.endTime > selectedWindow.startTime) {
      setStartText(String(selectedWindow.startTime));
      setEndText(String(selectedWindow.endTime));
    }
  }, [selectedWindow?.startTime, selectedWindow?.endTime]);

  useEffect(() => {
    setGateSignalId('');
    setBus('');
    setCoil('');
  }, [activeRunId]);

  const buildShortWindowParams = () => {
    const startTime = Number(startText);
    const endTime = Number(endText);
    const preRunS = Number(preRunText);
    const tempC = Number(tempText);
    return {
      startTime: Number.isFinite(startTime) ? startTime : 0,
      endTime: Number.isFinite(endTime) ? endTime : 1e-5,
      gateSignalId: gate?.signal,
      componentId: selectedDevice || undefined,
      busVoltageSignalId: bus || undefined,
      inductorCurrentSignalId: coil || undefined,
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
      {children}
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
            onClick={() => onLoadDoublePulse(selectedDevice || undefined)}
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
                  <th>L2 温度</th>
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
                    <td>{(wired && deviceLabels.get(item.componentId)) || item.l1Model || '—'}</td>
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
            result={doublePulseResult}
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
          {!wired && <label className="tuning-ctl">
            <span>器件</span>
            <input
              type="text"
              className="a3-input a3-input-sm"
              value={componentId}
              onChange={(e) => setComponentId(e.target.value)}
            />
          </label>}
          <label className="tuning-ctl">
            <span>器件逻辑状态</span>
            <select
              className="a3-input a3-input-sm"
              data-testid="l2-gate-signal-input"
              value={gate?.signal ?? ''}
              onChange={(e) => setGateSignalId(e.target.value)}
            >
              <option value="">{gateDevices.length ? '选择开关器件' : '请将开关逻辑状态接到示波器并运行'}</option>
              {gateDevices.map(({ signal, device }) => <option key={signal} value={signal}>{device || signal}</option>)}
            </select>
          </label>
          {wired && <label className="tuning-ctl">
            <span>母线电压</span>
            <select className="a3-input a3-input-sm" data-testid="l2-bus-voltage" value={bus} onChange={e => setBus(e.target.value)}>
              <option value="">按唯一拓扑识别</option>
              {busVoltageSignals.map(id => <option value={id} key={id}>{id}</option>)}
            </select>
          </label>}
          {wired && <label className="tuning-ctl">
            <span>电感电流</span>
            <select className="a3-input a3-input-sm" data-testid="l2-inductor-current" value={coil} onChange={e => setCoil(e.target.value)}>
              <option value="">按唯一拓扑识别</option>
              {inductorCurrentSignals.map(id => <option value={id} key={id}>{id}</option>)}
            </select>
          </label>}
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
            disabled={!gate}
            data-testid="l2-preview-window-btn"
          >
            预览 L1 短窗
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => onRunShortWindow(buildShortWindowParams())}
            disabled={!gate}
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
              result={l2Result}
              testId="l2-replay-metrics"
            />}
          </div>
        )}
      </div>
    </div>
  );
};
