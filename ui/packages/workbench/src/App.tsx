import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  OPEN_LOOP_REPLAY_LABEL,
  OscilloscopeCanvas,
  computeWindowMetrics,
  formatSIValue,
  sampleAtTime,
  sampleEnvelopeAtTime,
  type AppMode,
  type DiscreteEventRecord,
  type EnvelopeDataset,
  type EnvelopeProbeResult,
  type SampleProbeResult,
  type ScopeRenderStats,
  type ScopeSelectionMode,
  type SignalDisplayMode,
  type TimeWindowRange,
  type WaveformDataset,
  type WindowMetrics,
} from '@ddea/scope';
import {
  SchematicCanvas,
  computeModelDigest,
  createAddComponentCommand,
  createAddProbeCommand,
  validateSchematic,
  type CBlockSpec,
  type ComponentDecl,
  type InstanceDecl,
  type Point,
} from '@ddea/canvas';
import {
  WorkbenchBridge,
  isWebViewHostAvailable,
  toCBlockHeaderSpec,
  type BatchCaseResult,
  type CBlockHeaderSpec,
  type DiagnosticItem,
  type HostExportCompletedPayload,
  type HostExportErrorPayload,
  type HostFixtureErrorPayload,
  type HostTuningAnalyzeRequest,
  type RunLoadedMetadata,
  type ScopeEnvelopeBufferMeta,
  type ShmStatusPayload,
  type SweepCurveInput,
  type SweepOverlayResult,
} from './bridge.js';
import type { BuiltinFixtureId } from './fixtures.js';
import {
  applyBuckTuning,
  applyCanvasCommand,
  applyCBlockSpecConfirmation,
  applyDockLayoutChange,
  applyExternalDiff,
  applyJobStatus,
  applyPeerOpened,
  applyPeerUnavailable,
  applyProjectLoaded,
  applyProjectSaved,
  applyProjectTreeValidated,
  applyTrustStatus,
  canApplyBuckTuning,
  convertTuningResultToSweepCurve,
  createDemoCircuitDocument,
  createDemoControlDocument,
  createInitialWorkbenchState,
  flattenProbeTreeItems,
  getJobRunReadiness,
  isJobActive,
  isWorkbenchDirty,
  normalizeBatchSummary,
  prepareJobRun,
  redoWorkbench,
  renameProbeInWorkbench,
  resolveDockLayout,
  toggleProbeSelection,
  undoWorkbench,
  upsertSweepCurve,
  type SurfaceMode,
  type WorkbenchState,
} from './workbenchState.js';
import { computeLocalTuningFallback } from './tuningAdapter.js';
import { DockLayout } from './components/DockLayout.js';
import { ProbeTreePanel } from './components/ProbeTreePanel.js';
import { InspectorPanel } from './components/InspectorPanel.js';
import { CBlockWizardModal } from './components/CBlockWizardModal.js';
import { ExternalDiffModal } from './components/ExternalDiffModal.js';
import { TuningBodePanel } from './components/TuningBodePanel.js';
import { ModelL2Panel } from './components/ModelL2Panel.js';
import { SweepOverlayPanel } from './components/SweepOverlayPanel.js';
import { BatchPanel } from './components/BatchPanel.js';

function getInitialMode(): AppMode {
  if (typeof window === 'undefined') return 'circuit';
  const params = new URLSearchParams(window.location.search);
  return params.get('mode') === 'control' ? 'control' : 'circuit';
}

function computeDatasetBounds(
  dataset: WaveformDataset,
  explicitBounds?: { minTime: number; maxTime: number },
): { minTime: number; maxTime: number } {
  if (
    explicitBounds &&
    Number.isFinite(explicitBounds.minTime) &&
    Number.isFinite(explicitBounds.maxTime) &&
    explicitBounds.maxTime > explicitBounds.minTime
  ) {
    return explicitBounds;
  }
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

function formatEnvelopeProbeCell(probe: EnvelopeProbeResult, unit: string): string {
  if (!probe.inRange || probe.vMin === null || probe.vMax === null) return 'out of range';
  if (
    probe.atDiscontinuity &&
    probe.leftValue !== undefined &&
    probe.rightValue !== undefined
  ) {
    return `t⁻=${formatSIValue(probe.leftValue, unit)} | t⁺=${formatSIValue(probe.rightValue, unit)}`;
  }
  if (Math.abs(probe.vMax - probe.vMin) <= 1e-12 * Math.max(1, Math.abs(probe.vMax))) {
    return formatSIValue(probe.vMin, unit);
  }
  return `[${formatSIValue(probe.vMin, unit)}, ${formatSIValue(probe.vMax, unit)}]`;
}

export function buildIncompleteBannerText(meta: RunLoadedMetadata | null): string {
  if (!meta || meta.isComplete) return '';
  const dLabel = meta.verifiedPrefixD > 0 ? String(meta.verifiedPrefixD) : '未知';
  return `不完整前缀（截至 D=${dLabel}）`;
}

const CIRCUIT_PALETTE = [
  'R',
  'L',
  'C',
  'Voltage',
  'Current',
  'Switch',
  'Diode',
  'Ground',
  'VCVS',
  'VCCS',
  'MeasurementProbe',
];

const CONTROL_PALETTE = [
  'PI',
  'PID',
  'Gain',
  'Sum',
  'TransferFn',
  'UnitDelay',
  'Hold',
  'BuckAveragePlant',
  'CBlock',
];

function generateLocalCBlockHeader(spec: CBlockHeaderSpec): string {
  const guard = `DDEA_CBLOCK_${spec.blockName.toUpperCase()}_H`;
  const emit = (name: string, fields: CBlockHeaderSpec['params']) => {
    const body =
      fields.length === 0
        ? '    uint8_t _reserved;'
        : fields
            .map((f) => (f.width > 1 ? `    ${f.dtype} ${f.id}[${f.width}];` : `    ${f.dtype} ${f.id};`))
            .join('\n');
    return `typedef struct {\n${body}\n} ${name};\n`;
  };
  return [
    `#ifndef ${guard}`,
    `#define ${guard}`,
    '',
    '#include <stdint.h>',
    '',
    emit('BlockParams', spec.params),
    emit('BlockInputs', spec.inputs),
    emit('BlockOutputs', spec.outputs),
    emit('BlockState', spec.state),
    'void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y);',
    'void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y,',
    '               BlockState *s, const BlockParams *p);',
    'void ddea_terminate(BlockState *s, const BlockParams *p);',
    '',
    `#endif /* ${guard} */`,
  ].join('\n');
}

export const App: React.FC = () => {
  const mode = useMemo(getInitialMode, []);
  const hostAvailable = useMemo(isWebViewHostAvailable, []);

  // Scope / Run / SHM state (A1 & A2 preserved 1:1)
  const [dataset, setDataset] = useState<WaveformDataset | null>(null);
  const [runMeta, setRunMeta] = useState<RunLoadedMetadata | null>(null);
  const [runBounds, setRunBounds] = useState<{ minTime: number; maxTime: number } | undefined>(
    undefined,
  );
  const [envelopeDataset, setEnvelopeDataset] = useState<EnvelopeDataset | null>(null);
  const [envelopeMeta, setEnvelopeMeta] = useState<ScopeEnvelopeBufferMeta | null>(null);
  const [shmStatus, setShmStatus] = useState<ShmStatusPayload | null>(null);
  const [shmMappingInput, setShmMappingInput] = useState<string>('Local\\DDEASim_Preview');
  const [diagnosticsOpen, setDiagnosticsOpen] = useState<boolean>(false);

  const [viewStart, setViewStart] = useState<number>(0);
  const [viewEnd, setViewEnd] = useState<number>(1e-3);
  const [plotWidthPx, setPlotWidthPx] = useState<number>(960);
  const [cursor1, setCursor1] = useState<number | null>(null);
  const [cursor2, setCursor2] = useState<number | null>(null);
  const [activeCursor, setActiveCursor] = useState<1 | 2>(1);
  const [displayMode, setDisplayMode] = useState<SignalDisplayMode>('stacked');
  const [selectedEvent, setSelectedEvent] = useState<DiscreteEventRecord | null>(null);
  const [statusMessage, setStatusMessage] = useState<string>('Ready');
  const [errorBanner, setErrorBanner] = useState<HostFixtureErrorPayload | null>(null);
  const [lastStats, setLastStats] = useState<ScopeRenderStats | null>(null);

  // A3 Workbench State
  const [wb, setWb] = useState<WorkbenchState>(() => createInitialWorkbenchState('scope'));
  const [breakpointInput, setBreakpointInput] = useState<string>('');
  const [scopeSelectionMode, setScopeSelectionMode] = useState<ScopeSelectionMode>('pan');
  const [l2OverlayActive, setL2OverlayActive] = useState<boolean>(false);

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const bridgeRef = useRef<WorkbenchBridge | null>(null);
  const plotWidthRef = useRef<number>(960);
  const lastEnvelopeReqRef = useRef<string>('');
  const lastA3RenderedKeyRef = useRef<string>('');
  const lastL2RequestKindRef = useRef<'shortWindow' | 'dpt'>('shortWindow');

  const doc = wb.history.present;
  const dockLayout = useMemo(() => resolveDockLayout(doc), [doc]);
  const schematicValidation = useMemo(() => validateSchematic(doc), [doc]);
  const dirty = isWorkbenchDirty(wb);
  const jobActive = isJobActive(wb.job.status);
  const runReadiness = useMemo(() => getJobRunReadiness(wb), [wb]);

  const applyLoadedDataset = (loaded: WaveformDataset): void => {
    const b = computeDatasetBounds(loaded);
    setRunMeta(null);
    setRunBounds(undefined);
    setEnvelopeDataset(null);
    setEnvelopeMeta(null);
    setShmStatus(null);
    setDiagnosticsOpen(false);
    setDataset(loaded);
    setViewStart(b.minTime);
    setViewEnd(b.maxTime);
    const span = b.maxTime - b.minTime;
    setCursor1(b.minTime + span * 0.25);
    setCursor2(b.minTime + span * 0.75);
    setSelectedEvent(loaded.events[0] ?? null);
    setErrorBanner(null);
    setStatusMessage(
      `Loaded ${loaded.fixtureId} (${loaded.signals.length} signals, ${loaded.events.length} events)`,
    );
    setWb((prev) =>
      prev.surfaceMode !== 'scope'
        ? applyDockLayoutChange(prev, { bottomOpen: true })
        : prev,
    );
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
      onRunLoaded: (loaded, meta) => {
        const b = computeDatasetBounds(loaded, meta.timeBounds);
        lastEnvelopeReqRef.current = '';
        setRunMeta(meta);
        setRunBounds(meta.timeBounds);
        setEnvelopeDataset(null);
        setEnvelopeMeta(null);
        setDataset(loaded);
        setViewStart(b.minTime);
        setViewEnd(b.maxTime);
        const span = b.maxTime - b.minTime;
        setCursor1(b.minTime + span * 0.25);
        setCursor2(b.minTime + span * 0.75);
        setSelectedEvent(loaded.events[0] ?? null);
        setErrorBanner(null);
        setStatusMessage(
          `Loaded run ${meta.runId} [${meta.status}] · D=${meta.verifiedPrefixD} · S=${meta.lastCommitS ?? '未知'}`,
        );

        // Ensure embedded scope drawer opens when a live/paused run arrives in A3 mode
        setWb((prev) =>
          prev.surfaceMode !== 'scope'
            ? applyDockLayoutChange(prev, { bottomOpen: true })
            : prev,
        );

        if (meta.envelopeMode === 'shared_buffer' && loaded.signals.length > 0) {
          const reqKey = `${b.minTime}|${b.maxTime}|${plotWidthRef.current}`;
          lastEnvelopeReqRef.current = reqKey;
          bridge.requestEnvelope(b.minTime, b.maxTime, plotWidthRef.current);
        }
      },
      onRunError: (err) => {
        setErrorBanner(err);
        setStatusMessage(`Run error (${err.source ?? 'run'})`);
      },
      onShmStatus: (st) => {
        setShmStatus(st);
        if (st.timeBounds) {
          setRunBounds(st.timeBounds);
        }
        setRunMeta((prev) => {
          if (!prev) return prev;
          const mergedDiags =
            st.diagnostics && st.diagnostics.length > 0
              ? [...prev.diagnostics, ...st.diagnostics]
              : prev.diagnostics;
          return {
            ...prev,
            status: st.status,
            isComplete: st.isComplete,
            verifiedPrefixD: st.verifiedPrefixD,
            lastCommitS: st.lastCommitS,
            hasGap: st.hasGap,
            firstGapBlockSeq: st.firstGapBlockSeq ?? prev.firstGapBlockSeq,
            hasPartialTail: st.hasPartialTail ?? prev.hasPartialTail,
            diagnostics: mergedDiags,
          };
        });
      },
      onEnvelopeReceived: (env, meta, byteLen) => {
        setEnvelopeDataset(env);
        setEnvelopeMeta(meta);
        setRunMeta((prev) => {
          if (!prev) return prev;
          return {
            ...prev,
            status: meta.status ?? prev.status,
            isComplete: typeof meta.isComplete === 'boolean' ? meta.isComplete : env.isComplete,
            verifiedPrefixD:
              typeof meta.verifiedPrefixD === 'number' ? meta.verifiedPrefixD : env.verifiedPrefixD,
            lastCommitS:
              meta.lastCommitS === null
                ? null
                : typeof meta.lastCommitS === 'number'
                  ? meta.lastCommitS
                  : env.lastCommitS,
            hasGap: typeof meta.hasGap === 'boolean' ? meta.hasGap : env.hasGap,
            hasPartialTail: env.hasPartialTail,
          };
        });
        setStatusMessage(
          `DDEAENV1 frame #${meta.generation ?? 1} (${byteLen} B, ${env.signals.length} signals, D=${env.verifiedPrefixD})`,
        );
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
      // A3 handlers
      onProjectLoaded: (payload) => {
        setWb((prev) => applyProjectLoaded(prev, payload));
        if (!payload.document) {
          const msg =
            payload.diagnostics?.[0]?.message ??
            `Failed to load project ${payload.sourcePath || ''}`.trim();
          setErrorBanner({
            source: payload.sourcePath || 'project.loaded',
            message: msg,
            diagnostics: payload.diagnostics,
          });
          setStatusMessage(`Project load failed: ${msg}`);
          return;
        }
        setErrorBanner(null);
        setStatusMessage(
          `Loaded project ${payload.document.projectId} (${payload.document.kind}) · ${payload.trustGranted ? 'Trusted' : 'Read-Only'}`,
        );
      },
      onProjectSaved: (payload) => {
        setWb((prev) => applyProjectSaved(prev, payload));
        setStatusMessage(
          `Saved ${payload.sourcePath} (digest ${payload.digest.slice(0, 8)}…)`,
        );
      },
      onProjectTreeValidated: (payload) => {
        setWb((prev) => applyProjectTreeValidated(prev, payload));
        setStatusMessage(
          payload.valid
            ? `Tree valid (${payload.tree?.instances.length ?? 0} instances)`
            : `Tree validation reported ${payload.diagnostics.length} diagnostic(s)`,
        );
      },
      onExternalDiff: (payload) => {
        setWb((prev) => applyExternalDiff(prev, payload));
        if (payload.hasChanges) {
          setStatusMessage(
            payload.breaking
              ? `External breaking port diff detected (${payload.affectedConnections.length} affected)`
              : `External template changes detected (${payload.items.length})`,
          );
        } else {
          setStatusMessage('No external template changes detected');
        }
      },
      onCBlockHeaderGenerated: (payload) => {
        setWb((prev) => ({
          ...prev,
          cblockGeneratedHeader: payload.headerText,
          cblockDiagnostics: payload.diagnostics ?? [],
        }));
      },
      onCBlockHeaderDiff: (payload) => {
        setWb((prev) => ({
          ...prev,
          cblockPendingDiff: payload.diff,
          cblockDiagnostics: payload.diagnostics ?? [],
        }));
      },
      onTuningResult: (payload) => {
        setWb((prev) => ({ ...prev, tuningResult: payload }));
        setStatusMessage(
          payload.diagnostics.length > 0
            ? `Tuning analysis: ${payload.diagnostics[0].message}`
            : 'Tuning Bode analysis updated',
        );
      },
      onTrustStatus: (payload) => {
        setWb((prev) => applyTrustStatus(prev, payload));
        setStatusMessage(
          payload.trustGranted
            ? `Native trust granted (${payload.pinnedDigest?.slice(0, 8) ?? 'pinned'})`
            : `Native trust revoked (${payload.readOnlyReason ?? 'read-only'})`,
        );
      },
      onJobStatus: (payload) => {
        setWb((prev) => applyJobStatus(prev, payload));
        setStatusMessage(
          `Job ${payload.runId} [${payload.status}] · S=${payload.S} · D=${payload.D} · t=${formatSIValue(payload.timeS, 's')}`,
        );
      },
      onPeerOpened: (payload) => {
        setWb((prev) => applyPeerOpened(prev, payload.targetPath, payload.targetKind));
        setStatusMessage(`Opened ${payload.targetKind} peer editor: ${payload.targetPath}`);
      },
      onPeerUnavailable: (payload) => {
        setWb((prev) => applyPeerUnavailable(prev, payload));
        setStatusMessage(`Peer editor unavailable (${payload.targetPath}): ${payload.reason}`);
      },
      // A4 handlers
      onModelDiffResult: (payload) => {
        setWb((prev) => ({ ...prev, modelDiffReport: payload }));
        setStatusMessage(
          payload.ok
            ? `Model L1/L2 diff OK (${payload.items.length} device(s))`
            : `Model L1/L2 diff found ${payload.diagnostics.length} issue(s)`,
        );
      },
      onL2ShortWindowPreview: (payload) => {
        setWb((prev) => ({ ...prev, shortWindowPreview: payload }));
        const vbusStr =
          typeof payload.initialBusVoltageV === 'number' &&
          Number.isFinite(payload.initialBusVoltageV)
            ? `${payload.initialBusVoltageV.toFixed(1)}V`
            : '—';
        setStatusMessage(
          `Short-window preview: ${(payload.gateTransitions ?? []).length} gate edge(s), Vbus=${vbusStr}`,
        );
      },
      onL2Result: (payload) => {
        const runId = typeof payload.runId === 'string' ? payload.runId : 'l2_result';
        const isDpt =
          lastL2RequestKindRef.current === 'dpt' ||
          runId.toLowerCase().includes('dpt');
        const vdsPk = payload.metrics?.vdsPeakV;
        const vdsStr =
          typeof vdsPk === 'number' && Number.isFinite(vdsPk)
            ? `${vdsPk.toFixed(1)}V`
            : '—';
        const firstDiag = payload.diagnostics?.[0]?.message;
        if (isDpt) {
          setWb((prev) => ({ ...prev, doublePulseResult: payload }));
          setStatusMessage(
            firstDiag
              ? `Double-Pulse Test (${runId}): ${firstDiag}`
              : `Loaded Double-Pulse Test (${runId}): VdsPk=${vdsStr}`,
          );
        } else {
          setWb((prev) => ({ ...prev, l2ShortWindowResult: payload }));
          setL2OverlayActive(Boolean(payload.dataset?.signals?.length));
          setStatusMessage(
            firstDiag
              ? `${payload.openLoopLabel || OPEN_LOOP_REPLAY_LABEL} (${runId}): ${firstDiag}`
              : `${payload.openLoopLabel || OPEN_LOOP_REPLAY_LABEL} · VdsPk=${vdsStr}`,
          );
        }
      },
      onSweepCurveImported: (payload) => {
        setWb((prev) => {
          const nextCurves = payload.curve
            ? upsertSweepCurve(prev.sweepCurves, payload.curve)
            : prev.sweepCurves;
          if (payload.curve && hostAvailable) {
            bridge.analyzeSweepOverlay({ curves: nextCurves });
          }
          return {
            ...prev,
            sweepCurves: nextCurves,
            sweepImportDiagnostics: payload.diagnostics ?? [],
          };
        });
        if (payload.curve) {
          setStatusMessage(
            `Imported sweep curve "${payload.curve.label}" (${payload.curve.sourceKind})`,
          );
        }
      },
      onSweepOverlayResult: (payload) => {
        setWb((prev) => ({ ...prev, sweepOverlayResult: payload }));
        setStatusMessage(`Sweep overlay analyzed (${payload.curves.length} curve(s))`);
      },
      onBatchUpdated: (payload) => {
        const normalized = normalizeBatchSummary(payload);
        setWb((prev) => ({ ...prev, batchSummary: normalized }));
        setStatusMessage(
          `Batch ${normalized.batchId ?? ''}: ${normalized.completedCount}/${normalized.totalCases} completed`,
        );
      },
      onReportExported: (payload) => {
        setWb((prev) => ({
          ...prev,
          reportExportStatus: {
            ok: true,
            format: payload.format,
            outputPath: payload.outputPath,
            message: payload.message ?? `Exported comparison report (${payload.format})`,
          },
        }));
        setStatusMessage(payload.message ?? `Exported ${payload.format} report`);
      },
      onReportError: (err) => {
        setWb((prev) => ({
          ...prev,
          reportExportStatus: { ok: false, message: err.message },
        }));
        setStatusMessage(`Report export failed: ${err.message}`);
      },
      onCBlockBuildResult: (payload) => {
        const denied = payload.diagnostics.some((d) => d.code === 'trust.denied');
        setWb((prev) => ({
          ...prev,
          cblockBuildResult: payload,
          ...(denied
            ? {
                trust: {
                  trustGranted: false,
                  pinnedDigest: null,
                  readOnlyReason:
                    payload.diagnostics.find((d) => d.code === 'trust.denied')?.message ??
                    'Native trust required for C-Block build.',
                },
              }
            : {}),
        }));
        setStatusMessage(
          payload.ok
            ? `C-Block ${payload.profile} build succeeded (${payload.toolchain})`
            : `C-Block build failed (${payload.diagnostics[0]?.code ?? 'error'})`,
        );
      },
    });
    bridgeRef.current = bridge;
    bridge.connect(mode);

    if (!hostAvailable) {
      bridge.loadBuiltin('b0_buck');
    }

    return () => {
      bridge.disconnect();
      bridgeRef.current = null;
    };
  }, [mode, hostAvailable]);

  // Emit `a3.rendered` once A3 workbench panels mount in `circuit` or `control` surfaceMode.
  useEffect(() => {
    if (wb.surfaceMode === 'scope') return;
    const projectId = wb.entryProjectId ?? doc.projectId;
    const key = `${wb.surfaceMode}|${projectId}|${wb.sourcePath ?? 'demo'}|${wb.projectLoaded}`;
    if (lastA3RenderedKeyRef.current === key) return;
    lastA3RenderedKeyRef.current = key;
    bridgeRef.current?.notifyA3Rendered({
      mode,
      projectId,
      surfaceMode: wb.surfaceMode,
      panels: [
        'dockLayout',
        'schematicCanvas',
        'probeTree',
        'inspector',
        'runTrustBar',
        'tuningBode',
      ],
      instanceCount: (doc.instances ?? []).length,
      probeCount: flattenProbeTreeItems(wb.probeTree).length,
      trustGranted: wb.trust.trustGranted,
    });
  }, [wb.surfaceMode, doc.projectId, wb.entryProjectId, wb.sourcePath, wb.projectLoaded, wb.trust.trustGranted, mode]);

  const bounds = useMemo(
    () => (dataset ? computeDatasetBounds(dataset, runBounds) : { minTime: 0, maxTime: 1e-3 }),
    [dataset, runBounds],
  );

  useEffect(() => {
    if (!runMeta || runMeta.envelopeMode !== 'shared_buffer') return;
    if (!dataset || dataset.signals.length === 0) return;
    const reqKey = `${viewStart}|${viewEnd}|${plotWidthPx}`;
    if (lastEnvelopeReqRef.current === reqKey) return;
    lastEnvelopeReqRef.current = reqKey;
    bridgeRef.current?.requestEnvelope(viewStart, viewEnd, plotWidthPx);
  }, [runMeta?.runId, runMeta?.envelopeMode, dataset, viewStart, viewEnd, plotWidthPx]);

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
      if (sig.samples.length >= 2) {
        const sigMin = sig.samples[0].time;
        const sigMax = sig.samples[sig.samples.length - 1].time;
        const s = Math.max(sigMin, statWindow.startTime);
        const e = Math.min(sigMax, statWindow.endTime);
        if (e > s) {
          try {
            map.set(
              sig.descriptor.id,
              computeWindowMetrics(sig.samples, s, e, sig.descriptor.kind),
            );
          } catch {
            // ignore invalid partial window
          }
        }
      } else if (runMeta?.metrics?.signals?.[sig.descriptor.id]) {
        const rm = runMeta.metrics.signals[sig.descriptor.id];
        map.set(sig.descriptor.id, {
          sampleCount: rm.sampleCount ?? sig.rawSampleCount ?? 0,
          mean: rm.mean,
          rms: rm.rms,
          min: rm.min,
          max: rm.max,
          startTime: statWindow.startTime,
          endTime: statWindow.endTime,
        });
      }
    }
    return map;
  }, [dataset, statWindow, runMeta]);

  const envelopeSignalById = useMemo(() => {
    const map = new Map<string, EnvelopeDataset['signals'][number]>();
    if (!envelopeDataset) return map;
    for (const sig of envelopeDataset.signals) {
      map.set(sig.descriptor.id, sig);
    }
    return map;
  }, [envelopeDataset]);

  const incompleteBannerText = useMemo(() => buildIncompleteBannerText(runMeta), [runMeta]);

  // ---------- Handlers ----------

  const handleSwitchSurfaceMode = (nextMode: SurfaceMode) => {
    setWb((prev) => {
      if (nextMode === 'scope') {
        return { ...prev, surfaceMode: 'scope' };
      }
      if (!prev.projectLoaded && prev.history.modelRevision === 0) {
        const demoDoc =
          nextMode === 'control' ? createDemoControlDocument() : createDemoCircuitDocument();
        const nextState = createInitialWorkbenchState(nextMode, demoDoc);
        return {
          ...nextState,
          projectLoaded: false,
          selectedProbeKeys: flattenProbeTreeItems(nextState.probeTree).map((p) => p.key),
        };
      }
      return { ...prev, surfaceMode: nextMode };
    });
  };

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

  const handleOpenProjectClick = (): void => {
    if (hostAvailable) {
      bridgeRef.current?.openProjectDialog();
    } else {
      fileInputRef.current?.click();
    }
  };

  const handleSaveProject = (viewOnly = false): void => {
    if (hostAvailable) {
      bridgeRef.current?.saveProject({
        path: wb.sourcePath,
        document: doc,
        viewOnly,
      });
    } else {
      const digest = computeModelDigest(doc);
      setWb((prev) =>
        applyProjectSaved(prev, {
          sourcePath: prev.sourcePath ?? `${doc.projectId}.${doc.kind === 'control' ? 'ddea' : 'ddec'}`,
          digest,
          viewOnly,
          savedRevision: prev.history.modelRevision,
        }),
      );
      setStatusMessage(`Saved locally (digest ${digest.slice(0, 8)}…)`);
    }
  };

  const handleRunJob = (): void => {
    if (!runReadiness.allowed) {
      setErrorBanner({
        source: 'job.run',
        message: runReadiness.reasons.join(' '),
      });
      return;
    }
    const { state: nextWb, frozenDocument, frozenRevision } = prepareJobRun(wb);
    setWb(nextWb);
    const bp = breakpointInput.trim() ? Number(breakpointInput) : NaN;
    const breakpoints = Number.isFinite(bp) && bp > 0 ? [Math.floor(bp)] : undefined;
    if (hostAvailable) {
      bridgeRef.current?.runJob({
        frozenDocument,
        frozenRevision,
        sourcePath: wb.sourcePath,
        breakpoints,
      });
    } else {
      setStatusMessage(`Frozen revision #${frozenRevision} for simulation (browser fallback)`);
    }
  };

  const handleOpenRunDirClick = (): void => {
    if (hostAvailable) {
      bridgeRef.current?.openRunDirectory();
    }
  };

  const handleToggleShm = (): void => {
    if (!hostAvailable) return;
    if (shmStatus?.connected) {
      bridgeRef.current?.detachShm();
    } else if (shmMappingInput.trim()) {
      bridgeRef.current?.attachShm(shmMappingInput.trim(), 50);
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
    bridgeRef.current?.exportRaw(
      format,
      { startTime: bounds.minTime, endTime: bounds.maxTime },
      dataset,
    );
  };

  const handlePlotWidthChange = (widthPx: number): void => {
    plotWidthRef.current = widthPx;
    setPlotWidthPx(widthPx);
  };

  const handleCanvasRendered = (stats: ScopeRenderStats): void => {
    setLastStats(stats);

    if (
      runMeta?.envelopeMode === 'shared_buffer' &&
      dataset &&
      dataset.signals.length > 0 &&
      !stats.sharedBufferReceived
    ) {
      return;
    }

    const incompleteBannerRendered = Boolean(runMeta && !runMeta.isComplete);
    bridgeRef.current?.notifyScopeRendered({
      ...stats,
      incompleteBannerRendered,
      incompleteBannerText: incompleteBannerRendered ? incompleteBannerText : '',
      ...(runMeta
        ? {
            verifiedPrefixD: runMeta.verifiedPrefixD,
            isComplete: runMeta.isComplete,
            diagnosticCount: runMeta.diagnostics.length,
          }
        : {}),
    });
  };

  const handleSelectEventRow = (ev: DiscreteEventRecord): void => {
    setSelectedEvent(ev);
    if (activeCursor === 1) {
      setCursor1(ev.key.time);
    } else {
      setCursor2(ev.key.time);
    }
  };

  const handlePlaceComponent = (type: string, worldPt: Point) => {
    const existing = doc.components ?? [];
    let num = existing.length + 1;
    let id = `${type}_${num}`;
    while (existing.some((c) => c.id === id)) {
      num += 1;
      id = `${type}_${num}`;
    }
    const comp: ComponentDecl = {
      id,
      type,
      ...(type === 'R' ? { value: 10 } : {}),
      ...(type === 'L' ? { value: 1e-4 } : {}),
      ...(type === 'C' ? { value: 2.2e-4 } : {}),
      ...(type === 'Voltage' ? { value: 24 } : {}),
      ...(type === 'PI' ? { kp: 0.01, ki: 10, clockId: doc.clocks?.[0]?.clockId ?? 'sample' } : {}),
      ...(type === 'PID'
        ? { kp: 0.01, ki: 10, kd: 0, filterRadS: 1000, clockId: doc.clocks?.[0]?.clockId ?? 'sample' }
        : {}),
      ...(type === 'Gain' ? { gain: 1 } : {}),
      ...(type === 'CBlock'
        ? {
            blockName: id.toLowerCase(),
            cblock: {
              blockName: id.toLowerCase(),
              params: [{ id: 'kp', dtype: 'double', width: 1 }],
              inputs: [{ id: 'u', dtype: 'double', width: 1 }],
              outputs: [{ id: 'y', dtype: 'double', width: 1 }],
              state: [],
            },
          }
        : {}),
    };
    setWb((prev) => ({
      ...applyCanvasCommand(prev, createAddComponentCommand(comp, { ...worldPt, rotation: 0 })),
      activePlacementType: null,
      selectedIds: [id],
    }));
  };

  const handleOpenPeerInstance = (inst: InstanceDecl) => {
    const targetKind = inst.relativePath.endsWith('.ddec') ? 'circuit' : 'control';
    if (hostAvailable) {
      bridgeRef.current?.openPeerEditor(inst.relativePath, targetKind);
    } else {
      setWb((prev) =>
        applyPeerUnavailable(prev, {
          targetPath: inst.relativePath,
          targetKind,
          reason: 'Browser fallback mode: peer desktop editor is not attached.',
          targetSummary: `${inst.instanceId} -> ${inst.targetProjectId}`,
        }),
      );
    }
  };

  const handleAnalyzeTuning = (request: HostTuningAnalyzeRequest) => {
    if (hostAvailable) {
      bridgeRef.current?.analyzeTuning(request);
    } else {
      const localRes = computeLocalTuningFallback(request);
      setWb((prev) => ({ ...prev, tuningResult: localRes }));
      setStatusMessage('Computed local Bode / discretization preview (browser fallback)');
    }
  };

  // ---------- A4 Handlers ----------

  const handlePreviewModelDiff = () => {
    if (hostAvailable) {
      bridgeRef.current?.previewModelDiff({ path: wb.sourcePath, document: doc });
    } else {
      setStatusMessage('Model L1/L2 diff preview requested (host required for SPICE files)');
    }
    setWb((prev) =>
      prev.surfaceMode !== 'scope'
        ? applyDockLayoutChange(prev, { centerTab: 'l2' })
        : prev,
    );
  };

  const handleWindowSelect = (range: TimeWindowRange) => {
    setScopeSelectionMode('pan');
    setWb((prev) => ({ ...prev, shortWindowSelection: range }));
    setStatusMessage(
      `Box-selected L2 short window [${formatSIValue(range.startTime, 's')}, ${formatSIValue(range.endTime, 's')}]`,
    );
    if (hostAvailable) {
      bridgeRef.current?.previewShortWindow({
        startTime: range.startTime,
        endTime: range.endTime,
        gateSignalId: dataset?.signals[0]?.descriptor.id,
      });
    }
  };

  const handleAnalyzeSweepOverlay = (
    curvesToAnalyze: readonly SweepCurveInput[],
    displayFreqUnit: 'Hz' | 'rad/s' = 'Hz',
  ) => {
    if (hostAvailable) {
      bridgeRef.current?.analyzeSweepOverlay({
        curves: [...curvesToAnalyze],
        displayFreqUnit,
      });
    } else {
      const fallbackResult: SweepOverlayResult = {
        ok: true,
        displayFreqUnit,
        diagnostics: [],
        curves: curvesToAnalyze.map((c) => ({
          curveId: c.curveId,
          label: c.label,
          sourceKind: c.sourceKind,
          loopSign: c.loopSign ?? 1,
          operatingCondition: c.operatingCondition,
          missingBands: [],
          crossovers: [],
          points: c.points.map((pt) => {
            const omegaRadS =
              c.frequencyUnit === 'Hz' ? pt.freq * 2 * Math.PI : pt.freq;
            const freqHz = omegaRadS / (2 * Math.PI);
            const phaseDeg =
              (c.phaseUnit === 'rad' ? (pt.phase * 180) / Math.PI : pt.phase) +
              (c.loopSign === -1 ? 180 : 0);
            const valid =
              pt.valid !== false &&
              pt.settled !== false &&
              !pt.clipped &&
              !pt.unlocked &&
              !pt.modeChanged;
            return {
              omegaRadS,
              freqHz,
              magDb: pt.magDb,
              phaseDeg,
              valid,
              ...(pt.invalidReason ? { invalidReason: pt.invalidReason } : {}),
            };
          }),
        })),
      };
      setWb((prev) => ({ ...prev, sweepOverlayResult: fallbackResult }));
      setStatusMessage(`Analyzed ${fallbackResult.curves.length} sweep curve(s) (browser preview)`);
    }
  };

  const handleImportL0FromTuning = (kind: 'continuous' | 'discrete') => {
    if (!wb.tuningResult) return;
    const curve = convertTuningResultToSweepCurve(wb.tuningResult, kind);
    if (!curve) return;
    const nextCurves = upsertSweepCurve(wb.sweepCurves, curve);
    setWb((prev) => ({ ...prev, sweepCurves: nextCurves }));
    handleAnalyzeSweepOverlay(nextCurves);
  };

  const handleDrillDownBatchCase = (caseResult: BatchCaseResult) => {
    if (caseResult.runDir) {
      if (hostAvailable) {
        bridgeRef.current?.loadRunPath(caseResult.runDir);
      }
      setWb((prev) => applyDockLayoutChange(prev, { centerTab: 'scope', bottomOpen: true }));
      setStatusMessage(`Drilled down into batch case ${caseResult.caseId} (${caseResult.runDir})`);
      return;
    }
    if (caseResult.l2Result) {
      setWb((prev) => ({
        ...applyDockLayoutChange(prev, { centerTab: 'l2' }),
        l2ShortWindowResult: caseResult.l2Result!,
      }));
      setL2OverlayActive(true);
      setStatusMessage(`Drilled down into L2 batch case ${caseResult.caseId}`);
      return;
    }
    const caseDiags: DiagnosticItem[] =
      caseResult.diagnostics.length > 0
        ? caseResult.diagnostics
        : [
            {
              severity: caseResult.status === 'failed' ? 'error' : 'warning',
              code: `batch.${caseResult.status}`,
              pointer: caseResult.caseId,
              message:
                caseResult.notExecutedReason ??
                `Batch case ${caseResult.caseId} ended with status "${caseResult.status}".`,
            },
          ];
    setWb((prev) => ({
      ...applyDockLayoutChange(prev, { rightTab: 'diagnostics', rightOpen: true }),
      projectDiagnostics: caseDiags,
    }));
    setStatusMessage(`Opened diagnostics for batch case ${caseResult.caseId}`);
  };

  const deltaT = cursor1 !== null && cursor2 !== null ? cursor2 - cursor1 : null;
  const allProbeItems = useMemo(() => flattenProbeTreeItems(wb.probeTree), [wb.probeTree]);
  const cblockWizardComponent = useMemo(
    () => (doc.components ?? []).find((c) => c.id === wb.cblockWizardComponentId) ?? null,
    [doc.components, wb.cblockWizardComponentId],
  );
  const combinedDiagnostics: DiagnosticItem[] = useMemo(
    () => [
      ...wb.projectDiagnostics,
      ...schematicValidation.diagnostics.map((d) => ({
        severity: d.severity,
        code: d.code,
        pointer: d.pointer,
        message: d.message,
        suggestion: d.suggestion,
      })),
      ...wb.job.diagnostics,
    ],
    [wb.projectDiagnostics, schematicValidation.diagnostics, wb.job.diagnostics],
  );

  // Reusable Embedded Scope Section (renders OscilloscopeCanvas + signal sidebar + cursor/events)
  const renderScopeExperience = (embedded = false) => (
    <div className={`workspace-main ${embedded ? 'workspace-embedded' : ''}`}>
      <aside className="sidebar">
        <div className="panel-title">Signals</div>
        {!dataset && <div className="empty-hint">Waiting for fixture or run directory…</div>}
        {dataset && (
          <div className="signal-list">
            {dataset.signals.map((sig) => {
              const metrics = signalMetrics.get(sig.descriptor.id);
              const visible = sig.visible !== false;
              const envSig = envelopeSignalById.get(sig.descriptor.id);
              const pointLabel =
                sig.samples.length > 0
                  ? `${sig.samples.length} pts`
                  : sig.rawSampleCount !== undefined
                    ? `${sig.rawSampleCount} raw`
                    : envSig
                      ? `${envSig.bucketCount} bkt`
                      : '0 pts';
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
                    <span>{pointLabel}</span>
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
              envelopeSignals={envelopeDataset?.signals}
              overlaySeries={
                l2OverlayActive && wb.l2ShortWindowResult
                  ? wb.l2ShortWindowResult.dataset.signals
                  : undefined
              }
              overlayLabel={
                wb.l2ShortWindowResult?.openLoopLabel || OPEN_LOOP_REPLAY_LABEL
              }
              events={dataset.events}
              viewStart={viewStart}
              viewEnd={viewEnd}
              bounds={bounds}
              cursor1={cursor1}
              cursor2={cursor2}
              activeCursor={activeCursor}
              displayMode={displayMode}
              selectionMode={scopeSelectionMode}
              selectedWindow={wb.shortWindowSelection}
              selectedEventSequence={selectedEvent?.key.sequence ?? null}
              onViewChange={(s, e) => {
                setViewStart(s);
                setViewEnd(e);
              }}
              onCursorChange={(idx, t) => {
                if (idx === 1) setCursor1(t);
                else setCursor2(t);
              }}
              onWindowSelect={handleWindowSelect}
              onSelectEvent={(ev) => setSelectedEvent(ev)}
              onResetView={handleResetView}
              onPlotWidthChange={handlePlotWidthChange}
              onRendered={handleCanvasRendered}
            />
          ) : (
            <div className="canvas-placeholder">
              Load a built-in fixture (`B0 Buck`, `V01 RC`, `V01 RL`), open a JSON waveform file,
              open a Run Directory, or run the active project.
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
                <span>Δt: {deltaT !== null ? formatSIValue(deltaT, 's') : '—'}</span>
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
                      const envSig = envelopeSignalById.get(sig.descriptor.id);
                      let c1Cell = '—';
                      let c2Cell = '—';
                      let c1Jump = false;
                      let c2Jump = false;

                      if (sig.samples.length > 0) {
                        const p1 =
                          cursor1 !== null
                            ? sampleAtTime(sig.samples, cursor1, sig.descriptor.kind)
                            : { inRange: false, time: 0, value: null, atDiscontinuity: false };
                        const p2 =
                          cursor2 !== null
                            ? sampleAtTime(sig.samples, cursor2, sig.descriptor.kind)
                            : { inRange: false, time: 0, value: null, atDiscontinuity: false };
                        c1Cell = formatProbeCell(p1, sig.descriptor.unit);
                        c2Cell = formatProbeCell(p2, sig.descriptor.unit);
                        c1Jump = p1.atDiscontinuity;
                        c2Jump = p2.atDiscontinuity;
                      } else if (envSig) {
                        if (cursor1 !== null) {
                          const ep1 = sampleEnvelopeAtTime(envSig, cursor1);
                          c1Cell = formatEnvelopeProbeCell(ep1, sig.descriptor.unit);
                          c1Jump = ep1.atDiscontinuity;
                        }
                        if (cursor2 !== null) {
                          const ep2 = sampleEnvelopeAtTime(envSig, cursor2);
                          c2Cell = formatEnvelopeProbeCell(ep2, sig.descriptor.unit);
                          c2Jump = ep2.atDiscontinuity;
                        }
                      }

                      const m = signalMetrics.get(sig.descriptor.id);
                      return (
                        <tr key={sig.descriptor.id}>
                          <td style={{ color: sig.color }}>{sig.descriptor.id}</td>
                          <td className={c1Jump ? 'jump-cell' : ''}>{c1Cell}</td>
                          <td className={c2Jump ? 'jump-cell' : ''}>{c2Cell}</td>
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
  );

  return (
    <div className="workbench-shell">
      <header className="toolbar">
        <div className="toolbar-group">
          <span className="brand-title">DDEAsim Workbench</span>
          <div className="mode-switcher" role="group" aria-label="Workbench Mode">
            {(['scope', 'circuit', 'control'] as SurfaceMode[]).map((m) => (
              <button
                key={m}
                type="button"
                className={`btn btn-xs ${wb.surfaceMode === m ? 'btn-primary' : ''}`}
                onClick={() => handleSwitchSurfaceMode(m)}
                data-testid={`mode-btn-${m}`}
              >
                {m}
              </button>
            ))}
          </div>
          <span className="badge badge-mode">{mode}</span>
          <span className={`badge ${hostAvailable ? 'badge-host' : 'badge-browser'}`}>
            {hostAvailable ? 'WebView2 Host' : 'Browser Fallback'}
          </span>
          {runMeta && (
            <span
              className={`badge ${runMeta.isComplete ? 'badge-complete' : 'badge-incomplete'}`}
            >
              {runMeta.isComplete
                ? `COMPLETE · D=S=${runMeta.verifiedPrefixD}`
                : `${runMeta.status.toUpperCase()} · D=${runMeta.verifiedPrefixD}`}
            </span>
          )}
          {shmStatus?.connected && (
            <span className="badge badge-shm">
              SHM · D={shmStatus.verifiedPrefixD}/S={shmStatus.lastCommitS} · skip=
              {shmStatus.previewSkippedFrames}
            </span>
          )}
        </div>

        {/* Project / Undo / Save / Trust / Job Controls in A3 Modes */}
        {wb.surfaceMode !== 'scope' && (
          <div className="toolbar-group">
            <button type="button" className="btn" onClick={handleOpenProjectClick}>
              Open Project…
            </button>
            <button
              type="button"
              className="btn"
              disabled={wb.history.undoStack.length === 0}
              onClick={() => setWb((prev) => undoWorkbench(prev))}
            >
              Undo
            </button>
            <button
              type="button"
              className="btn"
              disabled={wb.history.redoStack.length === 0}
              onClick={() => setWb((prev) => redoWorkbench(prev))}
            >
              Redo
            </button>
            <button
              type="button"
              className={`btn ${dirty ? 'btn-primary' : ''}`}
              onClick={() => handleSaveProject(false)}
              data-testid="save-project-btn"
              title="Saves current draft (safe during running/paused without unfreezing active run)"
            >
              Save{dirty ? '*' : ''} (r{wb.history.modelRevision}/s{wb.savedRevision})
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => handleSaveProject(true)}
              title="Save view/dock layout metadata only without altering model digest"
            >
              Save View
            </button>
            <button
              type="button"
              className="btn"
              onClick={() =>
                bridgeRef.current?.validateProjectTree({ path: wb.sourcePath, document: doc })
              }
            >
              Validate
            </button>
            <button
              type="button"
              className="btn"
              onClick={() =>
                bridgeRef.current?.checkExternalDiff({ path: wb.sourcePath, document: doc })
              }
            >
              Check Diff
            </button>
          </div>
        )}

        {wb.surfaceMode !== 'scope' && (
          <div className="toolbar-group" data-testid="run-trust-bar">
            <span
              className={`badge ${wb.trust.trustGranted ? 'badge-complete' : 'badge-incomplete'}`}
              data-testid="trust-badge"
            >
              {wb.trust.trustGranted ? 'TRUSTED (NATIVE)' : 'READ-ONLY (UNTRUSTED)'}
            </span>
            {!wb.trust.trustGranted ? (
              <button
                type="button"
                className="btn btn-xs btn-secondary"
                onClick={() => bridgeRef.current?.grantTrust('native')}
                data-testid="grant-trust-btn"
              >
                Grant Native Trust
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-xs"
                onClick={() => bridgeRef.current?.revokeTrust()}
                data-testid="revoke-trust-btn"
              >
                Revoke
              </button>
            )}

            <input
              type="number"
              className="a3-input a3-input-xs"
              placeholder="BP tick"
              title="Breakpoint commit / tick"
              value={breakpointInput}
              onChange={(e) => setBreakpointInput(e.target.value)}
            />
            <button
              type="button"
              className="btn btn-primary"
              disabled={!runReadiness.allowed}
              title={
                runReadiness.allowed
                  ? 'Freeze snapshot & run simulation'
                  : runReadiness.reasons.join('; ')
              }
              onClick={handleRunJob}
              data-testid="job-run-btn"
            >
              Run
            </button>
            {wb.job.status === 'running' && (
              <button
                type="button"
                className="btn"
                disabled={!wb.job.runId}
                onClick={() => wb.job.runId && bridgeRef.current?.pauseJob(wb.job.runId)}
                data-testid="job-pause-btn"
              >
                Pause
              </button>
            )}
            {wb.job.status === 'paused' && (
              <button
                type="button"
                className="btn btn-primary"
                disabled={!wb.job.runId}
                onClick={() => wb.job.runId && bridgeRef.current?.resumeJob(wb.job.runId)}
                data-testid="job-resume-btn"
              >
                Resume
              </button>
            )}
            {jobActive && (
              <>
                <button
                  type="button"
                  className="btn"
                  disabled={!wb.job.runId}
                  onClick={() => wb.job.runId && bridgeRef.current?.cancelJob(wb.job.runId, false)}
                  data-testid="job-cancel-btn"
                >
                  Cancel
                </button>
                <button
                  type="button"
                  className="btn btn-danger"
                  disabled={!wb.job.runId}
                  onClick={() => wb.job.runId && bridgeRef.current?.cancelJob(wb.job.runId, true)}
                  data-testid="job-force-cancel-btn"
                >
                  Force Stop
                </button>
              </>
            )}
            {wb.job.status !== 'idle' && (
              <span className="badge badge-shm" data-testid="job-status-badge">
                {wb.job.status.toUpperCase()} · S={wb.job.S} · D={wb.job.D} ·{' '}
                {formatSIValue(wb.job.timeS, 's')}
                {wb.job.frozenRevision !== null ? ` · frozen#r${wb.job.frozenRevision}` : ''}
              </span>
            )}
          </div>
        )}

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
          {hostAvailable && (
            <button type="button" className="btn btn-secondary" onClick={handleOpenRunDirClick}>
              Open Run Dir…
            </button>
          )}
          <input
            ref={fileInputRef}
            type="file"
            accept=".json,.raw.json,.ddec,.ddea"
            onChange={handleFileInputChange}
            style={{ display: 'none' }}
          />
        </div>

        {hostAvailable && (
          <div className="toolbar-group">
            <input
              type="text"
              className="shm-input"
              value={shmMappingInput}
              onChange={(e) => setShmMappingInput(e.target.value)}
              placeholder="SHM mapping name"
              aria-label="Shared memory mapping name"
            />
            <button type="button" className="btn" onClick={handleToggleShm}>
              {shmStatus?.connected ? 'Detach SHM' : 'Attach SHM'}
            </button>
          </div>
        )}

        <div className="toolbar-group">
          <button
            type="button"
            className="btn"
            onClick={() => setDisplayMode((m) => (m === 'stacked' ? 'overlay' : 'stacked'))}
          >
            View: {displayMode === 'stacked' ? 'Stacked' : 'Overlay'}
          </button>
          <button
            type="button"
            className={`btn ${scopeSelectionMode === 'window' ? 'btn-primary' : ''}`}
            onClick={() =>
              setScopeSelectionMode((m) => (m === 'window' ? 'pan' : 'window'))
            }
            data-testid="scope-box-select-btn"
            title="Toggle box-select mode to select an L1 gate short window for L2 open-loop replay"
          >
            {scopeSelectionMode === 'window' ? 'Box-Select: ON' : 'Box-Select L2 Window'}
          </button>
          {l2OverlayActive && wb.l2ShortWindowResult && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => setL2OverlayActive(false)}
              data-testid="scope-clear-l2-overlay-btn"
            >
              Hide L2 Overlay
            </button>
          )}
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
          {runMeta && (
            <button
              type="button"
              className={`btn ${diagnosticsOpen ? 'btn-primary' : ''}`}
              onClick={() => setDiagnosticsOpen((v) => !v)}
            >
              Diagnostics ({runMeta.diagnostics.length})
            </button>
          )}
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

      {/* Read-only TrustGate Notice in A3 mode */}
      {wb.surfaceMode !== 'scope' && !wb.trust.trustGranted && (
        <div className="trust-banner" data-testid="trust-gate-banner">
          <span>
            <strong>Read-Only Inspection Mode:</strong>{' '}
            {wb.trust.readOnlyReason ??
              'Projects open untrusted by default. Native C-Block compilation or execution requires explicit Trust Grant.'}
          </span>
          <button
            type="button"
            className="btn btn-xs btn-primary"
            onClick={() => bridgeRef.current?.grantTrust('native')}
          >
            Grant Native Trust
          </button>
        </div>
      )}

      {/* Peer Editor Unavailable Inline Fallback */}
      {wb.peerFallback && (
        <div className="incomplete-banner" role="status" data-testid="peer-unavailable-banner">
          <div className="incomplete-banner-main">
            <span className="incomplete-banner-title">
              Peer {wb.peerFallback.targetKind.toUpperCase()} Editor Unavailable
            </span>
            <span className="incomplete-banner-meta">
              target={wb.peerFallback.targetPath} · {wb.peerFallback.reason}
              {wb.peerFallback.targetSummary ? ` · ${wb.peerFallback.targetSummary}` : ''}
            </span>
          </div>
          <button
            type="button"
            className="btn btn-xs"
            onClick={() => setWb((prev) => ({ ...prev, peerFallback: null }))}
          >
            Dismiss
          </button>
        </div>
      )}

      {runMeta && !runMeta.isComplete && (
        <div className="incomplete-banner" role="alert" data-testid="incomplete-banner">
          <div className="incomplete-banner-main">
            <span className="incomplete-banner-title">{incompleteBannerText}</span>
            <span className="incomplete-banner-meta">
              status={runMeta.status}
              {runMeta.terminationReason ? ` · reason=${runMeta.terminationReason}` : ''}
              {` · S=${runMeta.lastCommitS ?? '未知'}`}
              {runMeta.hasGap ? ` · gap@${runMeta.firstGapBlockSeq ?? '?'}` : ''}
              {runMeta.inferredCrash ? ' · inferredCrash' : ''}
            </span>
          </div>
          <button
            type="button"
            className="btn btn-diag-open"
            onClick={() => setDiagnosticsOpen((v) => !v)}
          >
            {diagnosticsOpen
              ? '隐藏诊断 (Hide Diagnostics)'
              : `查看诊断 (Diagnostics: ${runMeta.diagnostics.length})`}
          </button>
        </div>
      )}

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
                  {d.signalId || d.signal_id ? ` [${d.signalId ?? d.signal_id}]` : ''}:{' '}
                  {d.message}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {diagnosticsOpen && runMeta && (
        <section className="diagnostics-drawer" aria-label="Run Diagnostics">
          <div className="diagnostics-header">
            <div className="diagnostics-summary">
              <strong>Run Diagnostics</strong>
              <span>runId: {runMeta.runId}</span>
              <span>format: {runMeta.format}</span>
              <span>status: {runMeta.status}</span>
              <span>reason: {runMeta.terminationReason ?? '—'}</span>
              <span>S: {runMeta.lastCommitS ?? '未知'}</span>
              <span>D: {runMeta.verifiedPrefixD}</span>
              <span>firstGapBlockSeq: {runMeta.firstGapBlockSeq ?? '—'}</span>
              {runMeta.diagnosticsPath && <span>path: {runMeta.diagnosticsPath}</span>}
            </div>
            <button type="button" className="btn" onClick={() => setDiagnosticsOpen(false)}>
              Close
            </button>
          </div>
          <div className="diagnostics-table-wrap">
            {runMeta.diagnostics.length === 0 ? (
              <div className="empty-hint">No diagnostic entries recorded.</div>
            ) : (
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Severity</th>
                    <th>Code</th>
                    <th>Instance / Pointer</th>
                    <th>Time</th>
                    <th>Message</th>
                    <th>Suggestion</th>
                  </tr>
                </thead>
                <tbody>
                  {runMeta.diagnostics.map((d, idx) => (
                    <tr key={idx}>
                      <td className={`sev-${d.severity ?? 'info'}`}>{d.severity ?? 'info'}</td>
                      <td>
                        <code>{d.code ?? 'diag'}</code>
                      </td>
                      <td>{d.instancePath ?? d.pointer ?? d.sourceLocation ?? '—'}</td>
                      <td>{d.time !== undefined ? formatSIValue(d.time, 's') : '—'}</td>
                      <td className="diag-msg-cell">{d.message}</td>
                      <td>{d.suggestion ?? '—'}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        </section>
      )}

      {wb.surfaceMode === 'scope' ? (
        renderScopeExperience(false)
      ) : (
        <DockLayout
          layout={dockLayout}
          onLayoutChange={(patch) => setWb((prev) => applyDockLayoutChange(prev, patch))}
          probeCount={allProbeItems.length}
          diagnosticCount={combinedDiagnostics.length}
          leftProjectContent={
            <div className="project-dock-panel">
              <div className="panel-title">Composite Project Tree</div>
              <div className="inspector-kv">
                <span>Project</span>
                <code>{doc.projectId}</code>
              </div>
              <div className="inspector-kv">
                <span>Digest</span>
                <code>{computeModelDigest(doc).slice(0, 12)}…</code>
              </div>
              {wb.entryProjectId && (
                <div className="empty-hint">Entry: {wb.entryProjectId} · Editing and saving {wb.sourcePath}</div>
              )}

              <div className="panel-title" style={{ marginTop: 8 }}>
                Instances ({(doc.instances ?? []).length})
              </div>
              {(doc.instances ?? []).length === 0 ? (
                <div className="empty-hint">No sub-project instances.</div>
              ) : (
                (doc.instances ?? []).map((inst) => (
                  <div
                    key={inst.instanceId}
                    data-instance-id={inst.instanceId}
                    className={`signal-card ${wb.selectedIds.includes(inst.instanceId) ? 'selected-card' : ''}`}
                    onClick={() => setWb((prev) => ({ ...prev, selectedIds: [inst.instanceId] }))}
                    onDoubleClick={() => handleOpenPeerInstance(inst)}
                  >
                    <div className="signal-header">
                      <span className="signal-id">{inst.instanceId}</span>
                      <span className="signal-meta">{inst.fidelity ?? 'L1'}</span>
                    </div>
                    <div className="signal-sub">
                      <span>{inst.targetProjectId}</span>
                      <span>{inst.relativePath}</span>
                    </div>
                  </div>
                ))
              )}

              <div className="panel-title" style={{ marginTop: 8 }}>
                Components ({(doc.components ?? []).length})
              </div>
              <div className="comp-chip-list">
                {(doc.components ?? []).map((c) => (
                  <button
                    key={c.id}
                    type="button"
                    className={`btn btn-xs ${wb.selectedIds.includes(c.id) ? 'btn-primary' : ''}`}
                    onClick={() => setWb((prev) => ({ ...prev, selectedIds: [c.id] }))}
                  >
                    {c.id} ({c.type})
                  </button>
                ))}
              </div>
            </div>
          }
          leftProbesContent={
            <ProbeTreePanel
              probeTree={wb.probeTree}
              selectedProbeKeys={wb.selectedProbeKeys}
              highlightedProbeKey={wb.highlightedProbeKey}
              onToggleProbeKey={(k) => setWb((prev) => toggleProbeSelection(prev, k))}
              onHighlightProbeKey={(k) => setWb((prev) => ({ ...prev, highlightedProbeKey: k }))}
              onRenameRootProbe={(probeId, nextName) =>
                setWb((prev) => renameProbeInWorkbench(prev, probeId, nextName))
              }
              onAddProbe={() => {
                const idx = (doc.probes ?? []).length + 1;
                setWb((prev) =>
                  applyCanvasCommand(
                    prev,
                    createAddProbeCommand({
                      probeId: `p_${idx}`,
                      name: `Probe ${idx}`,
                      unit: 'V',
                      dtype: 'double',
                      policy: 'commit',
                      side: 'left',
                    }),
                  ),
                );
              }}
            />
          }
          leftLibraryContent={
            <div className="library-dock-panel">
              <div className="panel-title">
                {doc.kind === 'circuit' ? 'DDEACircuit Elements' : 'DDEAControl Blocks'}
              </div>
              <div className="empty-hint">
                Click a block type, then click on the canvas to place it.
              </div>
              <div className="library-grid">
                {(doc.kind === 'circuit' ? CIRCUIT_PALETTE : CONTROL_PALETTE).map((typeName) => (
                  <button
                    key={typeName}
                    type="button"
                    className={`btn ${wb.activePlacementType === typeName ? 'btn-primary' : ''}`}
                    onClick={() =>
                      setWb((prev) => ({
                        ...prev,
                        activePlacementType:
                          prev.activePlacementType === typeName ? null : typeName,
                      }))
                    }
                  >
                    {typeName}
                  </button>
                ))}
              </div>
            </div>
          }
          centerSchematicContent={
            <SchematicCanvas
              document={doc}
              validation={schematicValidation}
              selectedIds={wb.selectedIds}
              readOnly={jobActive}
              activePlacementType={wb.activePlacementType}
              highlightedNetId={wb.highlightedNetId}
              onExecuteCommand={(cmd) => setWb((prev) => applyCanvasCommand(prev, cmd))}
              onSelectionChange={(ids) => setWb((prev) => ({ ...prev, selectedIds: ids }))}
              onPlaceComponent={handlePlaceComponent}
              onOpenPeerInstance={handleOpenPeerInstance}
              onOpenCBlock={(comp) =>
                setWb((prev) => ({
                  ...prev,
                  cblockWizardComponentId: comp.id,
                  cblockGeneratedHeader: comp.cblock
                    ? generateLocalCBlockHeader(toCBlockHeaderSpec(comp.cblock))
                    : '',
                  cblockPendingDiff: null,
                  cblockDiagnostics: [],
                }))
              }
            />
          }
          centerScopeContent={renderScopeExperience(true)}
          centerTuningContent={
            <TuningBodePanel
              document={doc}
              selectedIds={wb.selectedIds}
              result={wb.tuningResult}
              onAnalyze={handleAnalyzeTuning}
              onApplyL1={hostAvailable && canApplyBuckTuning(wb) ? (pi) => {
                const next = applyBuckTuning(wb, pi);
                setWb(next);
                bridgeRef.current?.validateProjectTree({ path: next.sourcePath, document: next.history.present });
                setStatusMessage(`Applied L1 PI to ctrl_pi · kp=${pi.kp}, ki=${pi.ki}, bias=${pi.bias}`);
              } : undefined}
              onHighlightLoopNodes={(nodeIds) =>
                setWb((prev) => ({
                  ...prev,
                  selectedIds: nodeIds,
                  history: applyDockLayoutChange(prev, { centerTab: 'schematic' }).history,
                }))
              }
            />
          }
          centerL2Content={
            <ModelL2Panel
              document={doc}
              modelDiff={wb.modelDiffReport}
              doublePulseResult={wb.doublePulseResult}
              selectedWindow={wb.shortWindowSelection}
              shortWindowPreview={wb.shortWindowPreview}
              l2Result={wb.l2ShortWindowResult}
              availableGateSignals={(dataset?.signals ?? []).map((s) => s.descriptor.id)}
              onPreviewDiff={handlePreviewModelDiff}
              onLoadDoublePulse={(compId) => {
                lastL2RequestKindRef.current = 'dpt';
                bridgeRef.current?.loadDoublePulse({
                  path: wb.sourcePath,
                  componentId: compId,
                  document: doc,
                });
              }}
              onPreviewShortWindow={(params) => {
                setWb((prev) => ({
                  ...prev,
                  shortWindowSelection: { startTime: params.startTime, endTime: params.endTime },
                }));
                bridgeRef.current?.previewShortWindow(params);
              }}
              onRunShortWindow={(params) => {
                lastL2RequestKindRef.current = 'shortWindow';
                setWb((prev) => ({
                  ...prev,
                  shortWindowSelection: { startTime: params.startTime, endTime: params.endTime },
                }));
                bridgeRef.current?.runShortWindow(params);
              }}
              onSelectComponent={(compId) =>
                setWb((prev) => ({
                  ...applyDockLayoutChange(prev, { centerTab: 'schematic', rightTab: 'inspector' }),
                  selectedIds: [compId],
                }))
              }
              onEnableScopeBoxSelect={() => {
                setScopeSelectionMode('window');
                setWb((prev) => applyDockLayoutChange(prev, { centerTab: 'scope' }));
              }}
              onShowL2InScope={(res) => {
                setWb((prev) => ({
                  ...applyDockLayoutChange(prev, { centerTab: 'scope' }),
                  l2ShortWindowResult: res,
                }));
                setL2OverlayActive(true);
              }}
            />
          }
          centerSweepContent={
            <SweepOverlayPanel
              curves={wb.sweepCurves}
              overlayResult={wb.sweepOverlayResult}
              importDiagnostics={wb.sweepImportDiagnostics}
              tuningResult={wb.tuningResult}
              reportExportStatus={wb.reportExportStatus}
              onImportCurve={(params) => {
                if (hostAvailable) {
                  bridgeRef.current?.importSweepCurve(params);
                } else if (params.contentText) {
                  try {
                    const parsed = JSON.parse(params.contentText) as SweepCurveInput;
                    const nextCurves = upsertSweepCurve(wb.sweepCurves, parsed);
                    setWb((prev) => ({
                      ...prev,
                      sweepCurves: nextCurves,
                      sweepImportDiagnostics: [],
                    }));
                    handleAnalyzeSweepOverlay(nextCurves);
                  } catch (err) {
                    setWb((prev) => ({
                      ...prev,
                      sweepImportDiagnostics: [
                        {
                          severity: 'error',
                          code: 'sweep.parse_error',
                          message: err instanceof Error ? err.message : String(err),
                        },
                      ],
                    }));
                  }
                }
              }}
              onImportL0FromTuning={handleImportL0FromTuning}
              onRemoveCurve={(curveId) => {
                const nextCurves = wb.sweepCurves.filter((c) => c.curveId !== curveId);
                setWb((prev) => ({ ...prev, sweepCurves: nextCurves }));
                if (nextCurves.length > 0) {
                  handleAnalyzeSweepOverlay(nextCurves);
                } else {
                  setWb((prev) => ({ ...prev, sweepOverlayResult: null }));
                }
              }}
              onAnalyzeOverlay={(freqUnit) => handleAnalyzeSweepOverlay(wb.sweepCurves, freqUnit)}
              onExportReport={(format) => {
                bridgeRef.current?.exportComparisonReport({
                  format,
                  title: `${doc.projectId} Sweep & Batch Comparison`,
                  sweepOverlay: wb.sweepOverlayResult,
                  batchSummary: wb.batchSummary,
                });
              }}
            />
          }
          centerBatchContent={
            <BatchPanel
              batchSummary={wb.batchSummary}
              runMeta={runMeta}
              reportExportStatus={wb.reportExportStatus}
              onLoadBatch={(path) => bridgeRef.current?.loadBatch(path)}
              onRunBatch={(spec) => bridgeRef.current?.runBatch(spec)}
              onCancelBatch={(batchId) => bridgeRef.current?.cancelBatch(batchId)}
              onDrillDownCase={handleDrillDownBatchCase}
              onExportReport={(format) => {
                bridgeRef.current?.exportComparisonReport({
                  format,
                  title: `${doc.projectId} Batch & Sweep Comparison`,
                  sweepOverlay: wb.sweepOverlayResult,
                  batchSummary: wb.batchSummary,
                });
              }}
            />
          }
          rightInspectorContent={
            <InspectorPanel
              document={doc}
              selectedIds={wb.selectedIds}
              readOnly={jobActive}
              onExecuteCommand={(cmd) => setWb((prev) => applyCanvasCommand(prev, cmd))}
              onOpenCBlockWizard={(comp) =>
                setWb((prev) => ({
                  ...prev,
                  cblockWizardComponentId: comp.id,
                  cblockGeneratedHeader: comp.cblock
                    ? generateLocalCBlockHeader(toCBlockHeaderSpec(comp.cblock))
                    : '',
                  cblockPendingDiff: null,
                  cblockDiagnostics: [],
                }))
              }
              onOpenPeerEditor={handleOpenPeerInstance}
              onPreviewModelDiff={handlePreviewModelDiff}
            />
          }
          rightDiagnosticsContent={
            <div className="diagnostics-dock-panel">
              <div className="panel-title">
                A3 Validation &amp; Job Diagnostics ({combinedDiagnostics.length})
              </div>
              {combinedDiagnostics.length === 0 ? (
                <div className="empty-hint">No diagnostics. Schematic &amp; tree valid.</div>
              ) : (
                <div className="diag-cards">
                  {combinedDiagnostics.map((d, i) => (
                    <div key={i} className="signal-card">
                      <div className="signal-header">
                        <span className={`sev-${d.severity ?? 'error'}`}>
                          {(d.severity ?? 'error').toUpperCase()}
                        </span>
                        <code>{d.code ?? 'diag'}</code>
                      </div>
                      <div className="diag-msg-cell">{d.message}</div>
                      {d.pointer && <div className="empty-hint">{d.pointer}</div>}
                    </div>
                  ))}
                </div>
              )}
            </div>
          }
          bottomContent={
            dockLayout.centerTab !== 'scope' ? renderScopeExperience(true) : undefined
          }
        />
      )}

      <CBlockWizardModal
        open={Boolean(cblockWizardComponent)}
        component={cblockWizardComponent}
        generatedHeader={wb.cblockGeneratedHeader}
        pendingDiff={wb.cblockPendingDiff}
        diagnostics={wb.cblockDiagnostics}
        trustGranted={wb.trust.trustGranted}
        buildResult={wb.cblockBuildResult}
        activeJobRunId={wb.job.runId}
        activeJobStatus={wb.job.status}
        onGenerateHeader={(spec) => {
          if (hostAvailable) {
            bridgeRef.current?.generateCBlockHeader(spec);
          } else {
            setWb((prev) => ({
              ...prev,
              cblockGeneratedHeader: generateLocalCBlockHeader(spec),
              cblockDiagnostics: [],
            }));
          }
        }}
        onImportHeader={(portTable, headerText) => {
          if (hostAvailable) {
            bridgeRef.current?.importCBlockHeader(portTable, headerText);
          } else {
            setWb((prev) => ({
              ...prev,
              cblockPendingDiff: {
                parsedSpec: portTable,
                added: [],
                removed: [],
                typeChanged: [],
                widthChanged: [],
                unchanged: [
                  ...portTable.params.map((f) => ({ section: 'params', ...f })),
                  ...portTable.inputs.map((f) => ({ section: 'inputs', ...f })),
                  ...portTable.outputs.map((f) => ({ section: 'outputs', ...f })),
                  ...portTable.state.map((f) => ({ section: 'state', ...f })),
                ],
              },
              cblockDiagnostics: [],
            }));
          }
        }}
        onConfirmApply={(spec: CBlockSpec) => {
          if (!cblockWizardComponent) return;
          setWb((prev) =>
            applyCBlockSpecConfirmation(
              prev,
              cblockWizardComponent.id,
              spec,
              doc.clocks?.[0]?.clockId ?? 'sample',
            ),
          );
          setStatusMessage(`Updated C-Block "${cblockWizardComponent.id}" ports`);
        }}
        onGrantTrust={() => bridgeRef.current?.grantTrust('native')}
        onCompileCBlock={(config) => {
          if (!cblockWizardComponent) return;
          bridgeRef.current?.compileCBlock({
            sourcePath: wb.sourcePath,
            document: doc,
            componentId: cblockWizardComponent.id,
            config,
          });
        }}
        onDebugRunCBlock={({ config, breakpoints, pauseForDebugger }) => {
          if (!cblockWizardComponent) return;
          bridgeRef.current?.debugRunCBlock({
            sourcePath: wb.sourcePath,
            document: doc,
            componentId: cblockWizardComponent.id,
            config,
            breakpoints,
            pauseForDebugger,
          });
        }}
        onForceStop={() => {
          if (wb.job.runId) {
            bridgeRef.current?.cancelJob(wb.job.runId, true);
          }
        }}
        onClose={() =>
          setWb((prev) => ({
            ...prev,
            cblockWizardComponentId: null,
            cblockPendingDiff: null,
            cblockDiagnostics: [],
          }))
        }
      />

      <ExternalDiffModal
        open={wb.externalDiffOpen}
        diff={wb.externalDiff}
        dirtyEditCount={wb.history.modelRevision}
        overrideCount={
          (doc.instances ?? []).reduce(
            (acc, i) => acc + Object.keys(i.overrides ?? {}).length,
            0,
          ) + (doc.pathOverrides ?? []).length
        }
        onRecheck={() =>
          bridgeRef.current?.checkExternalDiff({ path: wb.sourcePath, document: doc })
        }
        onClose={() => setWb((prev) => ({ ...prev, externalDiffOpen: false }))}
      />

      <footer className="status-bar">
        <span>{statusMessage}</span>
        <span>
          {wb.surfaceMode !== 'scope'
            ? `Mode: ${wb.surfaceMode} · ${doc.projectId} · rev=${wb.history.modelRevision} (saved=${wb.savedRevision})`
            : `View: [${formatSIValue(viewStart, 's')}, ${formatSIValue(viewEnd, 's')}]`}
          {lastStats
            ? envelopeMeta
              ? ` · SharedBuf #${envelopeMeta.generation ?? 1}: ${lastStats.envelopeBucketCount ?? 0} buckets / ${lastStats.rawSampleCount} raw`
              : ` · Rendered ${lastStats.renderedVertexCount} vertices / ${lastStats.rawSampleCount} raw samples`
            : ''}
        </span>
      </footer>
    </div>
  );
};
