import { useState } from 'react';
import type { BatchCaseResult, RunLoadedMetadata, StudyIdentity, StudyRecord } from '../bridge.js';
import { StudioDialog } from './StudioTools.js';

type Fields = Record<string, unknown>;
const fields = (v: unknown): Fields => v && typeof v === 'object' && !Array.isArray(v) ? v as Fields : {};
function amount(value: unknown, unit = '', digits = 4, scale = 1): string {
  return typeof value === 'number' && Number.isFinite(value)
    ? `${Number((value * scale).toFixed(digits))}${unit ? ' ' + unit : ''}` : '—';
}
function verdict(v: unknown) {
  return v === 'Established' ? '成立' : v === 'Critical' ? '临界' : v === 'Failed' ? '失效' : '—';
}

export function studyIdentity(row: BatchCaseResult): StudyIdentity | undefined {
  if (row.resultFormat !== 'ddea.study-record/1' || !row.study) return;
  const { caseId, kind, framesSha256, snapshotSha256 } = row.study;
  return { caseId, kind, framesSha256, snapshotSha256, runId: row.resultRunId ?? '' };
}

/** 直接显示冻结的评估窗口，THD 使用该窗口周期均流的谐波结果。 */
export function studyValues(study: StudyRecord) {
  const s = fields(study.summary);
  if (study.kind === 'pfc') {
    const design = fields(s.design), energy = fields(s.energy);
    const start = design.start === 'cold' ? '冷启动' : design.start === 'warm' ? '暖态' : '—';
    const ratio = fields(s.thd).ratio;
    const thd = typeof ratio === 'number' ? amount(ratio, '%', 5, 100) :
      typeof s.thd_reason === 'string' && s.thd_reason ? s.thd_reason : '无有效窗口';
    const sampling = design.currentSource === 'previousTimed'
      ? '上拍定时采样 ' + amount(design.sampleAtNs, 'ns')
      : design.currentSource === 'previousMean' ? '上拍均值' : '边界电流';
    return {
      启动: Array.isArray(design.fault) ? start + ' · 故障' : start,
      负载: amount(design.load_ohm, 'Ω'),
      电流来源: sampling,
      母线均值: amount(s.mean_bus_v, 'V'),
      电流峰值: amount(s.peak_abs_current_a, 'A'),
      THD: thd,
      电压环限幅: amount(s.voltage_limited_periods, '拍'),
      电流环限幅: amount(s.current_limited_periods, '拍'),
      封波: amount(s.blocked_periods, '拍'),
      锁相: amount(s.locked_periods, '拍'),
      预热: amount(s.warmup_ns, 'ms', 5, 1e-6),
      输入能量: amount(energy.input_j, 'J'),
      输出能量: amount(energy.output_j, 'J'),
      损耗: amount(energy.loss_j, 'J'),
      储能变化: amount(energy.stored_delta_j, 'J'),
      能量残差: typeof energy.imbalance_j === 'number' ? energy.imbalance_j.toExponential(3) + ' J' : '—',
    };
  }
  const fine = fields(s.fine);
  const high = fields(fine.high), low = fields(fine.low);
  return {
    负载: amount(s.load_ohm, 'Ω'),
    请求频率: amount(s.requested_hz, 'Hz'),
    实际频率: amount(s.actual_hz, 'Hz'),
    死区: amount(s.dead_time_ns, 'ns'),
    增益: amount(fine.gain, '', 6),
    相位: amount(fine.phase_deg, '°'),
    上管ZVS: verdict(high.verdict),
    下管ZVS: verdict(low.verdict),
    上管裕量: amount(high.margin_ns, 'ns'),
    下管裕量: amount(low.margin_ns, 'ns'),
    上管Vds: amount(high.vds_v, 'V'),
    下管Vds: amount(low.vds_v, 'V'),
    上管可用电荷: amount(high.available_nc, 'nC'),
    上管所需电荷: amount(high.required_nc, 'nC'),
    下管可用电荷: amount(low.available_nc, 'nC'),
    下管所需电荷: amount(low.required_nc, 'nC'),
    参考步长: amount(s.reference_step_ns, 'ns'),
  };
}

export function StudyTable({ cases, onDrill }: { cases: BatchCaseResult[]; onDrill: (row: BatchCaseResult) => void }) {
  return <>{(['pfc', 'llc'] as const).map(kind => {
    const rows = cases.filter(c => c.status === 'completed' && c.simulated === true &&
      c.resultFormat === 'ddea.study-record/1' && c.study?.kind === kind && c.runDir && c.resultRunId);
    if (!rows.length) return null;
    const values = rows.map(c => studyValues(c.study!));
    return <section className="a4-section study-results" key={kind} data-testid="study-batch" data-kind={kind}>
      <div className="panel-title">{kind === 'pfc' ? 'PFC · 闭环评估窗' : 'LLC · 细步长开通前探针'}</div>
      <div className="empty-hint">指标来自批量摘要。打开工况后将核对记录和批次标识。</div>
      <div className="study-scroll"><table className="data-table">
        <thead><tr><th>工况</th>{Object.keys(values[0]).map(k => <th key={k}>{k}</th>)}</tr></thead>
        <tbody>{rows.map((row, i) => <tr key={row.caseId} data-study-case={row.caseId}>
          <td><button className="btn btn-xs" type="button" data-testid={`study-open-${row.caseId}`}
            onClick={() => onDrill(row)} title="核对记录并打开波形">{row.caseId}</button></td>
          {Object.entries(values[i]).map(([key, value]) => <td key={key} data-study-metric={key}>{value}</td>)}
        </tr>)}</tbody>
      </table></div>
    </section>;
  })}</>;
}

export function StudyDetails({ meta, study }: { meta: RunLoadedMetadata; study: StudyRecord }) {
  const [open, setOpen] = useState(false);
  const label = study.kind === 'pfc' ? 'PFC' : 'LLC';
  return <>
    <button type="button" className="btn" data-testid="study-details-open" data-case-id={study.caseId}
      onClick={() => setOpen(true)}>{label} · 工况指标</button>
    {open && <StudioDialog title={`${label} · ${study.caseId}`} onClose={() => setOpen(false)}>
      <section data-testid="study-details" data-run-id={meta.runId}>
        <p>只读记录 · {meta.runId} · 已核对 {meta.verifiedPrefixD} 帧</p>
        <p className="empty-hint" style={{ overflowWrap: 'anywhere' }}>{meta.sourcePath}</p>
        <p>{study.kind === 'pfc' ? '横轴从评估窗口起点计时。四路门极使用实际导通区间，THD 采用周期平均电流。'
          : '门极按实际活动周期显示。开通前探针取 t⁻，下列 ZVS 指标取细步长结果。'}
          {study.summary?.synthetic === true && ' 当前使用合成器件模型。'}</p>
        <dl className="study-values">
          {Object.entries(studyValues(study)).map(([key, value]) => <div key={key}><dt>{key}</dt>
            <dd data-study-metric={key}>{value}</dd></div>)}
        </dl>
      </section>
    </StudioDialog>}
  </>;
}

export function StudyPath({ onOpen }: { onOpen: (path: string) => void }) {
  const [path, setPath] = useState('');
  return <div className="toolbar-group">
    <input className="a3-input" data-testid="study-path" placeholder="已有运行记录目录" aria-label="已有运行记录目录"
      value={path} onChange={event => setPath(event.currentTarget.value)} />
    <button type="button" className="btn" data-testid="study-load" disabled={!path.trim()}
      onClick={() => onOpen(path.trim())}>只读打开记录</button>
  </div>;
}
