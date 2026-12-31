import React, { useMemo, useRef, useState } from 'react';
import type {
  DiagnosticItem,
  MissingBand,
  SweepCurveInput,
  SweepComparison,
  SweepCurveResult,
  SweepNormalizedPoint,
  SweepOperatingCondition,
  SweepOverlayResult,
  SweepSourceKind,
  TuningAnalyzeResult,
} from '../bridge.js';

export interface SweepOverlayPanelProps {
  smallSignal?: React.ReactNode;
  curves: readonly SweepCurveInput[];
  overlayResult: SweepOverlayResult | null;
  importDiagnostics: readonly DiagnosticItem[];
  tuningResult: TuningAnalyzeResult | null;
  reportExportStatus?: { ok: boolean; format?: string; outputPath?: string; message: string } | null;
  onImportCurve: (params: {
    path?: string;
    contentText?: string;
    format?: 'json' | 'csv';
    sourceKind: SweepSourceKind;
    label?: string;
    frequencyUnit?: 'Hz' | 'rad/s';
    phaseUnit?: 'deg' | 'rad';
    loopSign?: 1 | -1;
    operatingCondition?: SweepOperatingCondition;
  }) => void;
  onImportL0FromTuning: (kind: 'continuous' | 'discrete') => void;
  onRemoveCurve: (curveId: string) => void;
  onAnalyzeOverlay: (displayFreqUnit: 'Hz' | 'rad/s') => void;
  onExportReport: (format: 'json' | 'markdown' | 'html') => void;
}

const CURVE_COLORS = ['#38bdf8', '#4ade80', '#f97316', '#f472b6', '#a78bfa', '#facc15'];

function sourceKindLabel(kind: SweepSourceKind, op?: SweepOperatingCondition): string {
  const evidence = op?.evidence;
  if (evidence?.format === 'ddea.external-sweep/1') {
    return evidence.synthetic ? '合成外部夹具' : '外部样机记录（来源待核）';
  }
  switch (kind) {
    case 'L0_analytical':
      return 'L0 解析';
    case 'L1_injection':
      return evidence?.format === 'ddea.l1-sweep/1' ? 'L1 电路注入' : 'L1 注入（外部声明，未核对清单）';
    case 'software':
      return '软件频响';
    case 'prototype_measured':
      return '样机实测（来源待核）';
  }
}

function formatInvalidReason(reason?: string): string {
  if (!reason) return '无效 (invalid)';
  if (/^\[[A-Za-z, ]+\]$/.test(reason)) {
    return reason.slice(1, -1).split(',').map((r) => formatInvalidReason(r.trim())).join('、');
  }
  switch (reason) {
    case 'missing gain or phase':
      return '缺少增益或相位';
    case 'Nonlinear':
      return '两档响应非线性';
    case 'InvalidSamples':
      return '采样无效';
    case 'InsufficientInput':
      return '输入基波不足';
    case 'ZeroOutput':
      return '输出基波为零';
    case 'AmplitudeMismatch':
    case 'amplitude_mismatch':
      return '幅值复测不一致 (amplitude_mismatch)';
    case 'Limited':
      return '限幅';
    case 'saturated':
      return '饱和 (saturated)';
    case 'LostLock':
    case 'unlocked':
      return '未锁定 (unlocked)';
    case 'ModeChanged':
    case 'mode_changed':
      return '模式切换 (mode_changed)';
    case 'clipped':
      return '削波 (clipped)';
    case 'Unsettled':
    case 'unsettled':
      return '未稳态 (unsettled)';
    default:
      return reason;
  }
}

function sourceKindBadgeClass(kind: SweepSourceKind): string {
  switch (kind) {
    case 'L0_analytical':
      return 'badge-mode';
    case 'L1_injection':
      return 'badge-shm';
    case 'software':
      return 'badge-mode';
    case 'prototype_measured':
      return 'badge-incomplete';
  }
}

function conditionText(op?: SweepOperatingCondition): string {
  if (!op) return '—';
  const fields = [
    op.vinV != null && `输入 ${op.vinV} V`,
    op.voutV != null && `输出 ${op.voutV} V`,
    op.ioutA != null && `负载电流 ${op.ioutA} A`,
    op.loadOhm != null && `负载 ${op.loadOhm} Ω`,
    op.switchingHz != null && `开关频率 ${op.switchingHz} Hz`,
    op.tempC != null && `温度 ${op.tempC} °C`,
    op.injectionPoint && `注入点 ${op.injectionPoint}`,
    op.returnPoint && `返回点 ${op.returnPoint}`,
    op.note,
  ];
  return fields.filter(Boolean).join('；') || '—';
}

export function pointCrossesMissingBand(
  prevOmegaRadS: number,
  currOmegaRadS: number,
  missingBands: readonly MissingBand[],
): boolean {
  const lo = Math.min(prevOmegaRadS, currOmegaRadS);
  const hi = Math.max(prevOmegaRadS, currOmegaRadS);
  for (const band of missingBands) {
    if (lo <= band.endRadS && hi >= band.startRadS) {
      // If segment spans across or into a missing band interval, break the path
      if (lo < band.endRadS && hi > band.startRadS) {
        return true;
      }
    }
  }
  return false;
}

/**
 * Builds SVG path commands that strictly break (`M` instead of `L`) across:
 * 1) invalid points (`!pt.valid`),
 * 2) band index changes (`curr.bandIndex !== prev.bandIndex`), and
 * 3) any `MissingBand` interval between adjacent valid points.
 */
export function buildBandAwareSvgPath(
  points: readonly SweepNormalizedPoint[],
  missingBands: readonly MissingBand[],
  xOf: (omegaRadS: number) => number,
  yOf: (pt: SweepNormalizedPoint) => number,
): string {
  const sorted = [...points].sort((a, b) => a.omegaRadS - b.omegaRadS);
  const commands: string[] = [];
  let prevValid: SweepNormalizedPoint | null = null;

  for (const pt of sorted) {
    if (!pt.valid || pt.omegaRadS <= 0 || !Number.isFinite(pt.magDb) || !Number.isFinite(pt.phaseDeg)) {
      prevValid = null;
      continue;
    }
    const x = xOf(pt.omegaRadS);
    const y = yOf(pt);
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      prevValid = null;
      continue;
    }

    const shouldBreak =
      prevValid === null ||
      (prevValid.bandIndex !== undefined &&
        pt.bandIndex !== undefined &&
        prevValid.bandIndex !== pt.bandIndex) ||
      pointCrossesMissingBand(prevValid.omegaRadS, pt.omegaRadS, missingBands);

    commands.push(`${shouldBreak ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)}`);
    prevValid = pt;
  }

  return commands.join(' ');
}

function SweepComparisonTable({ pair, unit }: { pair: SweepComparison; unit: 'Hz' | 'rad/s' }) {
  const [offset, setOffset] = useState(0);
  const size = 32;
  const start = offset < pair.differences.length ? offset : 0;
  const formatValue = (n: number | null) => typeof n === 'number' && Number.isFinite(n) ? n.toPrecision(6) : '—';
  return <section className="a3-card" data-testid="sweep-comparison" data-status={pair.status}>
    <div className="panel-title">L1 运行 {pair.runId} · 外部 {pair.externalId ?? '未导入'}</div>
    <p>{pair.message}</p>
    {pair.differences.length > 0 && <details>
      <summary>可比 {pair.compared} / {pair.differences.length} 点 · 外部 − L1</summary>
      <div className="empty-hint">仅在同一有效频段内按对数频率插值。相位采用最短带符号差，缺测或带外频点显示为 —。</div>
      <table className="data-table" data-testid="sweep-differences">
        <thead><tr><th>频率 ({unit})</th><th>幅值差 (dB)</th><th>相位差 (°)</th></tr></thead>
        <tbody>{pair.differences.slice(start, start + size).map(row => <tr key={row.omegaRadS}>
          <td>{formatValue(unit === 'Hz' ? row.omegaRadS / (2 * Math.PI) : row.omegaRadS)}</td>
          <td>{formatValue(row.gainDb)}</td><td>{formatValue(row.phaseDeg)}</td>
        </tr>)}</tbody>
      </table>
      {pair.differences.length > size && <div className="toolbar-group">
        <button type="button" className="btn" disabled={!start} onClick={() => setOffset(start - size)}>上一页</button>
        <span>{start + 1} 至 {Math.min(start + size, pair.differences.length)}</span>
        <button type="button" className="btn" disabled={start + size >= pair.differences.length}
          onClick={() => setOffset(start + size)}>下一页</button>
      </div>}
    </details>}
  </section>;
}

export const SweepOverlayPanel: React.FC<SweepOverlayPanelProps> = ({
  smallSignal,
  curves,
  overlayResult,
  importDiagnostics,
  tuningResult,
  reportExportStatus,
  onImportCurve,
  onImportL0FromTuning,
  onRemoveCurve,
  onAnalyzeOverlay,
  onExportReport,
}) => {
  const [displayFreqUnit, setDisplayFreqUnit] = useState<'Hz' | 'rad/s'>('Hz');
  const [sourceKind, setSourceKind] = useState<SweepSourceKind>('L1_injection');
  const [freqUnit, setFreqUnit] = useState<'Hz' | 'rad/s'>('Hz');
  const [phaseUnit, setPhaseUnit] = useState<'deg' | 'rad'>('deg');
  const [loopSign, setLoopSign] = useState<1 | -1>(1);
  const [label, setLabel] = useState<string>('');
  const [vinText, setVinText] = useState<string>('');
  const [voutText, setVoutText] = useState<string>('');
  const [ioutText, setIoutText] = useState<string>('');
  const [format, setFormat] = useState<'json' | 'csv'>('csv');
  const [pasteText, setPasteText] = useState<string>('');
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const buildOpCondition = (): SweepOperatingCondition | undefined => {
    const op: SweepOperatingCondition = {};
    const vin = Number(vinText);
    const vout = Number(voutText);
    const iout = Number(ioutText);
    if (vinText.trim() && Number.isFinite(vin)) op.vinV = vin;
    if (voutText.trim() && Number.isFinite(vout)) op.voutV = vout;
    if (ioutText.trim() && Number.isFinite(iout)) op.ioutA = iout;
    return Object.keys(op).length > 0 ? op : undefined;
  };

  const handleFileChange: React.ChangeEventHandler<HTMLInputElement> = async (e) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    const text = await file.text();
    const detectedFormat = file.name.toLowerCase().endsWith('.json') ? 'json' : 'csv';
    onImportCurve({
      contentText: text,
      format: detectedFormat,
      sourceKind,
      label: label.trim() || file.name,
      frequencyUnit: freqUnit,
      phaseUnit,
      loopSign,
      operatingCondition: buildOpCondition(),
    });
  };

  const toggleFreqUnit = () => {
    const next = displayFreqUnit === 'Hz' ? 'rad/s' : 'Hz';
    setDisplayFreqUnit(next);
    if (curves.length > 0) {
      onAnalyzeOverlay(next);
    }
  };

  const chart = useMemo(() => {
    const resCurves: readonly SweepCurveResult[] = overlayResult?.curves ?? [];
    const allPoints = resCurves.flatMap((c) => [...c.points, ...(c.invalidPoints ?? [])]);
    const validPoints = allPoints.filter((p) => p.valid && p.omegaRadS > 0);

    const toDisplayFreq = (omegaRadS: number) =>
      displayFreqUnit === 'Hz' ? omegaRadS / (2 * Math.PI) : omegaRadS;

    const allDispFreqs = allPoints
      .filter((p) => p.omegaRadS > 0)
      .map((p) => toDisplayFreq(p.omegaRadS));
    const minLogF = allDispFreqs.length > 0 ? Math.floor(Math.log10(Math.min(...allDispFreqs))) : 0;
    const maxLogF = allDispFreqs.length > 0 ? Math.ceil(Math.log10(Math.max(...allDispFreqs))) : 5;
    const logSpan = Math.max(1, maxLogF - minLogF);

    let minMag = -60;
    let maxMag = 40;
    let minPhase = -270;
    let maxPhase = 90;
    if (validPoints.length > 0) {
      const mags = validPoints.map((p) => p.magDb);
      const phases = validPoints.map((p) => p.phaseDeg);
      minMag = Math.floor(Math.min(...mags, -20) / 10) * 10 - 10;
      maxMag = Math.ceil(Math.max(...mags, 10) / 10) * 10 + 10;
      minPhase = Math.floor(Math.min(...phases, -180) / 45) * 45 - 15;
      maxPhase = Math.ceil(Math.max(...phases, 0) / 45) * 45 + 15;
    }

    const svgW = 720;
    const padL = 56;
    const padR = 20;
    const plotW = svgW - padL - padR;
    const magH = 175;
    const phaseH = 175;

    const xOfOmega = (omegaRadS: number) => {
      const disp = toDisplayFreq(omegaRadS);
      return padL + ((Math.log10(Math.max(1e-12, disp)) - minLogF) / logSpan) * plotW;
    };
    const yMag = (db: number) =>
      14 + ((maxMag - db) / Math.max(1, maxMag - minMag)) * (magH - 28);
    const yPhase = (deg: number) =>
      14 + ((maxPhase - deg) / Math.max(1, maxPhase - minPhase)) * (phaseH - 28);

    const renderedCurves = resCurves.map((c, idx) => {
      const color = CURVE_COLORS[idx % CURVE_COLORS.length];
      const combinedPts = [...c.points];
      const invalidPts = [
        ...c.points.filter((p) => !p.valid),
        ...(c.invalidPoints ?? []),
      ];
      return {
        curve: c,
        color,
        magPath: buildBandAwareSvgPath(combinedPts, c.missingBands, xOfOmega, (p) => yMag(p.magDb)),
        phasePath: buildBandAwareSvgPath(
          combinedPts,
          c.missingBands,
          xOfOmega,
          (p) => yPhase(p.phaseDeg),
        ),
        invalidMarkers: invalidPts.filter((p) => p.omegaRadS > 0),
      };
    });

    const allMissingBands = resCurves.flatMap((c, idx) =>
      c.missingBands.map((b) => ({
        curveId: c.curveId,
        color: CURVE_COLORS[idx % CURVE_COLORS.length],
        x1: xOfOmega(b.startRadS),
        x2: xOfOmega(b.endRadS),
        reason: b.reason ?? 'gap',
      })),
    );

    return {
      svgW,
      padL,
      plotW,
      magH,
      phaseH,
      minLogF,
      maxLogF,
      xOfOmega,
      yMag,
      yPhase,
      yMagZero: yMag(0),
      yPhase180: yPhase(-180),
      renderedCurves,
      allMissingBands,
    };
  }, [overlayResult, displayFreqUnit]);

  const allCrossovers = useMemo(() => {
    if (!overlayResult) return [];
    return overlayResult.curves.flatMap((c) =>
      c.crossovers.map((co) => ({
        curveId: c.curveId,
        label: c.label,
        sourceKind: c.sourceKind,
        ...co,
      })),
    );
  }, [overlayResult]);

  const allInvalidPoints = useMemo(() => {
    if (!overlayResult) return [];
    return overlayResult.curves.flatMap((c) => {
      const invalids = [
        ...c.points.filter((p) => !p.valid),
        ...(c.invalidPoints ?? []),
      ];
      return invalids.map((pt) => ({
        curveId: c.curveId,
        sourceKind: c.sourceKind,
        ...pt,
      }));
    });
  }, [overlayResult]);

  return (
    <div className="a4-panel" data-testid="sweep-overlay-panel">
      {smallSignal}
      {/* Import & Controls */}
      <div className="a4-toolbar">
        <div className="toolbar-group">
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => fileInputRef.current?.click()}
            data-testid="sweep-import-file-btn"
          >
            导入 JSON / CSV 文件…
          </button>
          <input
            ref={fileInputRef}
            type="file"
            accept=".json,.csv"
            style={{ display: 'none' }}
            onChange={handleFileChange}
          />
          <button
            type="button"
            className="btn"
            disabled={!tuningResult?.continuous}
            onClick={() => onImportL0FromTuning('continuous')}
            data-testid="sweep-import-l0-btn"
          >
            导入当前 L0 连续域
          </button>
          <button
            type="button"
            className="btn"
            disabled={!tuningResult?.discrete}
            onClick={() => onImportL0FromTuning('discrete')}
            data-testid="sweep-import-l0-discrete-btn"
          >
            导入当前 L0 离散域
          </button>
        </div>

        <div className="toolbar-group">
          <button
            type="button"
            className="btn"
            onClick={toggleFreqUnit}
            data-testid="sweep-freq-unit-toggle"
          >
            频率单位：{displayFreqUnit}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={curves.length === 0}
            onClick={() => onAnalyzeOverlay(displayFreqUnit)}
            data-testid="sweep-analyze-btn"
          >
            分析叠加曲线 ({curves.length})
          </button>
          <button
            type="button"
            className="btn"
            disabled={!overlayResult}
            onClick={() => onExportReport('json')}
            data-testid="sweep-export-json-btn"
          >
            导出 JSON
          </button>
          <button
            type="button"
            className="btn"
            disabled={!overlayResult}
            onClick={() => onExportReport('markdown')}
            data-testid="sweep-export-md-btn"
          >
            导出 MD
          </button>
          <button
            type="button"
            className="btn"
            disabled={!overlayResult}
            onClick={() => onExportReport('html')}
            data-testid="sweep-export-html-btn"
          >
            导出 HTML
          </button>
        </div>
      </div>

      {/* Inline Curve Import Bar */}
      <details className="a3-card">
        <summary className="panel-title" style={{ cursor: 'pointer' }}>
          曲线导入溯源与文本粘贴选项
        </summary>
        <p data-testid="sweep-c4-help">
          桌面端支持直接导入 ddea sweep 输出、ddea.response/1 或单条 C4 频响 JSON。
          L1 请导入运行目录内的 manifest.json，外部仪器记录支持 ddea.external-sweep/1。
          这些文件和 C4 记录使用自带的来源、工况、单位和方向。固定对象软件注入单独标为软件频响。
          只有环路返回比参与裕度计算。样机记录的来源、校准和不确定度仍需核实。
        </p>
        <div className="a4-form-grid">
          <label className="tuning-ctl">
            <span>来源类型（溯源）</span>
            <select
              className="a3-input a3-input-sm"
              value={sourceKind}
              onChange={(e) => setSourceKind(e.target.value as SweepSourceKind)}
              data-testid="sweep-source-kind-select"
            >
              <option value="L0_analytical">L0_analytical（解析计算）</option>
              <option value="L1_injection">L1_injection（开关注入扫频）</option>
              <option value="software">software（外部软件频响）</option>
              <option value="prototype_measured">prototype_measured（样机实测）</option>
            </select>
          </label>
          <label className="tuning-ctl">
            <span>曲线名称</span>
            <input
              type="text"
              className="a3-input a3-input-sm"
              placeholder="例如：实验室 VNA 第 1 组"
              value={label}
              onChange={(e) => setLabel(e.target.value)}
            />
          </label>
          <label className="tuning-ctl">
            <span>输入频率单位</span>
            <select
              className="a3-input a3-input-sm"
              value={freqUnit}
              onChange={(e) => setFreqUnit(e.target.value as 'Hz' | 'rad/s')}
            >
              <option value="Hz">Hz</option>
              <option value="rad/s">rad/s</option>
            </select>
          </label>
          <label className="tuning-ctl">
            <span>输入相位单位</span>
            <select
              className="a3-input a3-input-sm"
              value={phaseUnit}
              onChange={(e) => setPhaseUnit(e.target.value as 'deg' | 'rad')}
            >
              <option value="deg">度 (deg)</option>
              <option value="rad">弧度 (rad)</option>
            </select>
          </label>
          <label className="tuning-ctl">
            <span>环路符号</span>
            <select
              className="a3-input a3-input-sm"
              value={String(loopSign)}
              onChange={(e) => setLoopSign(Number(e.target.value) === -1 ? -1 : 1)}
            >
              <option value="1">+1（标准）</option>
              <option value="-1">-1（180° 归一化）</option>
            </select>
          </label>
          <label className="tuning-ctl">
            <span>Vin / Vout / Iout</span>
            <div className="inline-add-row">
              <input
                type="text"
                className="a3-input a3-input-xs"
                placeholder="Vin"
                value={vinText}
                onChange={(e) => setVinText(e.target.value)}
              />
              <input
                type="text"
                className="a3-input a3-input-xs"
                placeholder="Vout"
                value={voutText}
                onChange={(e) => setVoutText(e.target.value)}
              />
              <input
                type="text"
                className="a3-input a3-input-xs"
                placeholder="Iout"
                value={ioutText}
                onChange={(e) => setIoutText(e.target.value)}
              />
            </div>
          </label>
        </div>
        <div className="inline-add-row">
          <select
            className="a3-input a3-input-xs"
            data-testid="sweep-paste-format"
            value={format}
            onChange={(e) => setFormat(e.target.value as 'json' | 'csv')}
          >
            <option value="csv">CSV</option>
            <option value="json">JSON</option>
          </select>
          <textarea
            className="cblock-header-textarea"
            style={{ minHeight: 72 }}
            placeholder="请粘贴 CSV（freq_hz,mag_db,phase_deg,...）或 JSON 扫频曲线数据…"
            value={pasteText}
            onChange={(e) => setPasteText(e.target.value)}
            data-testid="sweep-paste-textarea"
          />
          <button
            type="button"
            className="btn btn-primary"
            disabled={!pasteText.trim()}
            onClick={() => {
              onImportCurve({
                contentText: pasteText,
                format,
                sourceKind,
                label: label.trim() || undefined,
                frequencyUnit: freqUnit,
                phaseUnit,
                loopSign,
                operatingCondition: buildOpCondition(),
              });
            }}
            data-testid="sweep-import-paste-btn"
          >
            导入文本
          </button>
        </div>
      </details>

      {(importDiagnostics.length > 0 || !!overlayResult?.diagnostics.length) && (
        <div className="error-banner" data-testid="sweep-import-diagnostics">
          {[...importDiagnostics, ...(overlayResult?.diagnostics ?? [])].map((d, i) => (
            <div key={i}>
              <code>{d.code ?? 'sweep'}</code>：{d.message}
            </div>
          ))}
        </div>
      )}

      {reportExportStatus && (
        <div
          className={reportExportStatus.ok ? 'preservation-banner' : 'error-banner'}
          data-testid="sweep-export-status"
        >
          {reportExportStatus.message}
          {reportExportStatus.outputPath ? `（${reportExportStatus.outputPath}）` : ''}
        </div>
      )}

      {/* Loaded Curves Provenance List */}
      <div className="a4-section">
        <div className="panel-title">已加载曲线 ({curves.length})</div>
        {curves.length === 0 ? (
          <div className="empty-hint">
            请导入 L0 解析、L1 注入扫频或样机实测数据，以进行多源叠加与相位/增益裕度对比。
          </div>
        ) : (
          <table className="data-table" data-testid="sweep-curves-table">
            <thead>
              <tr>
                <th>名称</th>
                <th>数据来源</th>
                <th>点数</th>
                <th>单位 / 符号</th>
                <th>工况条件</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {curves.map((c, idx) => (
                <tr key={c.curveId} data-source-kind={c.sourceKind}>
                  <td>
                    <span
                      className="color-swatch"
                      style={{
                        display: 'inline-block',
                        marginRight: 6,
                        backgroundColor: CURVE_COLORS[idx % CURVE_COLORS.length],
                      }}
                    />
                    {c.label}
                  </td>
                  <td>
                    <span className={`badge ${sourceKindBadgeClass(c.sourceKind)}`}>
                      {sourceKindLabel(c.sourceKind, c.operatingCondition)}
                    </span>
                  </td>
                  <td>{c.points.length}</td>
                  <td>
                    {c.frequencyUnit}, {c.phaseUnit}, 符号={c.loopSign ?? 1}
                  </td>
                  <td>{conditionText(c.operatingCondition)}</td>
                  <td>
                    <button
                      type="button"
                      className="btn btn-xs"
                      onClick={() => onRemoveCurve(c.curveId)}
                    >
                      移除
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      {overlayResult?.comparisons?.map(pair => <SweepComparisonTable
        key={JSON.stringify([pair.runId, pair.externalId])} pair={pair} unit={displayFreqUnit} />)}
      {/* Dual-Band Gap-Aware Bode Charts */}
      {overlayResult && (
        <div className="tuning-grid">
          <div className="bode-charts-col">
            <div className="bode-legend">
              {chart.renderedCurves.map((rc) => (
                <span key={rc.curve.curveId} className="legend-item">
                  <span
                    className="legend-line"
                    style={{ borderColor: rc.color, borderTopStyle: 'solid' }}
                  />
                  {rc.curve.label} [{sourceKindLabel(rc.curve.sourceKind, rc.curve.operatingCondition)}]
                </span>
              ))}
              {chart.allMissingBands.length > 0 && (
                <span className="legend-item">
                  <span className="badge badge-incomplete">
                    {chart.allMissingBands.length} 个缺失频段（不插值）
                  </span>
                </span>
              )}
              {allInvalidPoints.length > 0 && (
                <span className="legend-item">
                  <span className="badge badge-error">
                    × {allInvalidPoints.length} 个无效点已从裕度计算排除
                  </span>
                </span>
              )}
            </div>

            {/* Magnitude SVG */}
            <svg
              className="bode-svg"
              viewBox={`0 0 ${chart.svgW} ${chart.magH}`}
              role="img"
              aria-label="扫频叠加幅频图 (dB)"
              data-testid="sweep-mag-svg"
            >
              <rect
                x={chart.padL}
                y={10}
                width={chart.plotW}
                height={chart.magH - 20}
                fill="#090d14"
                stroke="#1e293b"
              />
              {chart.allMissingBands.map((b, i) => (
                <rect
                  key={`mb-mag-${i}`}
                  data-testid="sweep-missing-band"
                  x={Math.min(b.x1, b.x2)}
                  y={10}
                  width={Math.max(2, Math.abs(b.x2 - b.x1))}
                  height={chart.magH - 20}
                  fill="rgba(250, 204, 21, 0.12)"
                  stroke="#facc15"
                  strokeDasharray="3 3"
                  strokeWidth={0.8}
                />
              ))}
              {Array.from(
                { length: chart.maxLogF - chart.minLogF + 1 },
                (_, idx) => chart.minLogF + idx,
              ).map((exp) => {
                const omega =
                  displayFreqUnit === 'Hz' ? 2 * Math.PI * 10 ** exp : 10 ** exp;
                const x = chart.xOfOmega(omega);
                return (
                  <g key={exp}>
                    <line
                      x1={x}
                      y1={10}
                      x2={x}
                      y2={chart.magH - 10}
                      stroke="#172030"
                      strokeWidth={1}
                    />
                    <text
                      x={x}
                      y={chart.magH - 1}
                      fill="#94a3b8"
                      fontSize="9"
                      textAnchor="middle"
                    >
                      1e{exp} {displayFreqUnit}
                    </text>
                  </g>
                );
              })}
              <line
                x1={chart.padL}
                y1={chart.yMagZero}
                x2={chart.padL + chart.plotW}
                y2={chart.yMagZero}
                stroke="#334155"
                strokeDasharray="3 3"
              />
              <text
                x={chart.padL - 6}
                y={chart.yMagZero + 3}
                fill="#94a3b8"
                fontSize="9"
                textAnchor="end"
              >
                0 dB
              </text>
              {chart.renderedCurves.map((rc) => (
                <g key={`mag-${rc.curve.curveId}`}>
                  {rc.magPath && (
                    <path
                      d={rc.magPath}
                      fill="none"
                      stroke={rc.color}
                      strokeWidth={2}
                      data-testid={`sweep-mag-path-${rc.curve.curveId}`}
                    />
                  )}
                  {rc.invalidMarkers.map((pt, i) => {
                    const x = chart.xOfOmega(pt.omegaRadS);
                    const y = Number.isFinite(pt.magDb) ? chart.yMag(pt.magDb) : chart.magH - 16;
                    if (!Number.isFinite(x) || !Number.isFinite(y)) return null;
                    return (
                      <g key={`inv-mag-${i}`} data-testid="sweep-invalid-point">
                        <title>{`${formatInvalidReason(pt.invalidReason)}（不参与分析）`}</title>
                        <circle
                          cx={x}
                          cy={y}
                          r={4}
                          fill="#090d14"
                          stroke="#f87171"
                          strokeWidth={1.5}
                        />
                        <line x1={x - 3} y1={y - 3} x2={x + 3} y2={y + 3} stroke="#f87171" strokeWidth={1.2} />
                        <line x1={x - 3} y1={y + 3} x2={x + 3} y2={y - 3} stroke="#f87171" strokeWidth={1.2} />
                      </g>
                    );
                  })}
                </g>
              ))}
            </svg>

            {/* Phase SVG */}
            <svg
              className="bode-svg"
              viewBox={`0 0 ${chart.svgW} ${chart.phaseH}`}
              role="img"
              aria-label="扫频叠加相频图 (°)"
              data-testid="sweep-phase-svg"
            >
              <rect
                x={chart.padL}
                y={10}
                width={chart.plotW}
                height={chart.phaseH - 20}
                fill="#090d14"
                stroke="#1e293b"
              />
              {chart.allMissingBands.map((b, i) => (
                <rect
                  key={`mb-phase-${i}`}
                  x={Math.min(b.x1, b.x2)}
                  y={10}
                  width={Math.max(2, Math.abs(b.x2 - b.x1))}
                  height={chart.phaseH - 20}
                  fill="rgba(250, 204, 21, 0.12)"
                  stroke="#facc15"
                  strokeDasharray="3 3"
                  strokeWidth={0.8}
                />
              ))}
              <line
                x1={chart.padL}
                y1={chart.yPhase180}
                x2={chart.padL + chart.plotW}
                y2={chart.yPhase180}
                stroke="#334155"
                strokeDasharray="3 3"
              />
              <text
                x={chart.padL - 6}
                y={chart.yPhase180 + 3}
                fill="#94a3b8"
                fontSize="9"
                textAnchor="end"
              >
                -180°
              </text>
              {chart.renderedCurves.map((rc) => (
                <g key={`phase-${rc.curve.curveId}`}>
                  {rc.phasePath && (
                    <path
                      d={rc.phasePath}
                      fill="none"
                      stroke={rc.color}
                      strokeWidth={2}
                      data-testid={`sweep-phase-path-${rc.curve.curveId}`}
                    />
                  )}
                  {rc.invalidMarkers.map((pt, i) => {
                    const x = chart.xOfOmega(pt.omegaRadS);
                    const y = Number.isFinite(pt.phaseDeg) ? chart.yPhase(pt.phaseDeg) : chart.phaseH - 16;
                    if (!Number.isFinite(x) || !Number.isFinite(y)) return null;
                    return (
                      <g key={`inv-ph-${i}`}>
                        <title>{`${formatInvalidReason(pt.invalidReason)}（不参与分析）`}</title>
                        <circle
                          cx={x}
                          cy={y}
                          r={4}
                          fill="#090d14"
                          stroke="#f87171"
                          strokeWidth={1.5}
                        />
                      </g>
                    );
                  })}
                </g>
              ))}
            </svg>
          </div>

          {/* Right column: Crossovers (mod 360°) & Invalid Points Table */}
          <div className="bode-metrics-col">
            <div className="a3-card">
              <div className="panel-title">穿越点与模 360° 裕度</div>
              {allCrossovers.length === 0 ? (
                <div className="empty-hint">连续有效频段内未检测到穿越点。</div>
              ) : (
                <table className="data-table" data-testid="sweep-crossovers-table">
                  <thead>
                    <tr>
                      <th>曲线</th>
                      <th>类型</th>
                      <th>频率 ({displayFreqUnit})</th>
                      <th>PM (°)</th>
                      <th>GM (dB)</th>
                    </tr>
                  </thead>
                  <tbody>
                    {allCrossovers.map((co, i) => {
                      const fVal = displayFreqUnit === 'Hz' ? co.freqHz : co.omegaRadS;
                      return (
                        <tr key={i}>
                          <td>{co.label}</td>
                          <td>{co.kind === 'gain_0db' ? '0 dB 交越' : co.kind === 'phase_neg180' ? '−180° 交越' : co.kind}</td>
                          <td>
                            {typeof fVal === 'number' && Number.isFinite(fVal)
                              ? fVal.toPrecision(4)
                              : '—'}
                          </td>
                          <td>
                            {typeof co.phaseMarginDeg === 'number' &&
                            Number.isFinite(co.phaseMarginDeg)
                              ? co.phaseMarginDeg.toFixed(2)
                              : '—'}
                          </td>
                          <td>
                            {typeof co.gainMarginDb === 'number' &&
                            Number.isFinite(co.gainMarginDb)
                              ? co.gainMarginDb.toFixed(2)
                              : '—'}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )}
            </div>

            {allInvalidPoints.length > 0 && (
              <div className="a3-card">
                <div className="panel-title">已排除的无效点 ({allInvalidPoints.length})</div>
                <table className="data-table" data-testid="sweep-invalid-table">
                  <thead>
                    <tr>
                      <th>曲线</th>
                      <th>频率 ({displayFreqUnit})</th>
                      <th>原因</th>
                    </tr>
                  </thead>
                  <tbody>
                    {allInvalidPoints.map((pt, i) => {
                      const fVal = displayFreqUnit === 'Hz' ? pt.freqHz : pt.omegaRadS;
                      return (
                        <tr key={i}>
                          <td>{pt.curveId}</td>
                          <td>
                            {typeof fVal === 'number' && Number.isFinite(fVal)
                              ? fVal.toPrecision(4)
                              : '—'}
                          </td>
                          <td className="sev-warning">{formatInvalidReason(pt.invalidReason)}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
};
