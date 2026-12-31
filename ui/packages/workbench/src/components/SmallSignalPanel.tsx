import { useEffect, useRef, useState, type RefObject } from 'react';
import type { CircuitCompileInput, CircuitCompileReport, WorkbenchBridge } from '../bridge.js';
import {
  defaultSmallSignal, smallSignalConfig, smallSignalSources, type SmallSignalConfig,
  type SmallSignalPoint, type SmallSignalResult,
} from '../smallSignal.js';

/** 状态由工作台持有，切换视图不丢失扫频结果，切换模型则立即作废。 */
export function useSmallSignal(bridge: RefObject<WorkbenchBridge | null>, project: string, path: string | null, revision: number) {
  const [form, setForm] = useState(defaultSmallSignal);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [result, setResult] = useState<SmallSignalResult>();
  const generation = useRef(0);
  useEffect(() => {
    setForm(defaultSmallSignal);
    setResult(undefined);
    setError('');
    setBusy(false);
    return () => {
      generation.current++;
      bridge.current?.cancelCircuitSweep();
    };
  }, [bridge, project, path, revision]);

  const run = async (input: CircuitCompileInput, planDigest: string, config: SmallSignalConfig) => {
    if (busy || !bridge.current) return;
    const id = ++generation.current;
    setBusy(true);
    setError('');
    setResult(undefined);
    try {
      const response = await bridge.current.sweepCircuit({ ...input, planDigest, config });
      if (id === generation.current) setResult(response);
    } catch (e) {
      if (id === generation.current) setError(e instanceof Error ? e.message : '小信号分析失败。');
    } finally {
      if (id === generation.current) setBusy(false);
    }
  };
  const change = (patch: Partial<typeof form>) => {
    setForm({ ...form, ...patch });
    setResult(undefined);
    setError('');
  };
  return { form, busy, result, error, change, run, cancel: () => bridge.current?.cancelCircuitSweep() };
}

function numberText(value: number | null, factor = 1) {
  return value == null ? '—' : String(Number((value * factor).toPrecision(6)));
}

function ResponsePlot({ points, field }: { points: SmallSignalPoint[]; field: 'gainDb' | 'phaseDeg' }) {
  const label = field === 'gainDb' ? '增益（dB）' : '相位（°）';
  const values = points.filter(p => p.valid).map(p => p[field]!);
  if (!values.length) return null;
  const low = Math.min(...values), high = Math.max(...values);
  const span = Math.max(1, high - low), mid = (high + low) / 2;
  const first = points[0].frequencyHz, last = points.at(-1)!.frequencyHz;
  const width = Math.log(last) - Math.log(first);
  const x = (p: SmallSignalPoint) => width ? 90 + 385 * (Math.log(p.frequencyHz) - Math.log(first)) / width : 282;
  const y = (value: number) => 80 - 100 * (value - mid) / span;
  const color = field === 'gainDb' ? '#38bdf8' : '#4ade80';
  return <svg className="bode-svg" viewBox="0 0 505 160" role="img" aria-label={label} data-testid={`small-signal-${field}`}>
    <text x="8" y="15" fill={color} fontSize="12">{label}</text>
    {[mid + span / 2, mid, mid - span / 2].map(v => <g key={v}>
      <line x1="86" x2="481" y1={y(v)} y2={y(v)} stroke="#334155" />
      <text x="80" y={y(v) + 4} textAnchor="end" fill="currentColor" fontSize="11">{numberText(v)}</text>
    </g>)}
    {points.map((p, i) => {
      if (!p.valid) return null;
      const prev = points[i - 1];
      const join = prev?.valid && (field !== 'phaseDeg' || Math.abs(prev[field]! - p[field]!) <= 180);
      return <g key={p.frequencyHz}>
        {join && <line x1={x(prev)} y1={y(prev[field]!)} x2={x(p)} y2={y(p[field]!)} stroke={color} strokeWidth="1.7" />}
        <circle cx={x(p)} cy={y(p[field]!)} r="3" fill={color}>
          <title>{`${p.frequencyHz} Hz · ${label} ${numberText(p[field])}`}</title>
        </circle>
      </g>;
    })}
    <g fill="currentColor" fontSize="11">
      <text x={x(points[0])} y="151" textAnchor="middle">{numberText(first)} Hz</text>
      {first !== last && <>
        <text x="282" y="151" textAnchor="middle">频率（对数）</text>
        <text x="493" y="151" textAnchor="end">{numberText(last)} Hz</text>
      </>}
    </g>
  </svg>;
}

export function SmallSignalResponse({ result: r }: { result: SmallSignalResult }) {
  const count = r.points.filter(p => p.valid).length;
  return <div data-testid="small-signal-result">
    <p><strong>有效频点 {count} / {r.points.length}</strong> · {r.sourceId} → {r.outputId}（{r.outputUnit}/{r.inputUnit}）
      · 工作点 {r.bias} {r.inputUnit} · 峰值 {r.amplitude} / {r.amplitude / 2} {r.inputUnit}</p>
    {count > 0 && <div className="a4-two-col">
      <ResponsePlot points={r.points} field="gainDb" />
      <ResponsePlot points={r.points} field="phaseDeg" />
    </div>}
    <div style={{ overflow: 'auto', maxHeight: 300 }}>
      <table className="data-table">
        <thead><tr><th>频率（Hz）</th><th>增益（dB）</th><th>相位（°）</th><th>双幅偏差（%）</th><th>稳态偏差（%）</th><th>诊断</th></tr></thead>
        <tbody>{r.points.map(p => <tr key={p.frequencyHz} data-valid={p.valid}>
          <td>{p.frequencyHz}</td><td>{p.valid ? numberText(p.gainDb) : '—'}</td><td>{p.valid ? numberText(p.phaseDeg) : '—'}</td>
          <td>{numberText(p.relativeMismatch, 100)}</td><td>{numberText(p.settlingError, 100)}</td>
          <td className={p.valid ? '' : 'sev-warning'}>{p.diagnostics.join('；') || (p.valid ? '有效' : '无效')}</td>
        </tr>)}</tbody>
      </table>
    </div>
    <details><summary>查看计算依据</summary>模型摘要 <code>{r.modelDigest}</code><br />计划摘要 <code>{r.planDigest}</code></details>
  </div>;
}

export function SmallSignalPanel({ state, input, report, reason }: {
  state: ReturnType<typeof useSmallSignal>;
  input: CircuitCompileInput;
  report?: CircuitCompileReport;
  reason?: string;
}) {
  const { form, busy, error, result, change } = state;
  const sources = smallSignalSources(input.frozenDocument);
  const channels = report?.channels?.filter(c => c.kind ? c.kind === 'voltage' || c.kind === 'current' :
    c.unit === 'V' || c.unit === 'A') ?? [];
  const source = sources.find(c => c.id === form.sourceId) ?? sources[0];
  const output = channels.find(c => c.id === form.outputId) ?? channels[0];
  const unit = source?.type === 'Current' ? 'A' : 'V';
  const config = smallSignalConfig({ ...form, sourceId: source?.id ?? '', outputId: output?.id ?? '' });
  const issue = reason || (!report?.ok || !report.planDigest ? '请先通过 L1 电路预检。' :
    typeof config === 'string' ? config : undefined);
  const field = (key: keyof typeof form, label: string, placeholder?: string) => <label className={key === 'frequencies' ? 'frequency-list' : undefined}>{label}
    <input className="a3-input" type={key === 'frequencies' ? 'text' : 'number'} step="any"
      data-testid={`small-signal-${key}`} value={form[key]} placeholder={placeholder}
      onChange={e => change({ [key]: e.target.value })} /></label>;
  return <section className="a4-section small-signal" data-testid="small-signal-panel">
    <div className="toolbar-group">
      <strong>L1 小信号分析</strong>
      {busy ? <button type="button" className="btn" data-testid="small-signal-cancel" onClick={state.cancel}>取消扫频</button>
        : <button type="button" className="btn btn-primary" data-testid="small-signal-run" disabled={!!issue}
          onClick={() => { if (!issue && report?.planDigest && typeof config !== 'string') void state.run(input, report.planDigest, config); }}>
          开始扫频
        </button>}
      <span className="empty-hint">{busy ? '正在计算零扰动基准和两档注入响应…' :
        '在直流工作点叠加正弦扰动，以半幅复测线性度。无效频点不参与连线。'}</span>
    </div>
    <fieldset className="a4-form-grid" disabled={busy}>
      <label>注入源<select className="a3-input" data-testid="small-signal-source" value={source?.id ?? ''}
        onChange={e => change({ sourceId: e.target.value, bias: '' })}>
        {sources.map(c => <option key={c.id} value={c.id}>{c.id} · {c.type === 'Voltage' ? '电压源' : '电流源'}</option>)}
      </select></label>
      <label>观测量<select className="a3-input" data-testid="small-signal-output" value={output?.id ?? ''}
        onChange={e => change({ outputId: e.target.value })}>
        {channels.map(c => <option key={c.id} value={c.id}>{c.id}（{c.unit}）</option>)}
      </select></label>
      {field('bias', `直流工作点（${unit}）`, `原值 ${source?.value ?? '—'}`)}
      {field('amplitude', `注入峰值（${unit}）`)}
      <label>复测峰值（{unit}）<output>{Number(form.amplitude) > 0 ? numberText(Number(form.amplitude) / 2) : '—'}</output></label>
      {field('frequencies', '频率（Hz，逗号分隔）')}
      {field('warmupCycles', '预热周期数')}
      {field('measureCycles', '测量周期数')}
      {field('samplesPerCycle', '每周期采样点数')}
    </fieldset>
    {!busy && (issue || error) && <span role="status" className="sev-warning" data-testid="small-signal-error">{issue || error}</span>}
    {result && result.planDigest === report?.planDigest && <SmallSignalResponse result={result} />}
  </section>;
}
