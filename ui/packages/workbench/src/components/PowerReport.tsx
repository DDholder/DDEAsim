import { useMemo } from 'react';
import { formatSIValue, type SignalSeries } from '@ddea/scope';
import { powerReport, powerRoles } from '../powerAnalysis.js';
import './powerReport.css';

const measure = (value: number | undefined, unit: string) =>
  value !== undefined && Number.isFinite(value) ? formatSIValue(value, unit) : '—';

export function PowerReport({ signals, incomplete }: {
  signals: SignalSeries[]; incomplete: boolean;
}) {
  const report = useMemo(() => powerReport(signals), [signals]);
  if (!report) return null;
  if (incomplete || report.issue) return <div className="power-report power-issue" data-testid="power-report">
    损耗与效率暂不可用。{incomplete ? '运行尚未完成或记录有缺口。' : report.issue}
  </div>;

  const { duration, totals, rows, efficiency, reason } = report;
  const lossMeasured = rows.some(row => row.role === 'loss');
  return <details className="power-report" data-testid="power-report">
    <summary>
      <strong>损耗与效率</strong>
      <span data-testid="power-efficiency">整机效率 {efficiency === undefined ? '不可用' : `${efficiency.toFixed(2)}%`}</span>
      <span>平均损耗 {lossMeasured ? measure(totals.loss / duration, 'W') : '未测量'}</span>
      <span>平均输入 {measure(totals.input / duration, 'W')}</span>
      <span>平均输出 {measure(totals.load / duration, 'W')}</span>
    </summary>
    <div className="power-body">
      <p>{reason}统计区间为 0 s 至 {measure(duration, 's')}，与示波器缩放无关。效率按负载能量除以净输入能量计算，储能释放时可能超过 100%。</p>
      <table className="data-table">
        <thead><tr><th>元件</th><th>用途</th><th>末帧瞬时功率</th><th>全程平均功率</th><th>累计能量</th></tr></thead>
        <tbody>{rows.map(row => <tr key={row.powerId} data-component={row.component} data-power-role={row.role}>
          <td>{row.component}</td><td>{powerRoles[row.role]}</td>
          <td data-testid="power-trace" data-signal-id={row.powerId}>{measure(row.power, 'W')}</td>
          <td>{measure(row.average, 'W')}</td><td>{measure(row.energy, 'J')}</td>
        </tr>)}</tbody>
      </table>
      <p>输入与负载均按测量方向计入。未测量的损耗不参与统计。需要支路波形时，请将功率表或能量表接至示波器。</p>
    </div>
  </details>;
}
