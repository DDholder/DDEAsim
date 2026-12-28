import React, { useEffect, useMemo, useState } from 'react';
import { canonicalJson, type SchematicDocument } from '@ddea/canvas';
import type {
  BodePoint,
  HostTuningAnalyzeRequest,
  TuningAnalyzeResult,
} from '../bridge.js';
import { buckDesign } from '../tuningAdapter.js';
import { tuningPreview, type TuningEdit } from '../controlTuning.js';
import { useControlLoop } from './ControlLoopForm.js';
import { jointDesign, type JointAnalysis, type JointTarget } from '../jointTuning.js';

export interface TuningBodePanelProps {
  document: SchematicDocument;
  selectedIds: readonly string[];
  result: TuningAnalyzeResult | null;
  circuitRequest?: HostTuningAnalyzeRequest;
  onAnalyze: (request: HostTuningAnalyzeRequest, target?: JointTarget) => void;
  joint?: JointAnalysis;
  analyzedJoint?: JointTarget;
  request?: HostTuningAnalyzeRequest;
  digest?: string;
  stale?: boolean;
  onApply?: (edit: TuningEdit) => void;
  onUndo?: () => void;
  onHighlightLoopNodes?: (nodeIds: string[]) => void;
}

type PresetSource = 'joint' | 'circuit' | 'subgraph' | 'v07_first_order' | 'buck_l0' | 'buck_c3';

function requestSource(request?: HostTuningAnalyzeRequest): PresetSource {
  if (request?.buckDesign) return request.buckDesign.derivative ? 'buck_c3' : 'buck_l0';
  if (request?.plant?.kind === 'buckAverage') return 'circuit';
  return request?.plant?.kind === 'firstOrder' ? 'v07_first_order' : 'subgraph';
}

function formatNum(v: number | null | undefined, digits = 3): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return '—';
  return v.toPrecision(digits);
}

function buildSvgPolyline(
  points: BodePoint[],
  xOf: (omega: number) => number,
  yOf: (val: number) => number,
  accessor: (p: BodePoint) => number,
): string {
  const segments: string[] = [];
  let active = false;
  for (const pt of points) {
    if (!pt.valid || pt.omegaRadS <= 0 || !Number.isFinite(accessor(pt))) {
      active = false;
      continue;
    }
    const x = xOf(pt.omegaRadS);
    const y = yOf(accessor(pt));
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      active = false;
      continue;
    }
    segments.push(`${active ? 'L' : 'M'}${x.toFixed(1)},${y.toFixed(1)}`);
    active = true;
  }
  return segments.join(' ');
}

export const TuningBodePanel: React.FC<TuningBodePanelProps> = ({
  document,
  selectedIds,
  result: reply,
  request,
  digest,
  joint,
  analyzedJoint,
  stale,
  circuitRequest,
  onAnalyze,
  onApply,
  onUndo,
  onHighlightLoopNodes,
}) => {
  const circuitPlant = circuitRequest?.plant?.kind === 'buckAverage' ? circuitRequest.plant : undefined;
  const [preset, setPreset] = useState<PresetSource>(joint && (!request || analyzedJoint) ? 'joint' : circuitPlant ? 'circuit' : requestSource(request));
  const [draft, setDraft] = useState<Record<string, string>>(() => {
    const design = analyzedJoint && request?.buckDesign;
    if (!design) return {};
    const derivative = design.derivative as { kd: number; filter_rad_s: number } | undefined;
    return { kp: String(design.kp), ki: String(design.ki), ...(derivative && {
      kd: String(derivative.kd), filterRadS: String(derivative.filter_rad_s),
    }) };
  });
  const target = joint?.target;
  const jointValues = Object.fromEntries(Object.entries(target?.values ?? {}).map(([key, initial]) =>
    [key, key in draft ? draft[key].trim() ? Number(draft[key]) : NaN : initial]));
  const design = target && jointDesign(target, jointValues, analyzedJoint && request?.buckDesign?.omega_rad_s as number[] | undefined);
  const loop = useControlLoop(document, selectedIds, request);
  const [response, setResponse] = useState<'returnRatio' | 'plant' | 'closedLoop'>('returnRatio');
  const previousDesign = request?.buckDesign?.derivative ? undefined : request?.buckDesign;
  const [method, setMethod] = useState<'zoh' | 'tustin'>(previousDesign?.method === 'tustin' || request?.method?.kind === 'tustin' ? 'tustin' : 'zoh');
  const [tsText, setTsText] = useState(String(request?.ts ?? 0.0001));
  const [prewarpText, setPrewarpText] = useState(String(previousDesign?.prewarp_rad_s ??
    (request?.method?.kind === 'tustin' ? request.method.prewarpRadS : null) ?? ''));
  const [windowText, setWindowText] = useState(String((previousDesign?.multirate as { window_s?: number })?.window_s ?? request?.multirate?.windowS ?? 0.001));
  const [kpText, setKpText] = useState(String(previousDesign?.kp ?? 0.02));
  const [kiText, setKiText] = useState(String(previousDesign?.ki ?? 10));
  const [compileErrors, setCompileErrors] = useState<string[]>([]);
  useEffect(() => {
    if (circuitRequest?.plant?.kind === 'buckAverage') {
      setPreset('circuit');
      setCompileErrors([]);
    } else {
      setPreset(source => source === 'circuit' ? 'subgraph' : source);
    }
  }, [circuitRequest]);
  const isBuck = preset === 'buck_l0' || preset === 'buck_c3';
  const prewarp = prewarpText.trim() && method === 'tustin' ? Number(prewarpText) : undefined;
  const piDesign = buckDesign({
    kp: kpText.trim() ? Number(kpText) : NaN,
    ki: kiText.trim() ? Number(kiText) : NaN,
    method, prewarpRadS: prewarp, windowS: Number(windowText),
  });
  const changed = !!request && (preset !== (analyzedJoint ? 'joint' : requestSource(request)) ||
    (preset === 'joint' && (target?.planDigest !== analyzedJoint?.planDigest || canonicalJson(design) !== canonicalJson(request.buckDesign))) ||
    (preset === 'subgraph' && canonicalJson(loop.compiled.request) !== canonicalJson(request)) ||
    (preset === 'buck_l0' && canonicalJson(piDesign) !== canonicalJson(request.buckDesign)) ||
    (preset === 'v07_first_order' && (Number(tsText) !== request.ts || method !== request.method?.kind ||
      Number(windowText) !== request.multirate?.windowS ||
      (method === 'tustin' && request.method?.kind === 'tustin' && prewarp !== request.method.prewarpRadS))));
  const current = !changed && !stale && !compileErrors.length && reply?.requestId === request?.requestId ? reply : null;
  const result = current?.ok === false ? null : current;
  const preview = useMemo(() => result && request && (request.buckDesign || request.loopSelection)
    ? tuningPreview(document, request, result, digest ?? '', analyzedJoint) : null, [document, request, result, digest, analyzedJoint]);
  const edit = preview?.edit;
  const curves = result?.responses?.[response] ?? result;
  const margins = result?.responses ? { continuous: curves?.continuous?.margins, discrete: curves?.discrete?.margins } : result?.margins;

  const handleRunAnalyze = () => {
    if (preset === 'joint') {
      if (!target || !design) return setCompileErrors([joint?.error ?? '请重新预检。']);
      if (!Object.values(jointValues).every(Number.isFinite) || (target.kind === 'PID' && jointValues.filterRadS <= 0)) {
        return setCompileErrors(['请填写有限的增益和正的微分滤波角频率。']);
      }
      setCompileErrors([]);
      onAnalyze({ requestId: crypto.randomUUID(), buckDesign: design }, target);
      return;
    }
    if (preset === 'subgraph') {
      if (!loop.compiled.request) return setCompileErrors([loop.compiled.error]);
      setCompileErrors([]);
      onAnalyze({ ...loop.compiled.request, requestId: crypto.randomUUID() });
      return;
    }
    if (preset === 'circuit') {
      if (circuitRequest) onAnalyze(circuitRequest);
      return;
    }
    const ts = Number(tsText);
    const windowS = Number(windowText);
    if (preset === 'buck_c3') {
      setCompileErrors([]);
      onAnalyze({ requestId: crypto.randomUUID(), buckDesign: buckDesign() });
      return;
    }
    if (!(windowS > 0 && Number.isFinite(windowS)) || (!isBuck && !(ts > 0 && Number.isFinite(ts))) ||
        (prewarp !== undefined && !(Number.isFinite(prewarp) && prewarp > 0))) {
      setCompileErrors(['采样周期、统计窗口及可选预畸变频率必须为正有限数值。']);
      return;
    }

    if (preset === 'v07_first_order') {
      const req: HostTuningAnalyzeRequest = {
        requestId: crypto.randomUUID(),
        plant: { kind: 'firstOrder', gain: 1.0, tau: 0.001 },
        ts,
        method:
          method === 'tustin'
            ? { kind: 'tustin', ...(prewarp !== undefined ? { prewarpRadS: prewarp } : {}) }
            : { kind: 'zoh' },
        omegaRadS: Array.from({ length: 121 }, (_, i) => 10 ** ((6 * i) / 120)),
        multirate: {
          windowS,
          rates: [{ id: 'inner', periodS: 1e-5 }, { id: 'outer', periodS: 2e-4 }],
        },
      };
      setCompileErrors([]);
      onAnalyze(req);
      return;
    }

    if (preset === 'buck_l0') {
      if (!Number.isFinite(piDesign.kp) || !Number.isFinite(piDesign.ki)) {
        setCompileErrors(['请输入有限的 PI 增益数值。']);
        return;
      }
      setCompileErrors([]);
      onAnalyze({ requestId: crypto.randomUUID(), buckDesign: piDesign });
      return;
    }
  };

  const chart = useMemo(() => {
    const contPts = curves?.continuous?.points ?? [];
    const discPts = curves?.discrete?.points ?? [];
    const allValid = [...contPts, ...discPts].filter((p) => p.valid && p.omegaRadS > 0);
    const allOmega = [...contPts, ...discPts].filter((p) => p.omegaRadS > 0).map((p) => p.omegaRadS);

    const minLogW = allOmega.length > 0 ? Math.floor(Math.log10(Math.min(...allOmega))) : 0;
    const maxLogW = allOmega.length > 0 ? Math.ceil(Math.log10(Math.max(...allOmega))) : 6;
    const logSpan = Math.max(1, maxLogW - minLogW);

    let minMag = -60;
    let maxMag = 40;
    let minPhase = -225;
    let maxPhase = 45;
    if (allValid.length > 0) {
      const mags = allValid.map((p) => p.gainDb);
      const phases = allValid.map((p) => p.phaseDeg);
      minMag = Math.floor(Math.min(...mags, -20) / 10) * 10 - 10;
      maxMag = Math.ceil(Math.max(...mags, 10) / 10) * 10 + 10;
      minPhase = Math.floor(Math.min(...phases, -180) / 45) * 45 - 15;
      maxPhase = Math.ceil(Math.max(...phases, 0) / 45) * 45 + 15;
    }

    const svgW = 680;
    const padL = 52;
    const padR = 20;
    const plotW = svgW - padL - padR;

    const xOf = (omega: number) =>
      padL + ((Math.log10(omega) - minLogW) / logSpan) * plotW;

    const magH = 165;
    const phaseH = 165;
    const yMag = (db: number) =>
      14 + ((maxMag - db) / Math.max(1, maxMag - minMag)) * (magH - 28);
    const yPhase = (deg: number) =>
      14 + ((maxPhase - deg) / Math.max(1, maxPhase - minPhase)) * (phaseH - 28);

    const nyquistRadS = curves?.discrete?.nyquistRadS ?? null;
    const nyquistX =
      nyquistRadS && nyquistRadS > 0 && Math.log10(nyquistRadS) >= minLogW && Math.log10(nyquistRadS) <= maxLogW
        ? xOf(nyquistRadS)
        : null;

    return {
      svgW,
      padL,
      plotW,
      magH,
      phaseH,
      minLogW,
      maxLogW,
      minMag,
      maxMag,
      minPhase,
      maxPhase,
      nyquistRadS,
      nyquistX,
      contMagPath: buildSvgPolyline(contPts, xOf, yMag, (p) => p.gainDb),
      discMagPath: buildSvgPolyline(discPts, xOf, yMag, (p) => p.gainDb),
      contPhasePath: buildSvgPolyline(contPts, xOf, yPhase, (p) => p.phaseDeg),
      discPhasePath: buildSvgPolyline(discPts, xOf, yPhase, (p) => p.phaseDeg),
      yMagZero: yMag(0),
      yPhase180: yPhase(-180),
      xOf,
    };
  }, [curves]);

  const diagnostics = current?.diagnostics ?? [];

  return (
    <div className="tuning-panel" data-testid="tuning-bode-panel">
      <div className="tuning-toolbar">
        <label className="tuning-ctl">
          <span>分析来源</span>
          <select
            className="a3-input a3-input-sm"
            data-testid="tuning-source"
            value={preset}
            onChange={(e) => { setPreset(e.target.value as PresetSource); setCompileErrors([]); }}
          >
            {circuitPlant && <option value="circuit">电路快照 · Buck L0 功率级</option>}
            {joint && <option value="joint">联合实验 · 当前控制实例与 Buck L0</option>}
            <option value="subgraph">控制画布 · 实际有向环路</option>
            <option value="v07_first_order">示例 · V07 一阶惯性（K=1，τ=1ms）</option>
            <option value="buck_l0">示例 · Buck L0 平均模型 + PI</option>
            <option value="buck_c3">示例 · C3 Buck PID · CLI 参考</option>
          </select>
        </label>

        {preset === 'buck_l0' && <>
          <label className="tuning-ctl">
            <span>Kp (1/V)</span>
            <input className="a3-input a3-input-sm" data-testid="tuning-kp" value={kpText} onChange={(e) => setKpText(e.target.value)} />
          </label>
          <label className="tuning-ctl">
            <span>Ki (1/V·s)</span>
            <input className="a3-input a3-input-sm" data-testid="tuning-ki" value={kiText} onChange={(e) => setKiText(e.target.value)} />
          </label>
        </>}
        {preset === 'joint' ? target ? <>
          <div className="tuning-ctl" data-testid="joint-tuning-target" data-instance={target.instanceId} data-plan-digest={target.planDigest}>
            <span>{target.instanceId} / {target.controller} · {target.kind} · {target.c3 ? 'C3' : '逐拍先积分'}</span>
            <span>参考 {target.reference} V · 反馈 {target.feedback} · {target.driver} · {String(target.design.switching_hz)} Hz</span>
            <span>控制计划 {target.controlDigest.slice(0, 16)} · 阶跃前工作点 · 未饱和等效</span>
          </div>
          {Object.entries(target.values).map(([key, initial]) => <label key={key} className="tuning-ctl">
            <span>{key === 'filterRadS' ? '微分滤波（rad/s）' : 'C3 · ' + key}</span>
            <input className="a3-input a3-input-sm" data-testid={`tuning-${key}`} value={draft[key] ?? String(initial)}
              onChange={e => setDraft({ ...draft, [key]: e.target.value })} />
          </label>)}
          <button type="button" className="btn" onClick={() => setDraft({})}>还原为实例参数</button>
        </> : <span className="empty-hint" data-testid="joint-tuning-issue">{joint?.error}</span>
        : preset === 'subgraph' ? loop.fields : preset === 'circuit' && circuitPlant ? (
          <div className="tuning-ctl" data-testid="tuning-circuit-summary">
            <span>理想 Buck · 占空比 → 输出电压（不含 PI） · 阶跃前负载</span>
            <span>输入 {circuitPlant.vin} V · 电感 {circuitPlant.l} H · 电容 {circuitPlant.c} F · 负载 {circuitPlant.rLoad} Ω</span>
            <span>占空比（电容初始电压 / 输入电压）{circuitPlant.duty} · 开关频率 {circuitPlant.switchingHz} Hz · {circuitRequest?.method?.kind === 'tustin' ? 'Tustin' : 'ZOH'} 采样周期 {circuitRequest?.ts} s</span>
          </div>
        ) : preset === 'buck_c3' ? <span>PID · Tustin · ωp = 1000 rad/s · Ts = 10 µs</span> : <>
        <label className="tuning-ctl">
          <span>离散化方法</span>
          <select
            className="a3-input a3-input-sm"
            value={method}
            onChange={(e) => setMethod(e.target.value as 'zoh' | 'tustin')}
          >
            <option value="zoh">ZOH（零阶保持）</option>
            <option value="tustin">Tustin（双线性变换）</option>
          </select>
        </label>

        <label className="tuning-ctl">
          <span>Ts (s)</span>
          <input
            type="text"
            className="a3-input a3-input-sm"
            value={isBuck ? '0.00001' : tsText}
            readOnly={isBuck}
            onChange={(e) => setTsText(e.target.value)}
          />
        </label>

        {method === 'tustin' && (
          <label className="tuning-ctl">
            <span>预畸变 ωp (rad/s)</span>
            <input
              type="text"
              className="a3-input a3-input-sm"
              placeholder="可选"
              value={prewarpText}
              onChange={(e) => setPrewarpText(e.target.value)}
            />
          </label>
        )}

        <label className="tuning-ctl">
          <span>多速率窗口 (s)</span>
          <input
            type="text"
            className="a3-input a3-input-sm"
            value={windowText}
            onChange={(e) => setWindowText(e.target.value)}
          />
        </label>
        </>}

        <button
          type="button"
          className="btn btn-primary"
          onClick={handleRunAnalyze}
          disabled={preset === 'joint' && !target}
          data-testid="tuning-analyze-btn"
        >
          {preset === 'circuit' ? '重新分析该快照' : '分析波特图与环路'}
        </button>
        {onUndo && <button type="button" className="btn" data-testid="tuning-undo" onClick={onUndo}>撤销整定</button>}
      </div>

      {(stale || (changed && reply)) && <div className="badge badge-incomplete" data-testid="tuning-stale">
        工程、选定环路或参数已变化，原结果已过期。请重新分析。
      </div>}
      {preset === 'buck_l0' && <div data-testid="tuning-l1-summary" className="empty-hint">
        {edit ? 'L1 先执行积分，映射只在未饱和时等效。' : '请先分析兼容的未饱和 PI 参数以推导 L1 增益。'}
        {!onApply && ' 请打开含兼容 PI 控制器的可编辑电路工程以应用参数。'}
      </div>}
      {result?.parameterVersion && <div className="tuning-toolbar" data-testid="tuning-version">
        {result.responses && <>
          <label className="tuning-ctl">响应类型
            <select className="a3-input" data-testid="tuning-response" value={response} onChange={e => setResponse(e.target.value as typeof response)}>
              <option value="returnRatio">返回比</option><option value="plant">对象频响</option><option value="closedLoop">闭环响应</option>
            </select>
          </label>
          {!!result.pathIds?.length && <button type="button" className="btn" data-testid="tuning-highlight"
            onClick={() => onHighlightLoopNodes?.(result.pathIds!)}>定位环路 · {result.pathIds.join('、')}</button>}
        </>}
        <span className="empty-hint" title={result.parameterVersion}>参数版本 {result.parameterVersion.slice(0, 16)}</span>
        {preview?.error && <span className="empty-hint" data-testid="tuning-apply-reason">{preview.error}</span>}
        {edit && <div data-testid="tuning-diff" className="tuning-draft">
          <strong>{edit.kind === 'component' ? '控制器' : '实例覆盖'} {edit.target}</strong>
          {Object.entries(edit.patch).map(([key, value]) => <span key={key} data-parameter={key}>
            {key} {edit.before[key] ?? '未覆盖'} → {value}
          </span>)}
        </div>}
        {(preset === 'buck_l0' || preset === 'subgraph' || preset === 'joint') && <button type="button" className="btn"
          data-testid={preset === 'subgraph' ? 'tuning-apply-controller' : 'tuning-apply-l1'}
          disabled={!edit || !onApply} onClick={() => edit && onApply?.(edit)}>
          {preset === 'joint' ? '应用到当前 L1 实例' : preset === 'buck_l0' ? '应用 PI 到 L1' : '应用到所选控制器'}
        </button>}
      </div>}

      {(compileErrors.length > 0 || diagnostics.length > 0) && (
        <div className="error-banner" data-testid="tuning-diagnostics">
          {compileErrors.map((msg, i) => <div key={i}>{msg}</div>)}
          {diagnostics.map((item, i) => {
            const id = item.componentId ?? item.signalId;
            return <div key={i}>
              [{item.code}] {item.message} {item.suggestion}
              {id && document.components?.some(part => part.id === id) && <button type="button" className="btn" data-testid="tuning-focus-diagnostic"
                onClick={() => onHighlightLoopNodes?.([id])}>定位 {id}</button>}
            </div>;
          })}
        </div>
      )}

      {!result ? (
        <div className="empty-hint tuning-placeholder">
          {preset === 'circuit' ? '正在等待桌面宿主返回 Buck 功率级的 L0 分析结果。' : (
            <>点击<strong>分析波特图与环路</strong>以计算连续域与离散域波特响应、奈奎斯特频率限制、离散 Z 平面极点、稳定裕度与代数环诊断。</>
          )}
        </div>
      ) : (
        <div className="tuning-grid">
          <div className="bode-charts-col">
            <div className="bode-legend">
              <span className="legend-item">
                <span className="legend-line solid-sky" /> {curves?.continuous ? '连续域' : '无连续域模型'}
              </span>
              <span className="legend-item">
                <span className="legend-line dashed-emerald" /> 离散域（{curves?.discrete?.method?.kind.toUpperCase() ?? '—'}）
              </span>
              {chart.nyquistRadS && (
                <span className="legend-item">
                  <span className="legend-line dashed-amber" /> 奈奎斯特频率 ={' '}
                  {formatNum(chart.nyquistRadS, 4)} rad/s
                </span>
              )}
            </div>

            {/* Magnitude SVG */}
            <svg
              className="bode-svg"
              viewBox={`0 0 ${chart.svgW} ${chart.magH}`}
              role="img"
              aria-label="波特幅频图 (dB)"
            >
              <rect
                x={chart.padL}
                y={10}
                width={chart.plotW}
                height={chart.magH - 20}
                fill="#090d14"
                stroke="#1e293b"
              />
              {Array.from(
                { length: chart.maxLogW - chart.minLogW + 1 },
                (_, idx) => chart.minLogW + idx,
              ).map((exp) => {
                const x = chart.xOf(10 ** exp);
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
                      1e{exp}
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
              <text x={chart.padL - 6} y={chart.yMagZero + 3} fill="#94a3b8" fontSize="9" textAnchor="end">
                0 dB
              </text>
              <text x={14} y={chart.magH / 2} fill="#94a3b8" fontSize="10" textAnchor="middle" transform={`rotate(-90 14 ${chart.magH / 2})`}>
                幅值 (dB)
              </text>
              {chart.nyquistX !== null && (
                <line
                  x1={chart.nyquistX}
                  y1={10}
                  x2={chart.nyquistX}
                  y2={chart.magH - 10}
                  stroke="#f59e0b"
                  strokeWidth={1.5}
                  strokeDasharray="5 3"
                />
              )}
              {chart.contMagPath && (
                <path d={chart.contMagPath} fill="none" stroke="#38bdf8" strokeWidth={2} />
              )}
              {chart.discMagPath && (
                <path
                  d={chart.discMagPath}
                  fill="none"
                  stroke="#4ade80"
                  strokeWidth={1.8}
                  strokeDasharray="5 3"
                />
              )}
            </svg>

            {/* Phase SVG */}
            <svg
              className="bode-svg"
              viewBox={`0 0 ${chart.svgW} ${chart.phaseH}`}
              role="img"
              aria-label="波特相频图 (°)"
            >
              <rect
                x={chart.padL}
                y={10}
                width={chart.plotW}
                height={chart.phaseH - 20}
                fill="#090d14"
                stroke="#1e293b"
              />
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
              <text
                x={14}
                y={chart.phaseH / 2}
                fill="#94a3b8"
                fontSize="10"
                textAnchor="middle"
                transform={`rotate(-90 14 ${chart.phaseH / 2})`}
              >
                相位 (°)
              </text>
              {chart.nyquistX !== null && (
                <line
                  x1={chart.nyquistX}
                  y1={10}
                  x2={chart.nyquistX}
                  y2={chart.phaseH - 10}
                  stroke="#f59e0b"
                  strokeWidth={1.5}
                  strokeDasharray="5 3"
                />
              )}
              {chart.contPhasePath && (
                <path d={chart.contPhasePath} fill="none" stroke="#38bdf8" strokeWidth={2} />
              )}
              {chart.discPhasePath && (
                <path
                  d={chart.discPhasePath}
                  fill="none"
                  stroke="#4ade80"
                  strokeWidth={1.8}
                  strokeDasharray="5 3"
                />
              )}
            </svg>
          </div>

          <div className="bode-metrics-col">
            {result.buckAnalysis && <div className="a3-card" data-testid="tuning-c3-result">
              <div className="panel-title">C3 · 开环 · ZOH 被控对象</div>
              <details>
                <summary>设计参数、采样 ABCD、波特图与 PWM 重放</summary>
                <pre style={{ maxWidth: 260, maxHeight: 240, overflow: 'auto' }}>{JSON.stringify(result.buckAnalysis, null, 2)}</pre>
              </details>
            </div>}
            <div className="a3-card">
              <div className="panel-title">稳定裕度</div>
              <table className="data-table">
                <thead>
                  <tr>
                    <th>曲线</th>
                    <th>GM (dB)</th>
                    <th>PM (°)</th>
                    <th>ωgc (rad/s)</th>
                  </tr>
                </thead>
                <tbody>
                  <tr>
                    <td>连续域</td>
                    <td>{formatNum(margins?.continuous?.gainMarginDb)}</td>
                    <td>{formatNum(margins?.continuous?.phaseMarginDeg)}</td>
                    <td>{formatNum(margins?.continuous?.gainCrossoverRadS)}</td>
                  </tr>
                  <tr>
                    <td>离散域</td>
                    <td>{formatNum(margins?.discrete?.gainMarginDb)}</td>
                    <td>{formatNum(margins?.discrete?.phaseMarginDeg)}</td>
                    <td>{formatNum(margins?.discrete?.gainCrossoverRadS)}</td>
                  </tr>
                </tbody>
              </table>
            </div>

            <div className="a3-card">
              <div className="panel-title">离散 Z 平面极点 ({result.discretePoles.length})</div>
              <div className="zplane-row">
                <svg width={96} height={96} viewBox="-1.3 -1.3 2.6 2.6" className="zplane-svg">
                  <line x1={-1.2} y1={0} x2={1.2} y2={0} stroke="#334155" strokeWidth={0.03} />
                  <line x1={0} y1={-1.2} x2={0} y2={1.2} stroke="#334155" strokeWidth={0.03} />
                  <circle cx={0} cy={0} r={1} fill="none" stroke="#475569" strokeWidth={0.04} strokeDasharray="0.08 0.06" />
                  {result.discretePoles.map((pole, idx) => (
                    <g key={idx} transform={`translate(${pole.re}, ${-pole.im})`}>
                      <line x1={-0.08} y1={-0.08} x2={0.08} y2={0.08} stroke="#4ade80" strokeWidth={0.06} />
                      <line x1={-0.08} y1={0.08} x2={0.08} y2={-0.08} stroke="#4ade80" strokeWidth={0.06} />
                    </g>
                  ))}
                </svg>
                <div className="pole-list">
                  {result.discretePoles.length === 0 ? (
                    <span className="empty-hint">无</span>
                  ) : (
                    result.discretePoles.map((p, idx) => (
                      <div key={idx}>
                        <code>
                          z{idx + 1} = {p.re.toFixed(6)}
                          {p.im !== 0 ? `${p.im >= 0 ? '+' : ''}${p.im.toFixed(5)}j` : ''}
                        </code>
                      </div>
                    ))
                  )}
                </div>
              </div>
            </div>

            {result.buckOperatingPoint && (
              <div className="a3-card" data-testid="tuning-buck-point">
                <div className="panel-title">Buck L0 工作点</div>
                <div className="inspector-kv">
                  <span>工作模式</span>
                  <span className={`badge ${result.buckOperatingPoint.ccm ? 'badge-complete' : 'badge-incomplete'}`}>
                    {result.buckOperatingPoint.ccm ? 'CCM' : 'DCM'}
                  </span>
                </div>
                <div className="inspector-kv">
                  <span>Vout / IL</span>
                  <code>
                    {result.buckOperatingPoint.voltageV.toFixed(2)} V /{' '}
                    {result.buckOperatingPoint.currentA.toFixed(2)} A
                  </code>
                </div>
              </div>
            )}

            {result.multirate && (
              <div className="a3-card">
                <div className="panel-title">
                  多速率触发统计（{(result.multirate.windowS * 1e3).toFixed(3)} ms 窗口）
                </div>
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>时钟</th>
                      <th>频率</th>
                      <th>触发次数</th>
                    </tr>
                  </thead>
                  <tbody>
                    {result.multirate.rates.map((r) => (
                      <tr key={r.id}>
                        <td>{r.id}</td>
                        <td>{(r.frequencyHz / 1e3).toFixed(1)} kHz</td>
                        <td>{r.triggerCount}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}

            {result.algebraicLoop && (
              <div className="a3-card">
                <div className="panel-title-row">
                  <span className="panel-title">代数环检查</span>
                  {result.algebraicLoop.hasCycle && onHighlightLoopNodes && (
                    <button
                      type="button"
                      className="btn btn-xs"
                      onClick={() => onHighlightLoopNodes(Object.keys(result.algebraicLoop?.values ?? {}))}
                    >
                      高亮环路
                    </button>
                  )}
                </div>
                <div className="inspector-kv">
                  <span>状态</span>
                  <span className={`badge ${result.algebraicLoop.solved ? 'badge-complete' : 'badge-error'}`}>
                    {result.algebraicLoop.solved ? '已求解' : '环路错误'}
                  </span>
                </div>
                {result.algebraicLoop.cyclePaths.length > 0 && (
                  <div className="empty-hint">
                    环路路径：{result.algebraicLoop.cyclePaths.join(' | ')}
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
};
