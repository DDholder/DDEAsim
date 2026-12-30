import React from 'react';
import {
  formatChannelDelta,
  formatRulerTime,
  formatSIValue,
  probeSignalAtTime,
  type EnvelopeSignalTrace,
  type ScopeRuler,
  type ScopeRulerDelta,
  type ScopeRulerPair,
  type SignalSeries,
  type WindowMetrics,
} from '@ddea/scope';
import type { ScopeBaseline } from '../scopeSession.js';

export interface ScopeRulerStripProps {
  rulers: readonly ScopeRuler[];
  activeRulerId: string | null;
  deltaPair: ScopeRulerPair | null;
  deltaInfo: ScopeRulerDelta | null;
  viewSpan?: number;
  showRulerValues?: boolean;
  onAddRuler: () => void;
  onRemoveRuler: (id: string) => void;
  onSelectRuler: (id: string) => void;
  onChangeDeltaSlot: (slot: 'from' | 'to', rulerId: string) => void;
  onSwapDeltaPair: () => void;
  onToggleRulerValues?: () => void;
}

export const ScopeRulerStrip: React.FC<ScopeRulerStripProps> = ({
  rulers,
  activeRulerId,
  deltaPair,
  deltaInfo,
  viewSpan,
  showRulerValues,
  onAddRuler,
  onRemoveRuler,
  onSelectRuler,
  onChangeDeltaSlot,
  onSwapDeltaPair,
  onToggleRulerValues,
}) => {
  const fromId = deltaInfo?.from.id ?? deltaPair?.[0] ?? '';
  const toId = deltaInfo?.to.id ?? deltaPair?.[1] ?? '';

  return (
    <div className="scope-ruler-bar" data-testid="scope-ruler-bar">
      <div className="scope-ruler-list" role="group" aria-label="测量标尺列表">
        <button
          type="button"
          className="btn btn-xs btn-primary"
          data-testid="scope-add-ruler"
          onClick={onAddRuler}
          title="在当前视野中新增一条测量标尺"
        >
          + 添加标尺
        </button>
        {onToggleRulerValues && (
          <button
            type="button"
            className="btn btn-xs"
            data-testid="scope-ruler-values-toggle"
            aria-pressed={showRulerValues}
            onClick={onToggleRulerValues}
            title="切换是否在画布曲线交点上显示数值标签"
          >
            曲线读数：{showRulerValues ? '开' : '关'}
          </button>
        )}
        {rulers.map((ruler) => {
          const isActive = ruler.id === activeRulerId;
          const isFrom = ruler.id === fromId;
          const isTo = ruler.id === toId;
          return (
            <span
              key={ruler.id}
              className={`ruler-chip ${isActive ? 'ruler-chip-active' : ''}`}
              data-testid="scope-ruler-chip"
              data-ruler-id={ruler.id}
              style={{ borderColor: isActive ? ruler.color : undefined }}
            >
              <button
                type="button"
                className="ruler-chip-main"
                aria-pressed={isActive}
                title={`点击激活标尺 ${ruler.label}（时刻 ${ruler.time} s）`}
                onClick={() => onSelectRuler(ruler.id)}
              >
                <span className="ruler-dot" style={{ backgroundColor: ruler.color }} />
                <strong style={{ color: ruler.color }}>{ruler.label}</strong>
                {(isFrom || isTo) && (
                  <span className="ruler-role-tag">{isFrom ? '起' : '终'}</span>
                )}
                <span className="ruler-chip-time">{formatRulerTime(ruler.time, viewSpan)}</span>
              </button>
              <button
                type="button"
                className="ruler-chip-remove"
                data-testid="scope-remove-ruler"
                data-ruler-id={ruler.id}
                aria-label={`删除标尺 ${ruler.label}`}
                title={`删除标尺 ${ruler.label}`}
                onClick={() => onRemoveRuler(ruler.id)}
              >
                ×
              </button>
            </span>
          );
        })}
        {rulers.length === 0 && <span className="empty-hint">暂无标尺，点击“+ 添加标尺”或单击画布放置。</span>}
      </div>

      <div className="scope-delta-picker" data-testid="scope-delta-picker">
        <span className="scope-delta-label">时间差</span>
        {rulers.length >= 2 && deltaInfo ? (
          <>
            <select
              className="scope-delta-select"
              data-testid="scope-delta-from"
              aria-label="选择时间差起始标尺"
              value={fromId}
              onChange={(e) => onChangeDeltaSlot('from', e.target.value)}
            >
              {rulers.map((r) => (
                <option key={r.id} value={r.id}>
                  {r.label}
                </option>
              ))}
            </select>
            <button
              type="button"
              className="btn btn-xs"
              data-testid="scope-delta-swap"
              aria-label="互换两条标尺"
              title="互换起始与终止标尺"
              onClick={onSwapDeltaPair}
            >
              ⇄
            </button>
            <select
              className="scope-delta-select"
              data-testid="scope-delta-to"
              aria-label="选择时间差终止标尺"
              value={toId}
              onChange={(e) => onChangeDeltaSlot('to', e.target.value)}
            >
              {rulers.map((r) => (
                <option key={r.id} value={r.id}>
                  {r.label}
                </option>
              ))}
            </select>
            <span
              className="scope-delta-result"
              data-testid="scope-delta-value"
              title={`t(${deltaInfo.to.label}) - t(${deltaInfo.from.label}) = ${deltaInfo.deltaT} s`}
            >
              Δt = {deltaInfo.deltaT > 0 ? '+' : ''}
              {formatSIValue(deltaInfo.deltaT, 's')}
              {deltaInfo.frequencyHz !== null &&
                ` · 1/|Δt| = ${formatSIValue(deltaInfo.frequencyHz, 'Hz')}`}
            </span>
          </>
        ) : (
          <span className="empty-hint" data-testid="scope-delta-value">
            至少保留 2 条标尺以计算时间差
          </span>
        )}
      </div>
    </div>
  );
};

export interface ScopeReadingsTableProps {
  signals: readonly SignalSeries[];
  envelopeSignalById?: ReadonlyMap<string, EnvelopeSignalTrace>;
  rulers: readonly ScopeRuler[];
  activeRulerId: string | null;
  deltaInfo: ScopeRulerDelta | null;
  viewSpan?: number;
  signalMetrics?: ReadonlyMap<string, WindowMetrics>;
  showWindowMetrics?: boolean;
  circuit?: boolean;
  baseline?: ScopeBaseline | null;
  canCompareBaseline?: boolean;
  useSignalNames?: boolean;
  onSelectRuler: (id: string) => void;
  onRemoveRuler: (id: string) => void;
}

export const ScopeReadingsTable: React.FC<ScopeReadingsTableProps> = ({
  signals,
  envelopeSignalById,
  rulers,
  activeRulerId,
  deltaInfo,
  viewSpan,
  signalMetrics,
  showWindowMetrics = true,
  circuit = false,
  baseline = null,
  canCompareBaseline = false,
  useSignalNames = false,
  onSelectRuler,
  onRemoveRuler,
}) => {
  const visibleSignals = signals.filter((s) => s.visible !== false);

  return (
    <div className="readings-table-scroll">
      <table className="data-table scope-readings-table">
        <thead>
          <tr>
            <th>信号</th>
            {rulers.map((ruler) => {
              const isActive = ruler.id === activeRulerId;
              const isFrom = deltaInfo?.from.id === ruler.id;
              const isTo = deltaInfo?.to.id === ruler.id;
              return (
                <th
                  key={ruler.id}
                  data-ruler-col={ruler.id}
                  className={isActive ? 'ruler-col-active' : undefined}
                  title={`${ruler.label} 时刻：${ruler.time} s（点击激活此标尺）`}
                >
                  <div className="ruler-th-wrap">
                    <button
                      type="button"
                      className="ruler-th-btn"
                      onClick={() => onSelectRuler(ruler.id)}
                      style={{ color: ruler.color }}
                    >
                      {ruler.label}
                      {(isFrom || isTo) && (
                        <span className="ruler-role-tag">{isFrom ? '起' : '终'}</span>
                      )}
                    </button>
                    <span className="ruler-th-time">{formatRulerTime(ruler.time, viewSpan)}</span>
                    <button
                      type="button"
                      className="ruler-th-remove"
                      aria-label={`删除标尺 ${ruler.label}`}
                      onClick={() => onRemoveRuler(ruler.id)}
                    >
                      ×
                    </button>
                  </div>
                </th>
              );
            })}
            {deltaInfo && (
              <th data-testid="scope-delta-col-header">
                Δ({deltaInfo.to.label}-{deltaInfo.from.label})
              </th>
            )}
            {showWindowMetrics && (
              <>
                <th>窗口均值</th>
                <th>窗口 RMS</th>
              </>
            )}
            {circuit && baseline && (
              <>
                <th>均值差</th>
                <th>RMS 差</th>
              </>
            )}
          </tr>
        </thead>
        <tbody>
          {visibleSignals.map((sig) => {
            const envSig = envelopeSignalById?.get(sig.descriptor.id);
            const readingsByRuler = new Map(
              rulers.map((r) => [r.id, probeSignalAtTime(sig, envSig, r.time)]),
            );
            const fromReading = deltaInfo ? readingsByRuler.get(deltaInfo.from.id) : undefined;
            const toReading = deltaInfo ? readingsByRuler.get(deltaInfo.to.id) : undefined;
            const deltaCell =
              fromReading && toReading
                ? formatChannelDelta(fromReading, toReading, sig.descriptor.unit)
                : '—';

            const m = signalMetrics?.get(sig.descriptor.id);
            const prior = baseline?.metrics.get(sig.descriptor.id);
            const matching =
              prior &&
              m &&
              canCompareBaseline &&
              baseline?.units.get(sig.descriptor.id) === sig.descriptor.unit &&
              prior.startTime === m.startTime &&
              prior.endTime === m.endTime;

            return (
              <tr
                key={sig.descriptor.id}
                data-testid="scope-reading"
                data-signal-id={sig.descriptor.id}
              >
                <td style={{ color: sig.color }}>
                  {(useSignalNames && sig.descriptor.name) || sig.descriptor.id}
                </td>
                {rulers.map((ruler) => {
                  const reading = readingsByRuler.get(ruler.id);
                  return (
                    <td
                      key={ruler.id}
                      data-ruler-id={ruler.id}
                      className={reading?.atDiscontinuity ? 'jump-cell' : undefined}
                    >
                      {reading ? reading.text : '—'}
                    </td>
                  );
                })}
                {deltaInfo && <td data-testid="scope-reading-delta">{deltaCell}</td>}
                {showWindowMetrics && (
                  <>
                    <td>{m ? formatSIValue(m.mean, sig.descriptor.unit) : '—'}</td>
                    <td>{m ? formatSIValue(m.rms, sig.descriptor.unit) : '—'}</td>
                  </>
                )}
                {circuit && baseline && (
                  <>
                    <td>{matching ? formatSIValue(m.mean - prior.mean, sig.descriptor.unit) : '—'}</td>
                    <td>{matching ? formatSIValue(m.rms - prior.rms, sig.descriptor.unit) : '—'}</td>
                  </>
                )}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
};
