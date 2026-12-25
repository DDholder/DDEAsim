import { useMemo } from 'react';
import { formatSIValue, type SignalSeries } from '@ddea/scope';
import { powerReport, powerRoles } from '../powerAnalysis.js';
import './powerReport.css';

const measure = (value: number | undefined, unit: string) =>
  value !== undefined && Number.isFinite(value) ? formatSIValue(value, unit) : '—';

export function PowerReport({ signals, incomplete, onShow }: {
  signals: SignalSeries[]; incomplete: boolean; onShow: (id: string) => void;
}) {
  const report = useMemo(() => powerReport(signals), [signals]);
  if (!report) return null;
  if (incomplete || report.issue) return <div className="power-report power-issue" data-testid="power-report">
    损耗与效率暂不可用。{incomplete ? '运行尚未完成或记录有缺口。' : report.issue}
  </div>;

  const { duration, totals, rows, efficiency, reason } = report;
  return <details className="power-report" data-testid="power-report">
    <summary>
      <strong>损耗与效率</strong>
      <span data-testid="power-efficiency">整机效率 {efficiency === undefined ? '不可用' : `${efficiency.toFixed(2)}%`}</span>
      <span>平均损耗 {measure(totals.loss / duration, 'W')}</span>
      <span>平均输入 {measure(totals.input / duration, 'W')}</span>
      <span>平均输出 {measure(totals.load / duration, 'W')}</span>
    </summary>
    <div className="power-body">
      <p>{reason}统计区间为 0 s 至 {measure(duration, 's')}，与示波器缩放无关。效率按负载能量除以净输入能量计算，储能释放时可能超过 100%。</p>
      <table className="data-table">
        <thead><tr><th>元件</th><th>用途</th><th>末帧瞬时功率</th><th>全程平均功率</th><th>累计能量</th></tr></thead>
        <tbody>{rows.map(row => <tr key={row.powerId} data-component={row.component} data-power-role={row.role}>
          <td>{row.component}</td><td>{powerRoles[row.role]}</td>
          <td><button type="button" className="power-trace" title="单看瞬时功率波形"
            aria-label={`单看 ${row.component} 的${powerRoles[row.role]}功率 ${measure(row.power, 'W')}`}
            data-testid="power-trace" data-signal-id={row.powerId}
            onClick={() => row.powerId && onShow(row.powerId)}>{measure(row.power, 'W')}</button></td>
          <td>{measure(row.average, 'W')}</td><td>{measure(row.energy, 'J')}</td>
        </tr>)}</tbody>
      </table>
      <p>输入包含独立源和受控源的净供电，电压源按内阻前的功率计算。信号驱动不计功耗。点击瞬时功率可单看对应波形。</p>
    </div>
  </details>;
}
