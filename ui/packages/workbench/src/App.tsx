import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  OscilloscopeCanvas,
  computeWindowMetrics,
  formatSIValue,
  sampleAtTime,
  type AppMode,
  type DiscreteEventRecord,
  type SampleProbeResult,
  type ScopeRenderStats,
  type SignalDisplayMode,
  type WaveformDataset,
  type WindowMetrics,
} from '@ddea/scope';
import {
  WorkbenchBridge,
  isWebViewHostAvailable,
  type HostExportCompletedPayload,
  type HostExportErrorPayload,
  type HostFixtureErrorPayload,
} from './bridge.js';
import type { BuiltinFixtureId } from './fixtures.js';

function getInitialMode(): AppMode {
  if (typeof window === 'undefined') return 'circuit';
  const params = new URLSearchParams(window.location.search);
  return params.get('mode') === 'control' ? 'control' : 'circuit';
}

function computeDatasetBounds(dataset: WaveformDataset): { minTime: number; maxTime: number } {
  let minTime = Infinity;
  let maxTime = -Infinity;
  for (const sig of dataset.signals) {
    if (sig.samples.length === 0) continue;
    const first = sig.samples[0].time;
    const last = sig.samples[sig.samples.length - 1].time;
    if (first < minTime) minTime = first;
    if (last > maxTime) maxTime = last;
  }
  if (!Number.isFinite(minTime) || !Number.isFinite(maxTime) || maxTime <= minTime) {
    return { minTime: 0, maxTime: 1e-3 };
  }
  return { minTime, maxTime };
}

function formatProbeCell(probe: SampleProbeResult, unit: string): string {
  if (!probe.inRange || probe.value === null) return 'out of range';
  if (
    probe.atDiscontinuity &&
    probe.leftValue !== undefined &&
    probe.rightValue !== undefined
  ) {
    return `t⁻=${formatSIValue(probe.leftValue, unit)} | t⁺=${formatSIValue(probe.rightValue, unit)}`;
  }
  return formatSIValue(probe.value, unit);
}

export const App: React.FC = () => {
  const mode = useMemo(getInitialMode, []);
  const hostAvailable = useMemo(isWebViewHostAvailable, []);

  const [dataset, setDataset] = useState<WaveformDataset | null>(null);
  const [viewStart, setViewStart] = useState<number>(0);
  const [viewEnd, setViewEnd] = useState<number>(1e-3);
  const [cursor1, setCursor1] = useState<number | null>(null);
  const [cursor2, setCursor2] = useState<number | null>(null);
  const [activeCursor, setActiveCursor] = useState<1 | 2>(1);
  const [displayMode, setDisplayMode] = useState<SignalDisplayMode>('stacked');
  const [selectedEvent, setSelectedEvent] = useState<DiscreteEventRecord | null>(null);
  const [statusMessage, setStatusMessage] = useState<string>('Ready');
  const [errorBanner, setErrorBanner] = useState<HostFixtureErrorPayload | null>(null);
  const [lastStats, setLastStats] = useState<ScopeRenderStats | null>(null);

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const bridgeRef = useRef<WorkbenchBridge | null>(null);

  const applyLoadedDataset = (loaded: WaveformDataset): void => {
    const b = computeDatasetBounds(loaded);
    setDataset(loaded);
    setViewStart(b.minTime);
    setViewEnd(b.maxTime);
    const span = b.maxTime - b.minTime;
    setCursor1(b.minTime + span * 0.25);
    setCursor2(b.minTime + span * 0.75);
    setSelectedEvent(loaded.events[0] ?? null);
    setErrorBanner(null);
    setStatusMessage(`Loaded ${loaded.fixtureId} (${loaded.signals.length} signals, ${loaded.events.length} events)`);
  };

  useEffect(() => {
    const bridge = new WorkbenchBridge({
      onFixtureLoaded: (loaded) => {
        applyLoadedDataset(loaded);
      },
      onFixtureError: (err) => {
        setErrorBanner(err);
        setStatusMessage(`Load failed (${err.source ?? 'fixture'})`);
      },
      onExportCompleted: (info: HostExportCompletedPayload) => {
        setErrorBanner(null);
        setStatusMessage(
          info.message ?? `Exported ${info.format.toUpperCase()} to ${info.outputPath ?? 'output'}`,
        );
      },
      onExportError: (err: HostExportErrorPayload) => {
        setErrorBanner({
          source: 'export',
          message: err.message,
          diagnostics: err.diagnostics,
        });
        setStatusMessage(`Export error: ${err.message}`);
      },
    });
    bridgeRef.current = bridge;
    bridge.connect(mode);

    // In standalone browser preview mode (no WebView2 host), auto-load B0 Buck fixture
    if (!hostAvailable) {
      bridge.loadBuiltin('b0_buck');
    }

    return () => {
      bridge.disconnect();
      bridgeRef.current = null;
    };
  }, [mode, hostAvailable]);

  const bounds = useMemo(
    () => (dataset ? computeDatasetBounds(dataset) : { minTime: 0, maxTime: 1e-3 }),
    [dataset],
  );

  const statWindow = useMemo(() => {
    if (!dataset) return { startTime: 0, endTime: 1e-3 };
    if (cursor1 !== null && cursor2 !== null && Math.abs(cursor2 - cursor1) > 1e-15) {
      const s = Math.max(bounds.minTime, Math.min(cursor1, cursor2));
      const e = Math.min(bounds.maxTime, Math.max(cursor1, cursor2));
      if (e > s) return { startTime: s, endTime: e };
    }
    return { startTime: bounds.minTime, endTime: bounds.maxTime };
  }, [dataset, bounds, cursor1, cursor2]);

  const signalMetrics = useMemo(() => {
    const map = new Map<string, WindowMetrics>();
    if (!dataset) return map;
    for (const sig of dataset.signals) {
      if (sig.samples.length < 2) continue;
      const sigMin = sig.samples[0].time;
      const sigMax = sig.samples[sig.samples.length - 1].time;
      const s = Math.max(sigMin, statWindow.startTime);
      const e = Math.min(sigMax, statWindow.endTime);
      if (e > s) {
        try {
          map.set(sig.descriptor.id, computeWindowMetrics(sig.samples, s, e, sig.descriptor.kind));
        } catch {
          // ignore invalid partial window
        }
      }
    }
    return map;
  }, [dataset, statWindow]);

  const handleToggleSignal = (signalId: string): void => {
    setDataset((prev) => {
      if (!prev) return prev;
      return {
        ...prev,
        signals: prev.signals.map((s) =>
          s.descriptor.id === signalId ? { ...s, visible: s.visible === false } : s,
        ),
      };
    });
  };

  const handleResetView = (): void => {
    setViewStart(bounds.minTime);
    setViewEnd(bounds.maxTime);
  };

  const handleSelectBuiltin = (id: BuiltinFixtureId): void => {
    bridgeRef.current?.loadBuiltin(id);
  };

  const handleOpenFileClick = (): void => {
    if (hostAvailable) {
      bridgeRef.current?.openFixtureDialog();
    } else {
      fileInputRef.current?.click();
    }
  };

  const handleFileInputChange: React.ChangeEventHandler<HTMLInputElement> = async (e) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    const text = await file.text();
    bridgeRef.current?.loadFromFileText(file.name, text);
  };

  const handleExport = (format: 'json' | 'csv'): void => {
    bridgeRef.current?.exportRaw(format, { startTime: bounds.minTime, endTime: bounds.maxTime }, dataset);
  };

  const handleCanvasRendered = (stats: ScopeRenderStats): void => {
    setLastStats(stats);
    bridgeRef.current?.notifyScopeRendered(stats);
  };

  const handleSelectEventRow = (ev: DiscreteEventRecord): void => {
    setSelectedEvent(ev);
    if (activeCursor === 1) {
      setCursor1(ev.key.time);
    } else {
      setCursor2(ev.key.time);
    }
  };

  const deltaT = cursor1 !== null && cursor2 !== null ? cursor2 - cursor1 : null;

  return (
    <div className="workbench-shell">
      <header className="toolbar">
        <div className="toolbar-group">
          <span className="brand-title">DDEAsim Scope</span>
          <span className="badge badge-mode">{mode}</span>
          <span className={`badge ${hostAvailable ? 'badge-host' : 'badge-browser'}`}>
            {hostAvailable ? 'WebView2 Host' : 'Browser Fallback'}
          </span>
        </div>

        <div className="toolbar-group">
          <button type="button" className="btn" onClick={() => handleSelectBuiltin('b0_buck')}>
            B0 Buck
          </button>
          <button type="button" className="btn" onClick={() => handleSelectBuiltin('v01_rc')}>
            V01 RC
          </button>
          <button type="button" className="btn" onClick={() => handleSelectBuiltin('v01_rl')}>
            V01 RL
          </button>
          <button type="button" className="btn btn-secondary" onClick={handleOpenFileClick}>
            Open JSON…
          </button>
          <input
            ref={fileInputRef}
            type="file"
            accept=".json,.raw.json,.ddec,.ddea"
            onChange={handleFileInputChange}
            style={{ display: 'none' }}
          />
        </div>

        <div className="toolbar-group">
          <button
            type="button"
            className="btn"
            onClick={() => setDisplayMode((m) => (m === 'stacked' ? 'overlay' : 'stacked'))}
          >
            View: {displayMode === 'stacked' ? 'Stacked' : 'Overlay'}
          </button>
          <button type="button" className="btn" onClick={handleResetView}>
            Reset Zoom
          </button>
          <button
            type="button"
            className={`btn ${activeCursor === 1 ? 'btn-c1' : 'btn-c2'}`}
            onClick={() => setActiveCursor((c) => (c === 1 ? 2 : 1))}
            title="Left-click on canvas places the active cursor; drag handles to move either cursor"
          >
            Active: C{activeCursor}
          </button>
        </div>

        <div className="toolbar-group">
          <button
            type="button"
            className="btn btn-primary"
            disabled={!dataset}
            onClick={() => handleExport('json')}
          >
            Export Raw JSON
          </button>
          <button
            type="button"
            className="btn btn-secondary"
            disabled={!dataset}
            onClick={() => handleExport('csv')}
          >
            Export Raw CSV
          </button>
        </div>
      </header>

      {errorBanner && (
        <div className="error-banner" role="alert">
          <strong>{errorBanner.source ? `[${errorBanner.source}] ` : ''}Error:</strong>{' '}
          {errorBanner.message ?? ''}
          {errorBanner.diagnostics && errorBanner.diagnostics.length > 0 && (
            <ul className="diag-list">
              {errorBanner.diagnostics.map((d, i) => (
                <li key={i}>
                  <code>{d.code ?? 'diag'}</code>
                  {d.pointer ? ` at ${d.pointer}` : ''}
                  {d.line ? ` (line ${d.line})` : ''}
                  {d.signalId || d.signal_id ? ` [${d.signalId ?? d.signal_id}]` : ''}: {d.message}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      <div className="workspace-main">
        <aside className="sidebar">
          <div className="panel-title">Signals</div>
          {!dataset && <div className="empty-hint">Waiting for fixture…</div>}
          {dataset && (
            <div className="signal-list">
              {dataset.signals.map((sig) => {
                const metrics = signalMetrics.get(sig.descriptor.id);
                const visible = sig.visible !== false;
                return (
                  <div key={sig.descriptor.id} className="signal-card">
                    <label className="signal-header">
                      <input
                        type="checkbox"
                        checked={visible}
                        onChange={() => handleToggleSignal(sig.descriptor.id)}
                      />
                      <span
                        className="color-swatch"
                        style={{ backgroundColor: sig.color ?? '#38bdf8' }}
                      />
                      <span className="signal-id">{sig.descriptor.id}</span>
                      <span className="signal-meta">
                        {sig.descriptor.unit} · {sig.descriptor.kind}
                      </span>
                    </label>
                    <div className="signal-sub">
                      <span>{sig.descriptor.name}</span>
                      <span>{sig.samples.length} pts</span>
                    </div>
                    {metrics && (
                      <div className="signal-stats">
                        <span>mean: {formatSIValue(metrics.mean, sig.descriptor.unit)}</span>
                        <span>rms: {formatSIValue(metrics.rms, sig.descriptor.unit)}</span>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}

          {dataset?.analyticalReference && (
            <div className="analytical-box">
              <div className="panel-title">Analytical Reference</div>
              <div className="analytical-row">
                <span>Curve:</span>
                <span>{dataset.analyticalReference.curveType}</span>
              </div>
              {Object.entries(dataset.analyticalReference.expectedMean).map(([sigId, val]) => (
                <div key={sigId} className="analytical-row">
                  <span>{sigId} mean:</span>
                  <span>{val.toPrecision(7)}</span>
                </div>
              ))}
              {Object.entries(dataset.analyticalReference.expectedRms).map(([sigId, val]) => (
                <div key={sigId} className="analytical-row">
                  <span>{sigId} rms:</span>
                  <span>{val.toPrecision(7)}</span>
                </div>
              ))}
            </div>
          )}
        </aside>

        <section className="scope-stage">
          <div className="scope-canvas-wrap">
            {dataset ? (
              <OscilloscopeCanvas
                fixtureId={dataset.fixtureId}
                signals={dataset.signals}
                events={dataset.events}
                viewStart={viewStart}
                viewEnd={viewEnd}
                bounds={bounds}
                cursor1={cursor1}
                cursor2={cursor2}
                activeCursor={activeCursor}
                displayMode={displayMode}
                selectedEventSequence={selectedEvent?.key.sequence ?? null}
                onViewChange={(s, e) => {
                  setViewStart(s);
                  setViewEnd(e);
                }}
                onCursorChange={(idx, t) => {
                  if (idx === 1) setCursor1(t);
                  else setCursor2(t);
                }}
                onSelectEvent={(ev) => setSelectedEvent(ev)}
                onResetView={handleResetView}
                onRendered={handleCanvasRendered}
              />
            ) : (
              <div className="canvas-placeholder">
                Load a built-in fixture (`B0 Buck`, `V01 RC`, `V01 RL`) or open a JSON waveform file.
              </div>
            )}
          </div>

          <div className="bottom-panels">
            <div className="cursor-panel">
              <div className="panel-title-row">
                <span className="panel-title">Dual-Cursor &amp; Window Readout</span>
                <span className="cursor-times">
                  <span className="c1-text">
                    C1: {cursor1 !== null ? formatSIValue(cursor1, 's') : '—'}
                  </span>
                  <span className="c2-text">
                    C2: {cursor2 !== null ? formatSIValue(cursor2, 's') : '—'}
                  </span>
                  <span>
                    Δt: {deltaT !== null ? formatSIValue(deltaT, 's') : '—'}
                  </span>
                </span>
              </div>

              {dataset && (
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Signal</th>
                      <th>C1</th>
                      <th>C2</th>
                      <th>Win Mean</th>
                      <th>Win RMS</th>
                    </tr>
                  </thead>
                  <tbody>
                    {dataset.signals
                      .filter((s) => s.visible !== false)
                      .map((sig) => {
                        const p1 =
                          cursor1 !== null
                            ? sampleAtTime(sig.samples, cursor1, sig.descriptor.kind)
                            : { inRange: false, time: 0, value: null, atDiscontinuity: false };
                        const p2 =
                          cursor2 !== null
                            ? sampleAtTime(sig.samples, cursor2, sig.descriptor.kind)
                            : { inRange: false, time: 0, value: null, atDiscontinuity: false };
                        const m = signalMetrics.get(sig.descriptor.id);
                        return (
                          <tr key={sig.descriptor.id}>
                            <td style={{ color: sig.color }}>{sig.descriptor.id}</td>
                            <td className={p1.atDiscontinuity ? 'jump-cell' : ''}>
                              {formatProbeCell(p1, sig.descriptor.unit)}
                            </td>
                            <td className={p2.atDiscontinuity ? 'jump-cell' : ''}>
                              {formatProbeCell(p2, sig.descriptor.unit)}
                            </td>
                            <td>{m ? formatSIValue(m.mean, sig.descriptor.unit) : '—'}</td>
                            <td>{m ? formatSIValue(m.rms, sig.descriptor.unit) : '—'}</td>
                          </tr>
                        );
                      })}
                  </tbody>
                </table>
              )}
            </div>

            <div className="events-panel">
              <div className="panel-title-row">
                <span className="panel-title">
                  Discrete Events ({dataset?.events.length ?? 0})
                </span>
                {selectedEvent && (
                  <span className="selected-ev-tag">
                    seq={selectedEvent.key.sequence} · {selectedEvent.key.stableId}
                  </span>
                )}
              </div>
              <div className="events-scroll">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Seq</th>
                      <th>Tick</th>
                      <th>μ</th>
                      <th>Pri</th>
                      <th>Stable ID</th>
                      <th>Registers</th>
                    </tr>
                  </thead>
                  <tbody>
                    {(dataset?.events ?? []).map((ev) => {
                      const isSel = selectedEvent?.key.sequence === ev.key.sequence;
                      return (
                        <tr
                          key={`${ev.key.sequence}-${ev.key.tick}-${ev.key.stableId}`}
                          className={isSel ? 'selected-row' : ''}
                          onClick={() => handleSelectEventRow(ev)}
                        >
                          <td>{ev.key.sequence}</td>
                          <td>{ev.key.tick}</td>
                          <td>{ev.key.microstep}</td>
                          <td>{ev.key.priority}</td>
                          <td>{ev.key.stableId}</td>
                          <td className="reg-cell">
                            {ev.registers ? JSON.stringify(ev.registers) : '—'}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        </section>
      </div>

      <footer className="status-bar">
        <span>{statusMessage}</span>
        <span>
          View: [{formatSIValue(viewStart, 's')}, {formatSIValue(viewEnd, 's')}]
          {lastStats
            ? ` · Rendered ${lastStats.renderedVertexCount} vertices / ${lastStats.rawSampleCount} raw samples`
            : ''}
        </span>
      </footer>
    </div>
  );
};
