import React, { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { PcbClient, PcbWorkbench, pcbExtensions } from '@ddea/pcb';
import '../../pcb/src/pcb.css';
import {
  OPEN_LOOP_REPLAY_LABEL,
  OscilloscopeCanvas,
  type VerticalRange,
  formatSIValue,
  type AppMode,
  type DiscreteEventRecord,
  type EnvelopeDataset,
  type ScopeRenderStats,
  type ScopeSelectionMode,
  type SignalDisplayMode,
  type TimeWindowRange,
  type WaveformDataset,
} from '@ddea/scope';
import {
  SchematicCanvas,
  computeModelDigest,
  createAddComponentCommand,
  scopeInputCount,
  createUpdateComponentPropsCommand,
  createEmptyDocument,
  validateSchematic,
  type CBlockSpec,
  type CanvasCommand,
  type InstanceDecl,
  type Point,
  type SchematicDocument,
} from '@ddea/canvas';
import {
  WorkbenchBridge,
  isWebViewHostAvailable,
  triggerBrowserDownload,
  toCBlockHeaderSpec,
  type BatchCaseResult,
  type CBlockHeaderSpec,
  type DeviceSolveRequest,
  type DiagnosticItem,
  type HostExportCompletedPayload,
  type HostExportErrorPayload,
  type HostFixtureErrorPayload,
  type HostTuningAnalyzeRequest,
  type L2ShortWindowResult,
  type RunLoadedMetadata,
  type ScopeEnvelopeBufferMeta,
  type ShmStatusPayload,
  type SweepCurveInput,
  type SweepOverlayResult,
} from './bridge.js';
import type { BuiltinFixtureId } from './fixtures.js';
import {
  applyTuningEdit,
  beginTuning,
  receiveTuning,
  applyCanvasCommand,
  applyDraftRestore,
  openDraftCopy,
  applyCBlockSpecConfirmation,
  applyDockLayoutChange,
  applyExternalDiff,
  applyJobStatus,
  applyPeerUnavailable,
  navigateProject,
  type Navigation,
  applyProjectSaved,
  applyProjectTreeValidated,
  clearControlInspection,
  applyTrustStatus,
  canApplyPiTuning,
  convertTuningResultToSweepCurve,
  createBlankWorkspace,
  createInitialWorkbenchState,
  flattenProbeTreeItems,
  getJobRunReadiness,
  isJobActive,
  isLayoutDirty,
  isModelDirty,
  isWorkbenchDirty,
  normalizeBatchSummary,
  prepareJobRun,
  redoWorkbench,
  resolveDockLayout,
  undoWorkbench,
  upsertSweepCurve,
  type SurfaceMode,
  type WorkbenchState,
} from './workbenchState.js';
import { computeLocalTuningFallback } from './tuningAdapter.js';
import { DockLayout } from './components/DockLayout.js';
import { ScopeInputs } from './components/ScopeInputs.js';
import { ScopeReadingsTable, ScopeRulerStrip } from './components/ScopeRulerBar.js';
import {
  addRulerToState,
  cycleActiveRulerInState,
  getRulerDeltaInfo,
  initRulerState,
  moveRulerInState,
  removeRulerFromState,
  selectRulerInState,
  setDeltaPairSlotInState,
  swapDeltaPairInState,
  toggleRulerValuesInState,
  type ScopeRulerState,
} from './scopeRulers.js';
import { ScopeSession, ScopeSessions, type ScopeBaseline, type ScopePanel, useSignalMetrics } from './scopeSession.js';
import { circuitInterfaces, projectNetworkTags, withNetworkTags } from './networkTags.js';
import { InspectorPanel } from './components/InspectorPanel.js';
import { CBlockWizardModal } from './components/CBlockWizardModal.js';
import { CBlockComparison } from './components/CBlockComparison.js';
import { StudyDetails, StudyPath, studyIdentity } from './components/StudyDetails.js';
import { captureControlRecord, type ControlRecord, type DebugOrigin } from './cblockVectors.js';
import { ExternalDiffModal } from './components/ExternalDiffModal.js';
import { TuningBodePanel } from './components/TuningBodePanel.js';
import { DeviceResult, ModelL2Panel } from './components/ModelL2Panel.js';
import { ComponentLibrary, componentLabel } from './components/ComponentLibrary.js';
import { Icon, StudioDialog, Tool, type PanelId } from './components/StudioTools.js';
import { UpgradeCopy } from './components/UpgradeCopy.js';
import { defaultRun, frequencyGrid, SimulationSettings } from './components/SimulationSettings.js';
import { defaultGateVoltage, defaultThresholdVoltage, isSignalSource, signalDefaults, previewSignalBatches } from './signals.js';
import { withMeasurementPlan, incompleteWiring, instrumentDiagram, instrumentCommand, isLocalSignalDiagram, scopeSignalIds, localInstrumentSignals, voltageProbeEnvelope, voltageObservations } from './measurements.js';
import { canPlaceComponent, createCatalogComponent } from './componentCatalog.js';
import { runPreflight } from './runPreflight.js';
import { newWiredCircuit } from './wiredCircuit.js';
import { isCircuitL1 } from './circuitExperiment.js';
import { isCoupled, jointDiagram } from './coupling.js';
import { jointAnalysis, jointDesign, type JointTarget } from './jointTuning.js';
import { CircuitHierarchy } from './components/CircuitHierarchy.js';
import { circuitDiagnostics, CircuitReview, diagnosticTargets, useCircuitReview } from './circuitReview.js';
import { canCreateControlExperiment, checkControlWiring, controlDraft, createControlExperiment, isUnifiedControl } from './controlInspection.js';
import { ControlInspectionPanel } from './components/ControlInspectionPanel.js';
import { ControlTemplate } from './components/ControlTemplate.js';
import { ControlEventDetails, JointEventSearch, eventValue, instancePath } from './components/ControlEventDetails.js';
import { HardwareTimingButton } from './components/HardwareTimeline.js';
import { hasHardwareSamples } from './hardwareTrace.js';
import { PowerReport } from './components/PowerReport.js';
import { editorDraftMaxBytes, inspectEditorDraft, serializeEditorDraft } from './editorDraft.js';
import { localEnvelope, useScopeWindow } from './scopeWindow.js';
import { driveError } from './controllerWiring.js';
import { changeResistance, loadError } from './resistance.js';
import { circuitAnalysis } from './circuitAnalysis.js';
import { defaultDevice, deviceRequest, verifiedDeviceResult } from './simulation.js';
import { SweepOverlayPanel } from './components/SweepOverlayPanel.js';
import { SmallSignalPanel, useSmallSignal } from './components/SmallSignalPanel.js';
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

function formatSurfaceMode(mode: SurfaceMode | AppMode): string {
  switch (mode) {
    case 'scope':
      return '示波器';
    case 'circuit':
      return '电路';
    case 'control':
      return '控制算法';
  }
}

function formatJobStatus(status: WorkbenchState['job']['status'] | string): string {
  switch (status) {
    case 'idle':
      return '空闲';
    case 'accepted':
      return '已受理';
    case 'running':
      return '运行中';
    case 'paused':
      return '已暂停';
    case 'completed':
      return '已完成';
    case 'failed':
      return '失败';
    case 'cancelled':
      return '已取消';
    default:
      return status;
  }
}

function formatSeverity(severity?: string): string {
  switch (severity?.toLowerCase()) {
    case 'fatal':
      return '致命';
    case 'error':
      return '错误';
    case 'warning':
      return '警告';
    case 'info':
      return '信息';
    default:
      return severity ?? '信息';
  }
}

export function buildIncompleteBannerText(meta: RunLoadedMetadata | null): string {
  if (!meta || meta.isComplete) return '';
  const dLabel = meta.verifiedPrefixD > 0 ? String(meta.verifiedPrefixD) : '未知';
  return `不完整前缀（截至 D=${dLabel}）`;
}

function generateLocalCBlockHeader(spec: CBlockHeaderSpec): string {
  const guard = `DDEA_CBLOCK_${spec.blockName.toUpperCase()}_H`;
  const emit = (name: string, fields: CBlockHeaderSpec['params']) => {
    const body =
      fields.length === 0
        ? '    uint8_t _reserved;'
        : fields
            .map((f) => `    ${f.dtype === 'bool' ? 'uint8_t' : f.dtype} ${f.id}${f.width > 1 ? `[${f.width}]` : ''};`)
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
  const [controlRecord, setControlRecord] = useState<ControlRecord>();
  const debugSource = useRef<{ componentId: string; origin: DebugOrigin; runId?: string } | undefined>(undefined);
  const [compareCBlock, setCompareCBlock] = useState(false);
  const [baseline, setBaseline] = useState<ScopeBaseline | null>(null);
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
  const [rulerState, setRulerState] = useState<ScopeRulerState>(() => initRulerState(0, 1e-3));
  const [displayMode, setDisplayMode] = useState<SignalDisplayMode>('stacked');
  const [scopeDetails, setScopeDetails] = useState(false);
  const [selectedEvent, setSelectedEvent] = useState<DiscreteEventRecord | null>(null);
  const [eventPage, setEventPage] = useState(0);
  const eventsPerPage = 100;
  const [statusMessage, setStatusMessage] = useState<string>('就绪');
  const [errorBanner, setErrorBanner] = useState<HostFixtureErrorPayload | null>(null);
  const [lastStats, setLastStats] = useState<ScopeRenderStats | null>(null);

  // A3 Workbench State
  const [wb, setWb] = useState<WorkbenchState>(() => {
    const surface = typeof window !== 'undefined' && new URLSearchParams(window.location.search).get('surface');
    // 带文件启动时等待实际工程或波形，不要提前发送示例的渲染回执。
    return !hostAvailable || surface === 'circuit' || surface === 'control'
      ? createBlankWorkspace(mode) : createInitialWorkbenchState('scope');
  });
  const workspaceTabs = useRef<Partial<Record<AppMode, WorkbenchState>>>({});
  // 宿主按发送顺序处理 project.save。回执只能确认提交时的布局，不能抹掉后来的拖动。
  const submittedSaves = useRef<Pick<WorkbenchState['history'], 'modelRevision' | 'present'>[]>([]);
  const navigation = useRef<Navigation>('open');
  const [navigating, setNavigating] = useState(false);
  const [choices, setChoices] = useState<InstanceDecl[]>([]);
  const [pendingLeave, setPendingLeave] = useState<{ go: () => void; project: string } | null>(null);
  const [panel, setPanel] = useState<PanelId | null>(null);
  const closePanel = () => setPanel(null);
  const [settings, setSettings] = useState(defaultRun);
  const localDataset = useRef(false);
  const { device, breakpoint: breakpointInput } = settings;
  const [scopeSelectionMode, setScopeSelectionMode] = useState<ScopeSelectionMode>('pan');
  const [l2OverlayActive, setL2OverlayActive] = useState<boolean>(false);
  const [circuitRequest, setCircuitRequest] = useState<HostTuningAnalyzeRequest>();
  const [devicePhase, setDevicePhase] = useState<'idle' | 'preparing' | 'solving' | 'stopping'>('idle');
  const [deviceError, setDeviceError] = useState('');
  const [deviceResult, setDeviceResult] = useState<L2ShortWindowResult>();
  const [deviceFull, setDeviceFull] = useState(false);
  const pendingDevice = useRef<{ request: DeviceSolveRequest; revision: number; solving: boolean } | null>(null);
  const popup = useScopeWindow();
  type Measurement = { model: SchematicDocument; ids: string[]; runId?: string; revision?: number };
  const measurement = useRef<Measurement | null>(null);
  const lastComplete = useRef<{ source: Measurement; dataset: WaveformDataset; meta: RunLoadedMetadata } | null>(null);
  const [displayedRevision, setDisplayedRevision] = useState<number>();
  const [scopeIds, setScopeIds] = useState<string[]>([]);
  const [sessions] = useState(() => new ScopeSessions());
  const [activeDock, setActiveDock] = useState<string>();
  const docked = useRef(new Set<string>());
  const [verticalRanges, setVerticalRanges] = useState(new Map<string, VerticalRange>());
  const [previewing, setPreviewing] = useState(false);
  const previewFrame = useRef<number | undefined>(undefined);
  const stopPreview = () => {
    if (previewFrame.current !== undefined) cancelAnimationFrame(previewFrame.current);
    previewFrame.current = undefined;
    setPreviewing(false);
  };

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const draftInputRef = useRef<HTMLInputElement | null>(null);
  const [draftConflict, setDraftConflict] = useState<SchematicDocument | null>(null);
  const [draftPending, setDraftPending] = useState(false);
  const bridgeRef = useRef<WorkbenchBridge | null>(null);
  const [pcbActive, setPcbActive] = useState(false);
  const [pcbClient] = useState(() => new PcbClient((type, payload) => {
    if (!bridgeRef.current || !hostAvailable) throw new Error('未连接桌面宿主');
    bridgeRef.current.send(type, payload);
  }));
  const recordRun = useRef<string | undefined>(undefined);
  const [recordFollowing, setRecordFollowing] = useState(true);
  const followRecord = useRef(true);
  const setFollowing = (follow: boolean) => {
    followRecord.current = follow;
    setRecordFollowing(follow);
  };
  const lastEnvelopeReqRef = useRef<string>('');
  const lastA3RenderedKeyRef = useRef<string>('');
  const lastL2RequestKindRef = useRef<'shortWindow' | 'dpt'>('shortWindow');

  const doc = wb.history.present;
  useEffect(() => {
    if (!wb.editConflict) return;
    setErrorBanner({ source: '画布', message: '编辑时工程版本已变化，本次操作未提交。请重新选择目标。', diagnostics: [] });
    setWb(prev => ({ ...prev, editConflict: false }));
  }, [wb.editConflict]);
  const local = isLocalSignalDiagram(doc);
  const generic = isCircuitL1(doc);
  const coupled = isCoupled(doc);
  const [upgrade, setUpgrade] = useState<{ copy: string; original: string }>();
  const canUpgrade = wb.requiresSaveAs && (doc.experiment?.workload as { mode?: string })?.mode === 'pi';
  const unified = isUnifiedControl(doc) && doc.kind === 'control';
  const controlResult = runMeta?.engine === 'control-unified/1';
  const nativeResult = runMeta?.engine === 'cblock-runner/1' && dataset ? {
    meta: runMeta, events: dataset.events, origin: debugSource.current?.runId === runMeta.runId ? debugSource.current.origin : undefined,
  } : undefined;
  const hardwareResult = useMemo(() => runMeta?.engine === 'circuit-l1/1' &&
    !!dataset && hasHardwareSamples(dataset.events), [dataset, runMeta?.engine]);
  const jointResult = useMemo(() => runMeta?.engine === 'circuit-l1/1' &&
    (hardwareResult || !!dataset?.events.some(e => instancePath(e) !== undefined)), [dataset, runMeta?.engine, hardwareResult]);
  const controlEvents = controlResult || jointResult || !!nativeResult;
  const sourcePath = unified && wb.requiresSaveAs ? null : wb.sourcePath;
  const level = local || doc.kind === 'control' ? 'L1' : settings.level;
  const showingLocal = localDataset.current;
  const diagram = useMemo(() => instrumentDiagram(doc), [doc]);
  const scopes = useMemo(() => (diagram.components ?? []).filter(c => c.type === 'Scope'), [diagram]);
  useEffect(() => {
    for (const id of popup.targets.keys()) {
      if (id && !scopes.some(c => c.id === id)) popup.dismiss(id);
    }
    for (const id of sessions.views.keys()) {
      if (!scopes.some(c => c.id === id)) sessions.views.delete(id);
    }
    for (const id of docked.current) {
      if (!scopes.some(c => c.id === id)) docked.current.delete(id);
    }
  }, [sessions, scopes, popup.targets, popup.dismiss]);
  const inspectable = doc.kind === 'control' || isUnifiedControl(doc) || !!doc.experiment?.controls ||
    !!doc.instances?.length || !!wb.controlInspection;
  const canExportControl = doc.kind === 'control' && !doc.experimentRoot && !wb.draftOrigin &&
    !doc.instances?.length && !doc.resources?.length && !doc.module &&
    !doc.components?.some(c => c.type === 'CBlock');
  const inspectionDocument = useMemo(() => controlDraft(doc, settings), [doc, settings]);
  useEffect(() => {
    const requestId = wb.controlRequestId;
    if (!requestId) return;
    const timeout = window.setTimeout(() => setWb(prev => prev.controlRequestId !== requestId ? prev :
      { ...prev, ...clearControlInspection, controlInspectionError: '控制静态预检超时，请检查桌面宿主后重试。' }), 30000);
    return () => window.clearTimeout(timeout);
  }, [wb.controlRequestId]);
  const wiringV2 = doc.experiment?.wiringVersion === 2;
  const driveProblem = useMemo(() => wiringV2 ? undefined : driveError(doc), [doc, wiringV2]);
  const loadProblem = useMemo(() => wiringV2 ? undefined : loadError(doc), [doc, wiringV2]);
  const pwmDevices = useMemo(() => diagram.components?.filter(c => c.type === 'PWM') ?? [], [diagram]);
  const offDevices = useMemo(() => {
    if (diagram.experiment?.wiringVersion === 2) return [];
    const parts = new Map(diagram.components?.map(c => [c.id, c]));
    return (diagram.connections ?? []).flatMap(wire => {
      const [out, gate] = wire.to.portId === 'drive' ? [wire.from, wire.to] : [wire.to, wire.from];
      if (gate.portId !== 'drive' || out.portId !== 'out') return [];
      const pwm = parts.get(out.componentId ?? out.instanceId), device = parts.get(gate.componentId ?? gate.instanceId);
      if (pwm?.type !== 'PWM' || !device || !['IGBT', 'MOSFET', 'Mosfet'].includes(device.type)) return [];
      const high = Number(pwm.gateVoltage ?? defaultGateVoltage);
      const threshold = Number(device.thresholdVoltage ?? defaultThresholdVoltage);
      return high <= threshold ? [`${device.id} 的驱动电压 ${high} V 未超过阈值 ${threshold} V，开关保持关断`] : [];
    });
  }, [diagram]);
  const dockLayout = useMemo(() => resolveDockLayout(doc), [doc]);
  const showScopeControls = !!popup.target || wb.surfaceMode === 'scope' || dockLayout.centerTab === 'scope';
  const dirty = isModelDirty(wb);
  const layoutDirty = useMemo(() => isLayoutDirty(wb), [wb.savedLayout, wb.history.present.view]);
  const jobActive = isJobActive(wb.job.status);
  const deviceBusy = devicePhase !== 'idle';
  const smallSignal = useSmallSignal(bridgeRef, doc.projectId, wb.sourcePath, wb.history.modelRevision);
  const jobBusy = previewing || jobActive || deviceBusy || !!wb.batchSummary?.running;
  const busy = jobBusy || smallSignal.busy;
  const saveAsCopy = hostAvailable && (generic || unified) && (!wb.sourcePath || wb.requiresSaveAs);
  const saveBlocked = deviceBusy || (saveAsCopy && (busy || navigating || !!wb.draftOrigin));
  const editableDuringRun = wb.job.frozenDocument && ((generic && isCircuitL1(wb.job.frozenDocument))
    || (unified && isUnifiedControl(wb.job.frozenDocument)));
  const modelLocked = navigating || deviceBusy || smallSignal.busy || !!wb.batchSummary?.running || (jobActive && !editableDuringRun);
  const draftState = { doc, busy, navigating, digest: wb.savedDigest, isolated: !!wb.draftOrigin };
  const draftContext = useRef(draftState);
  draftContext.current = draftState;
  const runReadiness = useMemo(() => getJobRunReadiness(wb), [wb]);
  const analysis = useMemo(() => level === 'L0' && !coupled ? circuitAnalysis(doc) : undefined, [level, doc, coupled]);
  const deviceSpec = deviceRequest(device, 'preview', doc);
  const replayOrigin = (deviceResult?.evidence?.replay as { source?: { runId?: string } } | undefined)?.source?.runId;
  const circuit = generic && (level === 'L1' || (level === 'L2' && wiringV2 && device.kind === 'shortWindow'));
  const preflight = doc.view?.networkTags?.issue || (wb.draftOrigin ? runReadiness.reasons[0] : runPreflight({
    doc, local, level, deviceKind: device.kind, deviceSpec, hostAvailable,
    projectLoaded: wb.projectLoaded, trustGranted: wb.trust.trustGranted, dirty,
    driveProblem, loadProblem, analysisError: analysis?.error, reasons: runReadiness.reasons,
  }));
  const requested = useMemo(() => {
    if (!circuit || preflight) return { ids: [], document: doc };
    try { return { ids: scopeSignalIds(doc), document: withMeasurementPlan(doc) }; }
    catch (e) { return { ids: [], document: doc, error: e instanceof Error ? e.message : '请检查示波器接线。' }; }
  }, [doc, circuit, preflight]);
  const review = useCircuitReview(bridgeRef, (circuit || (coupled && level === 'L0')) && !preflight && !requested.error && !jobBusy && !navigating,
    requested.document, wb.history.modelRevision, wb.sourcePath, requested.ids);
  const jointPorts = review.report?.controlPlan?.ports ?? wb.controlInspection?.plan?.ports ?? wb.jointPorts;
  const resolvedDiagram = useMemo(() => circuitInterfaces(jointDiagram(diagram, jointPorts), wb.normalizedPlan),
    [diagram, jointPorts, wb.normalizedPlan]);
  const displayDiagram = useMemo(() => projectNetworkTags(resolvedDiagram), [resolvedDiagram]);
  const schematicValidation = useMemo(() => validateSchematic(resolvedDiagram), [resolvedDiagram]);
  const joint = useMemo(() => coupled ? jointAnalysis(doc, review.report) : undefined, [coupled, doc, review.report]);
  const runReason = preflight || requested.error || review.reason || (level === 'L0' ? joint?.error : undefined);
  const blocked = navigating ? '正在切换工程' : smallSignal.busy ? '正在进行 L1 小信号分析' : previewing ? '正在采样本地信号' : busy ? (jobActive
    ? `正在运行第 ${wb.job.frozenRevision} 版，当前编辑第 ${wb.history.modelRevision} 版` : '正在执行其它作业') : runReason;

  useEffect(() => {
    setDeviceResult(undefined);
    setDeviceError('');
    setCircuitRequest(undefined);
  }, [wb.history.modelRevision]);

  useEffect(() => {
    const result = wb.tuningResult;
    if (result?.diagnostics.length) setStatusMessage(`整定分析 · ${result.diagnostics[0].message}`);
    else if (hostAvailable && result?.ok) setStatusMessage('波特图整定分析已更新');
  }, [hostAvailable, wb.tuningResult]);

  useEffect(() => {
    if (!wb.activePlacementType || panel) return;
    const cancel = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setWb(prev => ({ ...prev, activePlacementType: null }));
    };
    window.addEventListener('keydown', cancel);
    return () => window.removeEventListener('keydown', cancel);
  }, [wb.activePlacementType, panel]);

  const finishDevice = (message = '') => {
    pendingDevice.current = null;
    setDevicePhase('idle');
    setDeviceError(message);
    if (message) setStatusMessage(message);
  };

  const applyLoadedDataset = (loaded: WaveformDataset): void => {
    const b = computeDatasetBounds(loaded);
    setL2OverlayActive(false);
    setRunMeta(null);
    setRunBounds(undefined);
    setEnvelopeDataset(null);
    setEnvelopeMeta(null);
    setShmStatus(null);
    setDiagnosticsOpen(false);
    setDataset(loaded);
    setViewStart(b.minTime);
    setViewEnd(b.maxTime);
    setRulerState((prev) => initRulerState(b.minTime, b.maxTime, prev.showRulerValues));
    setSelectedEvent(loaded.events[0] ?? null);
    setEventPage(0);
    setErrorBanner(null);
    setStatusMessage(
      `已加载 ${loaded.fixtureId}（${loaded.signals.length} 个信号，${loaded.events.length} 个事件）`,
    );
  };

  const clearMeasurement = () => {
    recordRun.current = undefined;
    setFollowing(true);
    measurement.current = null;
    lastComplete.current = null;
    setDisplayedRevision(undefined);
    setScopeIds([]);
    stopPreview();
    setVerticalRanges(new Map());
  };

  const resetProjectScope = () => {
    debugSource.current = undefined;
    setCompareCBlock(false);
    setBaseline(null);
    clearMeasurement();
    popup.dismiss();
    setActiveDock(undefined);
    docked.current.clear();
    sessions.clear();
    setDataset(null);
    setRunMeta(null);
    setEnvelopeDataset(null);
    setEnvelopeMeta(null);
    setDiagnosticsOpen(false);
    setL2OverlayActive(false);
    localDataset.current = false;
  };

  useEffect(() => {
    const bridge = new WorkbenchBridge({
      onPcbMessage: (type, payload) => pcbClient.receive(type, payload),
      onFixtureLoaded: (loaded) => {
        localDataset.current = false;
        clearMeasurement();
        applyLoadedDataset(loaded);
      },
      onFixtureError: (err) => {
        if (err.source === 'project.save') submittedSaves.current.shift();
        setErrorBanner(err);
        setStatusMessage(`加载失败（${err.source ?? '夹具'}）`);
      },
      onRunLoaded: (loaded, meta) => {
        const source = measurement.current;
        const first = recordRun.current !== meta.runId;
        if (source && (isCircuitL1(source.model) || isUnifiedControl(source.model)) && source.runId !== meta.runId) return;
        const capture = captureControlRecord(loaded.events, meta);
        if (capture) setControlRecord(capture);
        localDataset.current = false;
        if (source && source.runId === meta.runId && !pendingDevice.current) {
          try {
            if (isUnifiedControl(source.model)) {
              if (meta.engine !== 'control-unified/1') throw new Error('独立控制作业返回了不匹配的运行记录。');
              setDisplayedRevision(source.revision);
              setScopeIds(source.ids);
            } else {
              const extra = localInstrumentSignals(source.model, meta.timeBounds?.maxTime ?? 0, loaded.signals,
                { runId: meta.runId, expectedRunId: source.runId });
              if (extra.length) loaded = { ...loaded, signals: [...loaded.signals, ...extra] };
            }
            if (isCircuitL1(source.model)) {
              if (meta.isComplete) lastComplete.current = { source, dataset: loaded, meta };
              setDisplayedRevision(source.revision);
              setScopeIds(source.ids);
            }
          } catch (err) {
            setErrorBanner({ source: '示波器', message: String(err), diagnostics: [] });
            return;
          }
        } else if (first) clearMeasurement();
        recordRun.current = meta.runId;
        const b = computeDatasetBounds(loaded, meta.timeBounds);
        setL2OverlayActive(false);
        lastEnvelopeReqRef.current = '';
        setRunMeta(meta);
        setRunBounds(meta.timeBounds);
        setDataset(loaded);
        if (first) {
          setFollowing(true);
          setEnvelopeDataset(null);
          setEnvelopeMeta(null);
          setVerticalRanges(new Map());
          setRulerState((prev) => initRulerState(b.minTime, b.maxTime, prev.showRulerValues));
        }
        if (first || followRecord.current) {
          setViewStart(b.minTime);
          setViewEnd(b.maxTime);
        }
        let selected = 0;
        const paused = meta.status === 'paused';
        if (meta.engine === 'control-unified/1' && paused) selected = Math.max(0, loaded.events.length - 1);
        const joint = meta.engine === 'circuit-l1/1' && loaded.events.some(e => instancePath(e) !== undefined);
        if (joint && paused) {
          for (let i = loaded.events.length - 1; i >= 0; --i) {
            if (instancePath(loaded.events[i]) !== undefined) { selected = i; break; }
          }
        }
        setSelectedEvent(loaded.events[selected] ?? null);
        setEventPage(Math.floor(selected / eventsPerPage));
        if ((meta.engine === 'control-unified/1' || joint) && paused) setScopeDetails(true);
        setErrorBanner(null);
        setStatusMessage(
          `已加载运行 ${meta.runId} [${formatJobStatus(meta.status)}] · D=${meta.verifiedPrefixD} · S=${meta.lastCommitS ?? '未知'}`,
        );

      },
      onRunError: (err) => {
        setErrorBanner(err);
        setStatusMessage(`运行错误（${err.source ?? '运行'}）`);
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
        if (localDataset.current) return;
        if (measurement.current?.runId && meta.runId && measurement.current.runId !== meta.runId) return;
        if (meta.scopeId) {
          sessions.receivers.get(meta.scopeId)?.(env, meta);
          return;
        }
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
          `DDEAENV1 帧 #${meta.generation ?? 1}（${byteLen} B，${env.signals.length} 个信号，D=${env.verifiedPrefixD}）`,
        );
      },
      onExportCompleted: (info: HostExportCompletedPayload) => {
        setErrorBanner(null);
        setStatusMessage(
          info.message ?? `已导出 ${info.format.toUpperCase()} 至 ${info.outputPath ?? '输出目录'}`,
        );
      },
      onExportError: (err: HostExportErrorPayload) => {
        setErrorBanner({
          source: 'export',
          message: err.message,
          diagnostics: err.diagnostics,
        });
        setStatusMessage(`导出错误：${err.message}`);
      },
      // A3 handlers
      onProjectLoaded: (payload) => {
        const action = navigation.current;
        navigation.current = 'open';
        setNavigating(false);
        if (!payload.document) {
          const msg =
            payload.diagnostics?.[0]?.message ??
            `加载工程失败：${payload.sourcePath || ''}`.trim();
          setErrorBanner({
            source: payload.sourcePath || 'project.loaded',
            message: msg,
            diagnostics: payload.diagnostics,
          });
          setStatusMessage(`工程加载失败：${msg}`);
          return;
        }
        resetProjectScope();
        submittedSaves.current.length = 0;
        setWb((prev) => navigateProject(prev, payload, action));
        closePanel();
        setSettings(prev => ({ ...defaultRun, device: { ...defaultDevice, spicePath: prev.device.spicePath } }));
        setCircuitRequest(undefined);
        setDeviceResult(undefined);
        setDeviceFull(false);
        finishDevice();
        setChoices([]);
        setPendingLeave(null);
        setL2OverlayActive(false);
        setErrorBanner(null);
        setStatusMessage(
          `已打开${formatSurfaceMode(payload.document.kind)}工程 · ${payload.document.projectId}`,
        );
      },
      onProjectSaved: (payload) => {
        const submitted = submittedSaves.current.shift();
        if (!submitted || draftContext.current.isolated) return;
        setWb((prev) => prev.sourcePath === payload.sourcePath
          ? applyProjectSaved(prev, payload, submitted) : prev);
        setStatusMessage(
          `已保存 ${payload.sourcePath}（摘要 ${payload.digest.slice(0, 8)}…）`,
        );
      },
      onProjectTreeValidated: (payload) => {
        setWb((prev) => applyProjectTreeValidated(prev, payload));
        if (payload.requestId !== undefined) return;
        setStatusMessage(
          payload.valid
            ? `工程树校验通过（${payload.tree?.instances.length ?? 0} 个实例）`
            : `工程树校验发现 ${payload.diagnostics.length} 项诊断`,
        );
      },
      onExternalDiff: (payload) => {
        if (payload.hasChanges) closePanel();
        setWb((prev) => applyExternalDiff(prev, payload));
        if (payload.hasChanges) {
          setStatusMessage(
            payload.breaking
              ? `检测到外部破坏性端口变更（影响 ${payload.affectedConnections.length} 条连接）`
              : `检测到外部模板变更（${payload.items.length} 项）`,
          );
        } else {
          setStatusMessage('未检测到外部模板变更');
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
        setWb(prev => receiveTuning(prev, payload));
      },
      onTrustStatus: (payload) => {
        if (draftContext.current.isolated) return;
        setWb((prev) => applyTrustStatus(prev, payload));
        setStatusMessage(
          payload.trustGranted
            ? `已授予原生信任（${payload.pinnedDigest?.slice(0, 8) ?? '已锁定'}）`
            : `已撤销原生信任（${payload.readOnlyReason ?? '只读'}）`,
        );
      },
      onJobStatus: (payload) => {
        if (draftContext.current.isolated) return;
        const pending = pendingDevice.current;
        if (pending?.request.continuousWindow && (pending.solving || payload.frozenRevision !== pending.revision ||
            (pending.request.runId && pending.request.runId !== payload.runId))) return;
        if (debugSource.current && !debugSource.current.runId) {
          if (payload.status === 'accepted' || payload.status === 'running') debugSource.current.runId = payload.runId;
          else if (payload.status === 'failed') debugSource.current = undefined;
        }
        const active = measurement.current;
        if (active && (isCircuitL1(active.model) || isUnifiedControl(active.model))) {
          if ((active.runId && active.runId !== payload.runId) || payload.frozenRevision !== active.revision) return;
          const saved = isCircuitL1(active.model) ? lastComplete.current : null;
          if (!saved && (payload.status === 'cancelled' || payload.status === 'failed')) {
            setRunMeta(prev => prev?.runId === payload.runId
              ? { ...prev, status: payload.status, isComplete: false } : prev);
          }
          if (saved && (payload.status === 'failed' || payload.status === 'cancelled')) {
            measurement.current = saved.source;
            setDisplayedRevision(saved.source.revision);
            setScopeIds(saved.source.ids);
            setDataset(saved.dataset);
            setRunMeta(saved.meta);
            setRunBounds(saved.meta.timeBounds);
            setEnvelopeDataset(null);
            setEnvelopeMeta(null);
            const range = computeDatasetBounds(saved.dataset, saved.meta.timeBounds);
            setViewStart(range.minTime);
            setViewEnd(range.maxTime);
          }
        }
        setWb((prev) => applyJobStatus(prev, payload));
        setStatusMessage(
          `作业 ${payload.runId} [${formatJobStatus(payload.status)}] · S=${payload.S} · D=${payload.D} · t=${formatSIValue(payload.timeS, 's')}`,
        );
        if (payload.status === 'accepted' && measurement.current && !measurement.current.runId) measurement.current.runId = payload.runId;
        if (!pending || pending.solving || pending.request.kind !== 'shortWindow') return;
        const { request } = pending;
        if (payload.status === 'accepted' && !request.runId) request.runId = payload.runId;
        if (request.runId && request.runId !== payload.runId) return;
        if (payload.status === 'completed' && payload.isComplete && request.runId) {
          pending.solving = true;
          setDevicePhase('solving');
          bridge.solveDevice(request);
        } else if (!isJobActive(payload.status)) {
          finishDevice(`未启动 L2：${payload.diagnostics?.[0]?.message ?? 'L1 作业取消或记录不完整。'}`);
        }
      },
      onPeerOpened: (payload) => {
        if (navigation.current !== 'child') return;
        bridge.openProjectPath(payload.targetPath);
      },
      onPeerUnavailable: (payload) => {
        navigation.current = 'open';
        setNavigating(false);
        setWb((prev) => applyPeerUnavailable(prev, payload));
        setStatusMessage(`无法打开子工程（${payload.targetPath}）：${payload.reason}`);
      },
      // A4 handlers
      onModelDiffResult: (payload) => {
        setWb((prev) => ({ ...prev, modelDiffReport: payload }));
        setStatusMessage(
          payload.ok
            ? `L1/L2 模型差异校验通过（${payload.items.length} 个器件）`
            : `L1/L2 模型差异发现 ${payload.diagnostics.length} 项问题`,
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
          `短窗预览：${(payload.gateTransitions ?? []).length} 个门极跳变沿，Vbus=${vbusStr}`,
        );
      },
      onL2Result: (payload) => {
        if (payload.requestId) {
          const request = pendingDevice.current?.request;
          if (!request || request.requestId !== payload.requestId) return;
          if (!verifiedDeviceResult(request, payload)) {
            finishDevice(payload.status === 'cancelled' ? '已取消 L2 求解。'
              : `L2 求解失败：${payload.diagnostics?.[0]?.message ?? '未收到与请求匹配的已收敛器件记录。'}`);
            return;
          }
          finishDevice();
          setDeviceResult(payload);
          setWb(prev => ({ ...applyDockLayoutChange(prev, { centerTab: 'l2', bottomOpen: false }), surfaceMode: prev.history.present.kind }));
          setStatusMessage(`L2 · ${request.kind === 'dpt' ? '双脉冲' : OPEN_LOOP_REPLAY_LABEL} · ${payload.evidence?.solver} 已收敛`);
          return;
        }
        const runId = typeof payload.runId === 'string' ? payload.runId : 'l2_result';
        const isDpt = payload.kind
          ? payload.kind === 'dpt'
          : lastL2RequestKindRef.current === 'dpt' || runId.toLowerCase().includes('dpt');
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
              ? `双脉冲测试 (${runId})：${firstDiag}`
              : `已加载双脉冲测试 (${runId})：VdsPk=${vdsStr}`,
          );
        } else {
          setWb((prev) => ({ ...prev, l2ShortWindowResult: payload }));
          // 外部记录可能来自另一份 L1；仅在来源匹配且用户选择叠加后显示。
          setL2OverlayActive(payload.source !== 'p4' && Boolean(payload.dataset?.signals?.length));
          setStatusMessage(
            firstDiag
              ? `${payload.openLoopLabel || OPEN_LOOP_REPLAY_LABEL} (${runId})：${firstDiag}`
              : `${payload.openLoopLabel || OPEN_LOOP_REPLAY_LABEL} · VdsPk=${vdsStr}`,
          );
        }
      },
      onSweepCurveImported: (payload) => {
        const imported = payload.curves ?? (payload.curve ? [payload.curve] : []);
        setWb((prev) => {
          const nextCurves = imported.reduce(upsertSweepCurve, prev.sweepCurves);
          if (imported.length && hostAvailable) {
            bridge.analyzeSweepOverlay({ curves: nextCurves });
          }
          return {
            ...prev,
            sweepCurves: nextCurves,
            sweepImportDiagnostics: payload.diagnostics ?? [],
          };
        });
        setStatusMessage(imported.length
          ? `已导入 ${imported.length} 条扫频曲线：${imported.map((c) => c.label).join('、')}`
          : payload.diagnostics?.[0]?.message ?? '未导入扫频曲线');
      },
      onSweepOverlayResult: (payload) => {
        setWb((prev) => ({ ...prev, sweepOverlayResult: payload }));
        setStatusMessage(`已完成扫频叠加分析（${payload.curves.length} 条曲线）`);
      },
      onBatchUpdated: (payload) => {
        const normalized = normalizeBatchSummary(payload);
        setWb((prev) => ({ ...prev, batchSummary: normalized }));
        setStatusMessage(
          `批量任务 ${normalized.batchId ?? ''}：已完成 ${normalized.completedCount}/${normalized.totalCases}`,
        );
      },
      onReportExported: (payload) => {
        setWb((prev) => ({
          ...prev,
          reportExportStatus: {
            ok: true,
            format: payload.format,
            outputPath: payload.outputPath,
            message: payload.message ?? `已导出对比报告（${payload.format}）`,
          },
        }));
        setStatusMessage(payload.message ?? `已导出 ${payload.format} 报告`);
      },
      onReportError: (err) => {
        setWb((prev) => ({
          ...prev,
          reportExportStatus: { ok: false, message: err.message },
        }));
        setStatusMessage(`报告导出失败：${err.message}`);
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
                    'C-Block 构建需要授予原生信任。',
                },
              }
            : {}),
        }));
        setStatusMessage(
          payload.ok
            ? `C-Block ${payload.profile} 构建成功（${payload.toolchain}）`
            : `C-Block 构建失败（${payload.diagnostics[0]?.code ?? '错误'}）`,
        );
      },
    });
    bridgeRef.current = bridge;
    bridge.connect(mode);

    return () => {
      if (previewFrame.current !== undefined) cancelAnimationFrame(previewFrame.current);
      bridge.disconnect();
      pcbClient.disconnect();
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
    if (!runMeta || runMeta.envelopeMode !== 'shared_buffer' || (measurement.current && scopes.length && !popup.target)) return;
    if (!dataset || dataset.signals.length === 0) return;
    const reqKey = `${viewStart}|${viewEnd}|${plotWidthPx}`;
    if (lastEnvelopeReqRef.current === reqKey) return;
    lastEnvelopeReqRef.current = reqKey;
    bridgeRef.current?.requestEnvelope(viewStart, viewEnd, plotWidthPx);
  }, [runMeta?.runId, runMeta?.envelopeMode, dataset, viewStart, viewEnd, plotWidthPx, scopes, popup.target]);

  const deltaInfo = useMemo(() => getRulerDeltaInfo(rulerState), [rulerState]);
  const cursor1 = rulerState.rulers.find((r) => r.id === 'c1')?.time ?? rulerState.rulers[0]?.time ?? null;
  const cursor2 = rulerState.rulers.find((r) => r.id === 'c2')?.time ?? rulerState.rulers[1]?.time ?? null;
  const activeRuler =
    rulerState.rulers.find((r) => r.id === rulerState.activeRulerId) ?? rulerState.rulers[0] ?? null;
  const activeCursor: 1 | 2 = activeRuler?.id === 'c2' ? 2 : 1;

  const addRuler = () => {
    setRulerState((prev) => addRulerToState(prev, viewStart, viewEnd));
    setScopeDetails(true);
  };
  const removeRuler = (rulerId: string) => setRulerState((prev) => removeRulerFromState(prev, rulerId));
  const moveRuler = (rulerId: string, time: number) =>
    setRulerState((prev) => moveRulerInState(prev, rulerId, time));
  const selectRuler = (rulerId: string) => setRulerState((prev) => selectRulerInState(prev, rulerId));
  const changeDeltaSlot = (slot: 'from' | 'to', rulerId: string) =>
    setRulerState((prev) => setDeltaPairSlotInState(prev, slot, rulerId));
  const swapDeltaPair = () => setRulerState(swapDeltaPairInState);
  const toggleRulerValues = () => setRulerState(toggleRulerValuesInState);
  const cycleActiveRuler = () => setRulerState((prev) => cycleActiveRulerInState(prev, viewStart, viewEnd));
  const setCursor1 = (time: number) => moveRuler('c1', time);
  const setCursor2 = (time: number) => moveRuler('c2', time);

  const recordVisible = !measurement.current || !scopes.length || !!popup.target || activeDock === '';
  const signalMetrics = useSignalMetrics(
    recordVisible ? dataset : null,
    bounds,
    deltaInfo?.from.time ?? null,
    deltaInfo?.to.time ?? null,
    runMeta,
    circuit,
  );

  const envelopeSignalById = useMemo(() => {
    const map = new Map<string, EnvelopeDataset['signals'][number]>();
    if (!envelopeDataset) return map;
    for (const sig of envelopeDataset.signals) {
      map.set(sig.descriptor.id, sig);
    }
    for (const signal of dataset?.signals ?? []) {
      const trace = voltageProbeEnvelope(signal, envelopeDataset.signals);
      if (trace) map.set(signal.descriptor.id, trace);
    }
    return map;
  }, [dataset, envelopeDataset]);

  const incompleteBannerText = useMemo(() => buildIncompleteBannerText(runMeta), [runMeta]);

  // 文件和历史记录查看器与接线示波器分开。
  const scopeOrder = useMemo(() => {
    const signals = dataset?.signals ?? [];
    const envelope = envelopeDataset?.signals;
    if (scopeIds.length) {
      const selected = scopeIds.flatMap(id => signals.filter(s => s.descriptor.id === id));
      const traces = envelope && selected.flatMap(s => {
        const trace = envelopeSignalById.get(s.descriptor.id);
        return trace ? [trace] : s.samples.length ? [localEnvelope(s)] : [];
      });
      return { signals: selected, envelope: traces };
    }
    return { signals, envelope };
  }, [dataset, envelopeDataset, envelopeSignalById, scopeIds]);

  // ---------- Handlers ----------

  const guardNavigation = (go: () => void, replaced: WorkbenchState | null = wb) => {
    if (navigating || navigation.current !== 'open') return;
    if (busy) {
      setStatusMessage('请先结束当前作业或批量运行，再切换工程。');
      return;
    }
    if (replaced && isWorkbenchDirty(replaced)) setPendingLeave({ go, project: replaced.history.present.projectId });
    else go();
  };

  const returnToParent = () => {
    const parent = wb.parentProject;
    const path = parent?.treeSummary?.entryPath || parent?.sourcePath;
    if (!path) return;
    guardNavigation(() => {
      navigation.current = 'back';
      setNavigating(true);
      bridgeRef.current?.openProjectPath(path);
    });
  };

  // 在点击事件中同步创建子窗口，不能等原生作业异步完成后才请求弹窗。
  const revealScope = (separate = true) => {
    const opened = separate && popup.open();
    if (!opened) popup.dismiss('');
    if (!opened) setActiveDock('');
    if (separate && !opened) setStatusMessage('独立窗口被拦截，已改在画布下方显示。请允许弹出窗口。');
    setWb(prev => {
      if (prev.surfaceMode === 'scope') return prev;
      const layout = resolveDockLayout(prev.history.present);
      if (layout.centerTab !== 'scope' && layout.bottomOpen === !opened) return prev;
      return applyDockLayoutChange(prev, {
        ...(layout.centerTab === 'scope' ? { centerTab: 'schematic' } : {}), bottomOpen: !opened,
      });
    });
  };

  const dockScope = (id: string) => {
    popup.dismiss(id);
    docked.current.add(id);
    setActiveDock(id);
    setWb(prev => applyDockLayoutChange(prev, { centerTab: 'schematic', bottomOpen: true }));
  };

  const openScope = (id: string) => {
    if (!popup.open(id)) {
      dockScope(id);
      setStatusMessage('独立窗口被拦截，已停靠到画布下方。');
      return;
    }
    docked.current.delete(id);
    if (activeDock === id || (!activeDock && !popup.target)) {
      const remaining = scopes.find(s => docked.current.has(s.id));
      setActiveDock(remaining?.id);
      setWb(prev => applyDockLayoutChange(prev, { centerTab: 'schematic', bottomOpen: !!remaining && dockLayout.bottomOpen }));
    }
  };

  const revealRunScopes = () => {
    if (scopes.some(s => popup.targets.has(s.id) || (dockLayout.bottomOpen && activeDock === s.id))) return;
    const first = scopes.find(s => scopeSignalIds(doc, s.id).length) ?? scopes[0];
    if (first) {
      if (settings.expand) openScope(first.id);
      else dockScope(first.id);
    } else if (!circuit && !local) revealScope(settings.expand);
  };

  const handleSwitchSurfaceMode = (nextMode: SurfaceMode) => {
    setPcbActive(false);
    closePanel();
    setChoices([]);
    if (nextMode === 'scope') {
      if (wb.surfaceMode === 'scope') return;
      const selected = scopes.find(s => wb.selectedIds.includes(s.id)) ?? scopes.find(s => activeDock === s.id) ?? scopes[0];
      if (selected && !nativeResult && (measurement.current || !dataset)) openScope(selected.id);
      else revealScope();
    } else if (wb.draftOrigin) {
      if (nextMode !== doc.kind) {
        setStatusMessage('请先另存草稿并返回原工程，再切换工程类型。');
        return;
      }
      setWb(prev => ({ ...applyDockLayoutChange(prev, { centerTab: 'schematic' }), surfaceMode: nextMode }));
    } else if (!wb.projectLoaded) {
      if (doc.kind !== nextMode) resetProjectScope();
      if (wb.surfaceMode !== 'scope' || doc.components?.length || wb.history.modelRevision > 0 || workspaceTabs.current[doc.kind]) workspaceTabs.current[doc.kind] = wb;
      const next = workspaceTabs.current[nextMode] ?? createBlankWorkspace(nextMode);
      setWb({ ...(resolveDockLayout(next.history.present).centerTab === 'schematic' ? next : applyDockLayoutChange(next, { centerTab: 'schematic' })), surfaceMode: nextMode });
    } else if (nextMode === doc.kind) {
      setWb(prev => ({ ...(dockLayout.centerTab === 'schematic' ? prev : applyDockLayoutChange(prev, { centerTab: 'schematic' })), surfaceMode: nextMode }));
    } else if (wb.parentProject?.history.present.kind === nextMode) {
      returnToParent();
    } else {
      const linked = doc.instances?.filter(inst => inst.relativePath.toLowerCase().endsWith(
        nextMode === 'circuit' ? '.ddec' : '.ddea',
      )) ?? [];
      if (linked.length === 1) handleOpenPeerInstance(linked[0]);
      else if (linked.length) setChoices(linked);
      else {
        setStatusMessage(`当前工程未关联${formatSurfaceMode(nextMode)}，请选择要打开的工程。`);
        handleOpenProjectClick();
      }
    }
  };

  const showSignals = (only?: string) => {
    setDataset(prev => prev && ({ ...prev, signals: prev.signals.map(s => ({
      ...s, visible: only === undefined || s.descriptor.id === only,
    })) }));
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
    setFollowing(true);
    setViewStart(bounds.minTime);
    setViewEnd(bounds.maxTime);
    setVerticalRanges(new Map());
  };

  const handleSelectBuiltin = (id: BuiltinFixtureId): void => {
    closePanel();
    bridgeRef.current?.loadBuiltin(id);
  };

  const handleOpenFileClick = (): void => {
    closePanel();
    if (hostAvailable) {
      bridgeRef.current?.openFixtureDialog();
    } else {
      fileInputRef.current?.click();
    }
  };

  const handleOpenProjectClick = (): void => {
    guardNavigation(() => {
      if (hostAvailable) bridgeRef.current?.openProjectDialog();
      else fileInputRef.current?.click();
    });
  };

  const exportDraft = async () => {
    setDraftPending(true);
    try {
      const data = serializeEditorDraft(doc, wb.savedDigest);
      if (hostAvailable) {
        const path = await bridgeRef.current!.saveEditorDraft(data);
        if (path) setStatusMessage(`已另存草稿到 ${path}，正式工程未更改。`);
        return;
      }
      triggerBrowserDownload(`${doc.projectId}.ddraft`, data, 'application/json');
      setStatusMessage('已请求下载独立草稿，请确认文件已保存。正式工程未更改。');
    } catch (err) {
      setErrorBanner({ source: '另存草稿', message: err instanceof Error ? err.message : String(err), diagnostics: [] });
    } finally {
      setDraftPending(false);
    }
  };

  const importDraft = async (file?: File) => {
    setDraftPending(true);
    try {
      if (file && file.size > editorDraftMaxBytes) throw new Error('草稿不能超过 16 MiB。');
      const opened = file ? { text: await file.text(), conflict: false } : await bridgeRef.current!.openEditorDraft();
      if (!opened) return;
      const current = draftContext.current;
      if (current.doc !== doc || current.busy || current.navigating || current.digest !== wb.savedDigest) {
        throw new Error('工程已发生变化或作业正在进行，请稍后重新选择草稿。');
      }
      const inspected = inspectEditorDraft(opened.text, doc, wb.savedDigest);
      if (hostAvailable && file) bridgeRef.current?.revokeTrust();
      if (opened.conflict || inspected.conflict) {
        closePanel();
        setDraftConflict(inspected.document);
        return;
      }
      resetProjectScope();
      setWb(prev => applyDraftRestore(prev, inspected.document));
      closePanel();
      setErrorBanner(null);
      setStatusMessage('已恢复草稿，可撤销。正式工程未更改，请重新校验接线及引用。');
    } catch (err) {
      setErrorBanner({ source: '恢复草稿', message: err instanceof Error ? err.message : String(err), diagnostics: [] });
    } finally {
      setDraftPending(false);
    }
  };

  const handleSaveProject = (viewOnly = false): void => {
    const incomplete = incompleteWiring(doc);
    if (incomplete) {
      setErrorBanner({ source: '保存工程', message: incomplete, diagnostics: [] });
      return;
    }
    if (driveProblem || loadProblem || (viewOnly && dirty && generic)) {
      setErrorBanner({ source: '保存工程', message: driveProblem || loadProblem || '驱动接线及参数可能已修改，请使用工具栏的「保存」一并保存模型与视图。', diagnostics: [] });
      return;
    }
    if (saveBlocked) return;
    let saved: SchematicDocument;
    try { saved = withMeasurementPlan(doc); }
    catch (error) {
      setErrorBanner({ source: '保存工程', message: String(error), diagnostics: [] });
      return;
    }
    if (saveAsCopy) {
      setNavigating(true);
      const saving = unified ? bridgeRef.current!.saveControlAs(saved) : bridgeRef.current!.saveCircuitAs(saved, wb.sourcePath);
      saving.catch(e => {
        setErrorBanner({ source: unified ? '另存控制实验' : '另存电路', message: e instanceof Error ? e.message : String(e), diagnostics: [] });
      }).finally(() => setNavigating(false));
    } else if (hostAvailable && wb.sourcePath) {
      if (!bridgeRef.current) return;
      submittedSaves.current.push({ present: saved, modelRevision: wb.history.modelRevision });
      bridgeRef.current.saveProject({
        path: wb.sourcePath,
        document: saved,
        viewOnly,
      });
    } else {
      const digest = computeModelDigest(saved);
      const filename = `${doc.projectId}.${doc.kind === 'control' ? 'ddea' : 'ddec'}`;
      triggerBrowserDownload(filename, JSON.stringify(saved, null, 2), 'application/json');
      if (hostAvailable) {
        // 下载没有写入确认，不能将下载文件名当作已打开的原生保存路径。
        setStatusMessage('已请求下载工程副本，请确认下载完成后再切换工程。');
        return;
      }
      setWb((prev) =>
        applyProjectSaved(prev, {
          sourcePath: prev.sourcePath ?? filename,
          digest,
          viewOnly,
          savedRevision: prev.history.modelRevision,
        }),
      );
      setStatusMessage(`已请求下载工程副本 ${filename}`);
    }
  };

  const exportControlTemplate = async (template: SchematicDocument) => {
    if (busy || navigating || !canExportControl) return;
    if (!hostAvailable) {
      triggerBrowserDownload(template.projectId + '.ddea', JSON.stringify(template, null, 2), 'application/json');
      setStatusMessage('已请求下载模板，请将文件保存在联合电路所在目录。');
      closePanel();
      return;
    }
    setNavigating(true);
    try {
      const path = await bridgeRef.current!.exportControlTemplate(template);
      if (path) {
        setStatusMessage(`已导出控制模板 ${path}。请在同目录的电路仿真设置中建立联合绑定。`);
        setErrorBanner(null);
        closePanel();
      }
    } catch (e) {
      setErrorBanner({ source: '导出控制模板', message: e instanceof Error ? e.message : String(e), diagnostics: [] });
    } finally {
      setNavigating(false);
    }
  };

  const handleControlInspection = () => {
    if (!hostAvailable || !bridgeRef.current || navigating || wb.controlRequestId) return;
    const requestId = crypto.randomUUID();
    setPanel('diagnostics');
    setWb(prev => ({ ...prev, ...clearControlInspection, controlRequestId: requestId }));
    bridgeRef.current.validateProjectTree({ path: sourcePath, document: inspectionDocument, requestId });
  };

  const handleRunJob = (): void => {
    const bridge = bridgeRef.current;
    if (blocked || !bridge || pendingDevice.current || (circuit && !review.report?.planDigest)) return;
    setErrorBanner(null);
    setL2OverlayActive(false);
    if (local) {
      try {
        const ids = scopeSignalIds(doc);
        if (!ids.length) throw new Error('请将要查看的信号接到示波器输入端。');
        const samples = previewSignalBatches(doc, Number(settings.stop), Number(settings.step));
        const result = samples.next().value as WaveformDataset;
        if (shmStatus?.connected) bridge.detachShm();
        bridge.releaseActiveSharedBuffer();
        localDataset.current = true;
        setScopeSelectionMode('pan');
        clearMeasurement();
        measurement.current = { model: doc, ids, revision: wb.history.modelRevision };
        setDisplayedRevision(wb.history.modelRevision);
        setScopeIds(ids);
        applyLoadedDataset(result);
        revealRunScopes();
        const advance = () => {
          try {
            const next = samples.next();
            if (!next.done) {
              setDataset(next.value);
              previewFrame.current = requestAnimationFrame(advance);
              return;
            }
            setStatusMessage(`本地信号预览 · ${result.signals.length} 路信号 · 步长 ${settings.step} s`);
          } catch (err) {
            setErrorBanner({ source: '本地信号预览', message: String(err), diagnostics: [] });
          }
          stopPreview();
        };
        setPreviewing(true);
        previewFrame.current = requestAnimationFrame(advance);
      } catch (error) {
        const message = error instanceof Error ? error.message : '请检查信号源参数及接线。';
        setErrorBanner({ source: '本地信号预览', message, diagnostics: [] });
        setStatusMessage(message);
      }
      return;
    }
    if (level === 'L0' && joint?.target) {
      const target = joint.target;
      const request = { requestId: crypto.randomUUID(), buckDesign: jointDesign(target, target.values, frequencyGrid(settings)) };
      setCircuitRequest(undefined);
      setWb(prev => beginTuning(applyDockLayoutChange(prev, { centerTab: 'tuning', bottomOpen: false }), request, target));
      bridge.analyzeTuning(request);
      return;
    }
    if (level === 'L0' && analysis?.request) {
      const request = { ...analysis.request, requestId: crypto.randomUUID(), method: { kind: settings.method }, omegaRadS: frequencyGrid(settings) };
      setCircuitRequest(request);
      setWb(prev => beginTuning(applyDockLayoutChange(prev, { centerTab: 'tuning', bottomOpen: false }), request));
      bridge.analyzeTuning(request);
      return;
    }
    if (level === 'L2') {
      const request = deviceRequest(device, crypto.randomUUID(), doc);
      if (typeof request === 'string') return;
      pendingDevice.current = { request, revision: wb.history.modelRevision, solving: request.kind === 'dpt' };
      setDeviceResult(undefined);
      setDeviceFull(false);
      setDeviceError('');
      if (request.kind === 'dpt') {
        setWb(prev => applyDockLayoutChange(prev, { centerTab: 'l2', bottomOpen: false }));
        setDevicePhase('solving');
        bridge.solveDevice(request);
        return;
      }
      setDevicePhase('preparing');
    }
    if (level === 'L1') {
      try {
        const ids = scopeSignalIds(doc);
        if (!circuit) clearMeasurement();
        measurement.current = { model: requested.document, ids, revision: wb.history.modelRevision };
        setScopeIds(ids);
      } catch (err) {
        setErrorBanner({ source: '示波器', message: err instanceof Error ? err.message : String(err), diagnostics: [] });
        return;
      }
      localDataset.current = false;
      setDisplayedRevision(undefined);
      setDataset(null);
      setRunMeta(null);
      setEnvelopeDataset(null);
    } else {
      clearMeasurement();
      popup.dismiss();
    }
    const prepared = prepareJobRun(wb);
    const { frozenRevision } = prepared;
    const frozenDocument = level === 'L1' || circuit ? withMeasurementPlan(prepared.frozenDocument) : prepared.frozenDocument;
    const nextWb = { ...prepared.state, job: { ...prepared.state.job, frozenDocument } };
    setWb(level === 'L2' ? applyDockLayoutChange(nextWb, { centerTab: 'l2', bottomOpen: false }) : nextWb);
    if (level === 'L1') revealRunScopes();
    const bp = level === 'L1' && breakpointInput.trim() ? Number(breakpointInput) : NaN;
    const breakpoints = Number.isFinite(bp) && bp > 0 ? [Math.floor(bp)] : undefined;
    bridge.runJob({ frozenDocument, frozenRevision, sourcePath, breakpoints,
      ...(circuit && { circuitPlanDigest: review.report?.planDigest }),
      voltageObservations: level === 'L1' ? voltageObservations(frozenDocument) : undefined });
  };

  const handleOpenRunDirClick = (): void => {
    closePanel();
    if (hostAvailable) {
      clearMeasurement();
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
      showingLocal && dataset ? { ...dataset, signals: scopeOrder.signals } : dataset,
      undefined,
      showingLocal,
    );
  };

  const handlePlotWidthChange = (widthPx: number): void => {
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
    moveRuler(activeRuler?.id ?? 'c1', ev.key.time);
  };

  const editNode = (id: string) => {
    setWb(prev => ({ ...prev, selectedIds: [id], activePlacementType: null }));
    if (diagram.components?.some(c => c.id === id && c.type === 'Scope')) {
      closePanel();
      openScope(id);
      return;
    }
    setPanel('inspector');
  };

  const executeDiagram = (cmd: CanvasCommand) => {
    try {
      const command = instrumentCommand(doc, withNetworkTags(cmd));
      // 命令有可能因断口失效而拒绝，先在当前版本试算，避免在 React 更新队列中抛错。
      const candidate = applyCanvasCommand(wb, command);
      if (candidate === wb) return false;
      if (doc.kind === 'control' && command.category !== 'view') {
        checkControlWiring(diagram, instrumentDiagram(candidate.history.present));
      }
      setWb(prev => {
        if (prev.history !== wb.history) return { ...prev, editConflict: true };
        return prev === wb ? candidate : applyCanvasCommand(prev, command);
      });
      setErrorBanner(null);
      return true;
    } catch (err) {
      setErrorBanner({ source: '接线', message: err instanceof Error ? err.message : String(err), diagnostics: [] });
      return false;
    }
  };

  const newModel = (kind: AppMode, example = false) => {
    closePanel();
    const otherTab = kind !== doc.kind && !wb.projectLoaded && !wb.draftOrigin;
    guardNavigation(() => {
      const model = createEmptyDocument(kind, example ? 'signal-demo' : undefined);
      if (kind === 'control') model.clocks = [{ clockId: 'sample', period: Number(defaultRun.step) }];
      if (example) {
        model.components = [
          { id: 'Step1', type: 'Step', ...signalDefaults('Step') },
          { id: 'Ramp1', type: 'Ramp', ...signalDefaults('Ramp') },
          { id: 'Sum1', type: 'Sum', bias: 0, signs: [1, 1] },
          { id: 'Gain1', type: 'Gain', gain: 2 },
          { id: 'Scope1', type: 'Scope' },
        ];
        model.view!.components = { Step1: { x: 120, y: 110 }, Ramp1: { x: 120, y: 270 }, Sum1: { x: 350, y: 190 }, Gain1: { x: 560, y: 190 }, Scope1: { x: 800, y: 190 } };
        model.connections = [['Step1', 'Sum1', 'in1'], ['Ramp1', 'Sum1', 'in2'], ['Sum1', 'Gain1', 'in'],
          ['Step1', 'Scope1', 'in1'], ['Gain1', 'Scope1', 'in2']].map(([from, to, portId]) => ({
          id: `${from}-${to}-${portId}`, from: { instanceId: from, portId: 'out' }, to: { instanceId: to, portId },
        }));
      }
      const next = { ...createInitialWorkbenchState(kind, kind === 'circuit' ? newWiredCircuit(model) : model), projectLoaded: false };
      if (otherTab) workspaceTabs.current[doc.kind] = wb;
      workspaceTabs.current[kind] = next;
      resetProjectScope();
      setWb(next);
      setSettings(defaultRun);
      setErrorBanner(null);
      setDeviceResult(undefined);
      setCircuitRequest(undefined);
      setStatusMessage(kind === 'circuit' ? '拖入电源、元件和接地，点击端子接线。用信号线连接激励、控制器和示波器。'
        : example ? '示波器已接入阶跃和增益输出。点击「本地预览」比较两路波形。' : '拖入信号源和示波器，依次点击输出端和示波器输入端接线。');
    }, otherTab ? workspaceTabs.current[kind] ?? null : wb);
  };

  const handlePlaceComponent = (type: string, worldPt: Point) => {
    if (!canPlaceComponent(doc.kind, type, modelLocked, wiringV2)) return;
    const existing = displayDiagram.components ?? [];
    if (generic && !wiringV2 && type === 'IGBT') {
      const target = existing.find(c => {
        const p = diagram.view?.components[c.id];
        return c.type === 'Switch' && p && Math.hypot(p.x - worldPt.x, p.y - worldPt.y) <= 42;
      });
      if (target) {
        if (!executeDiagram(createUpdateComponentPropsCommand(target.id, { type, thresholdVoltage: target.thresholdVoltage ?? defaultThresholdVoltage }))) return;
        setWb(prev => ({ ...prev, activePlacementType: null, selectedIds: [target.id] }));
        setStatusMessage(`已将 ${target.id} 替换为 IGBT 并保留接线。双击修改栅射阈值。`);
        return;
      }
    }
    if (generic && !wiringV2 && type === 'VariableResistor') {
      const target = existing.find(c => {
        const p = diagram.view?.components[c.id];
        return c.type === 'R' && p && Math.hypot(p.x - worldPt.x, p.y - worldPt.y) <= 32;
      });
      if (target) {
        if (!executeDiagram(changeResistance(target.id, 'variable', 0))) return;
        setWb(prev => ({ ...prev, activePlacementType: null, selectedIds: [target.id] }));
        setStatusMessage('已保留原电阻的电气接线，请将数值信号接到阻值输入端。');
        return;
      }
    }
    let num = existing.length + 1;
    let id = `${type}_${num}`;
    while (existing.some(c => c.id === id) || doc.instances?.some(i => i.instanceId === id)) {
      num += 1;
      id = `${type}_${num}`;
    }
    const comp = createCatalogComponent(doc, type, id);
    if (!executeDiagram(createAddComponentCommand(comp, { ...worldPt, rotation: 0 }))) return;
    setWb((prev) => ({
      ...prev,
      activePlacementType: null,
      selectedIds: [id],
    }));
    if (type === 'Scope') setStatusMessage('点击示波器左侧输入端，再点击要测量的信号线或输出端。运行后双击示波器查看。');
    else if (type === 'Ammeter') setStatusMessage('断开支路后串联接入电流表，电流从正端流向负端为正。上方输出接示波器。');
    else if (type === 'MeasurementProbe' && generic) setStatusMessage('将两支表笔接到待测节点，数值输出可接示波器或控制器。交换表笔可查看反向电压。');
    else if (type === 'VariableResistor') setStatusMessage('将两端接入电路，再用正值数值信号控制阻值（Ω）。');
    else if (isSignalSource(type) && generic) setStatusMessage('将数值输出接到 PWM 输入端控制占空比（0 至 1）。双击信号源设置参数。');
    else if (type === 'PWM') setStatusMessage('PWM 输入接占空比，正端接开关门极，负端接开关参考端。双击设置频率和高电平电压。');
    else if (type === 'IGBT') setStatusMessage('集电极 C、发射极 E 和栅极 G 均为电气端子。双击修改栅射阈值。');
  };

  const handleOpenPeerInstance = (inst: InstanceDecl) => {
    closePanel();
    const targetKind = inst.relativePath.toLowerCase().endsWith('.ddec') ? 'circuit' : 'control';
    if (!wb.projectLoaded) {
      handleSwitchSurfaceMode(targetKind);
    } else if (hostAvailable) {
      guardNavigation(() => {
        setChoices([]);
        navigation.current = 'child';
        setNavigating(true);
        bridgeRef.current?.openPeerEditor(inst.relativePath, targetKind);
      });
    } else {
      setWb((prev) =>
        applyPeerUnavailable(prev, {
          targetPath: inst.relativePath,
          targetKind,
          reason: '浏览器无法访问相对路径，请在 DDEAsim 桌面工作台中打开。',
          targetSummary: `${inst.instanceId} -> ${inst.targetProjectId}`,
        }),
      );
    }
  };

  const handleAnalyzeTuning = (request: HostTuningAnalyzeRequest, target?: JointTarget) => {
    if (request === circuitRequest) {
      request = { ...request, requestId: crypto.randomUUID() };
      setCircuitRequest(request);
    } else setCircuitRequest(undefined);
    if (hostAvailable) {
      setWb(prev => beginTuning(prev, request, target));
      bridgeRef.current?.analyzeTuning(request);
    } else {
      const localRes = computeLocalTuningFallback(request);
      setWb(prev => receiveTuning(beginTuning(prev, request), localRes));
      setStatusMessage(localRes.ok === false ? localRes.diagnostics[0].message : '已计算本地波特图与离散化预览（浏览器回退模式）');
    }
  };

  // ---------- A4 Handlers ----------

  const handlePreviewModelDiff = () => {
    closePanel();
    if (hostAvailable) {
      bridgeRef.current?.previewModelDiff({ path: wb.sourcePath, document: doc });
    } else {
      setStatusMessage('已请求 L1/L2 模型差异预览（解析 SPICE 文件需连接桌面宿主）');
    }
    setWb((prev) =>
      prev.surfaceMode !== 'scope'
        ? applyDockLayoutChange(prev, { centerTab: 'l2' })
        : prev,
    );
  };

  const handleWindowSelect = (range: TimeWindowRange) => {
    setScopeSelectionMode('pan');
    setWb((prev) => ({ ...prev, shortWindowSelection: range, shortWindowPreview: null }));
    setStatusMessage(
      `已框选 L2 短窗 [${formatSIValue(range.startTime, 's')}, ${formatSIValue(range.endTime, 's')}]，请在“模型与短窗”中选择器件状态并预览。`,
    );
  };

  const showOverlay = (res: L2ShortWindowResult) => {
    if (res.source === 'p4') {
      const origin = res.evidence?.replay as { source?: { runId?: string } } | undefined;
      if (!runMeta?.isComplete || !runMeta.runId || runMeta.runId !== origin?.source?.runId) {
        setStatusMessage('短窗来源与当前 L1 记录不符，请单独查看器件波形。');
        return;
      }
      setViewStart(res.windowStart);
      setViewEnd(res.windowEnd);
    }
    setWb(prev => ({ ...prev, l2ShortWindowResult: res }));
    revealScope();
    setL2OverlayActive(true);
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
      setStatusMessage(`已分析 ${fallbackResult.curves.length} 条扫频曲线（浏览器预览）`);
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
    if (caseResult.status === 'completed' && caseResult.resultFormat === 'ddea.l2/1' &&
        caseResult.attemptDir && caseResult.resultRunId && typeof caseResult.openLoop === 'boolean') {
      if (!hostAvailable) {
        setStatusMessage('请在桌面宿主中打开器件求解记录。');
        return;
      }
      const record = { recordPath: caseResult.attemptDir, expectedRunId: caseResult.resultRunId };
      lastL2RequestKindRef.current = caseResult.openLoop ? 'shortWindow' : 'dpt';
      setWb((prev) => applyDockLayoutChange(prev, { centerTab: 'l2' }));
      if (caseResult.openLoop) bridgeRef.current?.runShortWindow(record);
      else bridgeRef.current?.loadDoublePulse(record);
      return;
    }
    if (caseResult.runDir) {
      if (hostAvailable) {
        bridgeRef.current?.loadRunPath(caseResult.runDir, studyIdentity(caseResult));
      }
      clearMeasurement();
      revealScope();
      setStatusMessage(`已下钻至批量用例 ${caseResult.caseId}（${caseResult.runDir}）`);
      return;
    }
    if (caseResult.l2Result) {
      setWb((prev) => ({
        ...applyDockLayoutChange(prev, { centerTab: 'l2' }),
        l2ShortWindowResult: caseResult.l2Result!,
      }));
      setL2OverlayActive(true);
      setStatusMessage(`已下钻至 L2 批量用例 ${caseResult.caseId}`);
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
                `批量用例 ${caseResult.caseId} 终态为 "${caseResult.status}"。`,
            },
          ];
    setPanel('diagnostics');
    setWb((prev) => ({
      ...prev,
      projectDiagnostics: caseDiags,
    }));
    setStatusMessage(`已打开批量用例 ${caseResult.caseId} 的诊断信息`);
  };

  const deltaT = deltaInfo?.deltaT ?? null;
  const cblockWizardComponent = useMemo(
    () => (doc.components ?? []).find((c) => c.id === wb.cblockWizardComponentId) ?? null,
    [doc.components, wb.cblockWizardComponentId],
  );
  const templateNotice = !doc.experiment && !local && !doc.view?.openNets?.length;
  const inspection = wb.controlInspection ?? review.report?.controlInspection;
  const combinedDiagnostics = circuitDiagnostics(doc, schematicValidation, wb.projectDiagnostics,
    wb.job.frozenRevision === null || wb.job.frozenRevision === wb.history.modelRevision ? wb.job.diagnostics : [],
    busy || navigating || review.pending || review.cancelled || templateNotice || isUnifiedControl(doc) ? undefined : runReason, review.report)
    .filter(row => !inspection?.diagnostics.some(item => item.code === row.code && item.pointer === row.pointer && item.message === row.message));
  const diagnosticCount = combinedDiagnostics.length + (inspection?.diagnostics.length ?? 0) + Number(!!wb.controlInspectionError);
  const focusDiagnostic = (ids: string[], net?: string) => {
    setWb(prev => ({ ...applyDockLayoutChange(prev, { centerTab: 'schematic' }),
      selectedIds: [...new Set(ids)], highlightedNetId: net ?? null, activePlacementType: null }));
    closePanel();
  };

  const scopeInputs = (id: string) => {
    const part = scopes.find(s => s.id === id);
    return part && <ScopeInputs key={id + '/' + scopeInputCount(part)} diagram={displayDiagram} part={part}
      disabled={modelLocked} execute={executeDiagram} />;
  };
  const recordView = {
      scopeOrder, envelopeSignalById, signalMetrics, handleSelectEventRow, handleToggleSignal, showSignals,
      viewStart, viewEnd, handleResetView, handlePlotWidthChange, cursor1, cursor2, deltaT, setCursor1, setCursor2,
      activeCursor, rulers: rulerState.rulers, activeRulerId: activeRuler?.id ?? null,
      activeRulerLabel: activeRuler?.label ?? '无', activeRulerColor: activeRuler?.color,
      deltaPair: rulerState.deltaPair, deltaInfo, showRulerValues: rulerState.showRulerValues,
      addRuler, removeRuler, moveRuler, selectRuler, changeDeltaSlot, swapDeltaPair, toggleRulerValues,
      eventPage, setEventPage, selectedEvent, setSelectedEvent, scopeDetails, setScopeDetails, displayMode,
      verticalRanges, dataset, baseline, setBaseline,
      onVerticalChange: setVerticalRanges,
      onViewChange: (start: number, end: number) => {
        setFollowing(false);
        setViewStart(start);
        setViewEnd(end);
      },
  };
  const renderScopeExperience = (embedded = false, panel?: ScopePanel) => {
    const { scopeOrder, envelopeSignalById, signalMetrics, handleSelectEventRow, handleToggleSignal, showSignals,
      viewStart, viewEnd, handleResetView, handlePlotWidthChange, cursor1, cursor2, deltaT, setCursor1, setCursor2,
      activeCursor, rulers, activeRulerId, deltaPair, deltaInfo, showRulerValues,
      addRuler, removeRuler, moveRuler, selectRuler, changeDeltaSlot, swapDeltaPair, toggleRulerValues,
      eventPage, setEventPage, selectedEvent, setSelectedEvent, scopeDetails, setScopeDetails, displayMode,
      verticalRanges, onViewChange, onVerticalChange, baseline, setBaseline } = panel ?? recordView;
    const dataset = panel && (!measurement.current || !scopeOrder.signals.length) ? null : recordView.dataset;
    const empty = panel?.error || (panel && !panel.channels.length ? '请把要查看的信号接到这台示波器的输入端。'
      : jobActive ? '正在等待首批采样…' : errorBanner?.message || '运行模型后在这里查看波形。');
    return (
    <div className={`workspace-main ${embedded ? 'workspace-embedded' : ''}`} data-scope-id={panel?.id}>
      <aside className="sidebar">
        <div className="scope-tools">
          <span className="panel-title">{panel ? panel.id + ' · 输入信号' : '信号列表'}</span>
          {panel && <details><summary>配置输入端口</summary>{scopeInputs(panel.id)}</details>}
          {runMeta?.study && <StudyDetails key={runMeta.runId} meta={runMeta} study={runMeta.study} />}
          {showingLocal && dataset && <span data-testid="local-preview-origin">本地信号预览（未调用工作进程）</span>}
          {panel && measurement.current?.revision !== undefined && measurement.current.revision !== wb.history.modelRevision &&
            <span className="badge badge-incomplete" data-testid="scope-stale">
              显示第 {measurement.current.revision} 版接线，重新运行后更新
            </span>}
          {runMeta && displayedRevision !== undefined &&
            <span data-testid={controlResult ? 'control-result-revision' : 'circuit-result-revision'}>
              {controlResult ? '独立控制 · 工作进程' : jointResult ? 'L1 联合仿真' : 'L1'} · 修订 {displayedRevision} · {runMeta.engine}</span>}
          {jointResult && displayedRevision === undefined && <span>L1 联合仿真 · 历史记录</span>}
          {nativeResult && <button type="button" className="btn" data-testid="cblock-comparison-open"
            onClick={() => setCompareCBlock(true)}>C-Block · 逐拍对照</button>}
          {nativeResult && compareCBlock && <StudioDialog title="C-Block 调用与同拍输出" onClose={() => setCompareCBlock(false)}>
            <CBlockComparison key={nativeResult.meta.runId} result={nativeResult} onLocate={index => {
              setCompareCBlock(false);
              setScopeDetails(true);
              setEventPage(Math.floor(index / eventsPerPage));
              handleSelectEventRow(nativeResult.events[index]);
            }} />
          </StudioDialog>}
          {hardwareResult && dataset && <HardwareTimingButton key={runMeta?.runId} events={dataset.events}
            selected={selectedEvent} onLocate={index => {
              setScopeDetails(true);
              setEventPage(Math.floor(index / eventsPerPage));
              handleSelectEventRow(dataset.events[index]);
            }} />}
          {controlResult && displayedRevision === undefined && <span>独立控制 · 历史记录</span>}
          {dataset && <button type="button" className="btn" data-testid="scope-show-all"
            onClick={() => showSignals()}>全部显示</button>}
          {embedded && <button type="button" className="btn btn-secondary" data-testid="scope-expand"
            onClick={() => panel ? openScope(panel.id) : handleSwitchSurfaceMode('scope')}>独立窗口</button>}
        </div>
        {!dataset && !panel && <div className="empty-hint">{empty}</div>}
        {dataset && (
          <div className="signal-list">
            {scopeOrder.signals.map((sig) => {
              const metrics = signalMetrics.get(sig.descriptor.id);
              const visible = sig.visible !== false;
              const envSig = envelopeSignalById.get(sig.descriptor.id);
              const pointLabel =
                sig.samples.length > 0
                  ? `${sig.samples.length} 点`
                  : sig.rawSampleCount !== undefined
                    ? `${sig.rawSampleCount} 原始点`
                    : envSig
                      ? `${envSig.bucketCount} 桶`
                      : '0 点';
              return (
                <div key={sig.descriptor.id} className="signal-card" data-channel={panel?.labels.get(sig.descriptor.id)}>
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
                    <span className="signal-id" title={sig.descriptor.id}>
                      {panel && `通道 ${panel.labels.get(sig.descriptor.id)} · `}{panel?.sources.get(sig.descriptor.id) ?? sig.descriptor.id}</span>
                    <span className="signal-meta">
                      {sig.descriptor.unit !== '1' && sig.descriptor.unit + ' · '}
                      {{ analog: '模拟', discrete: '离散', register: '寄存器' }[sig.descriptor.kind]}
                    </span>
                  </label>
                  <div className="signal-sub">
                    <span title={sig.descriptor.name}>{sig.descriptor.name}</span>
                    <span>{pointLabel}</span>
                    <button type="button" className="btn" data-testid="scope-solo" data-signal-id={sig.descriptor.id}
                      aria-label={`只看 ${sig.descriptor.id}`} onClick={() => showSignals(sig.descriptor.id)}>单看</button>
                  </div>
                  {metrics && (
                    <div className="signal-stats">
                      <span>均值：{formatSIValue(metrics.mean, sig.descriptor.unit)}</span>
                      <span>RMS：{formatSIValue(metrics.rms, sig.descriptor.unit)}</span>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}

        {!panel && dataset?.analyticalReference && (
          <div className="analytical-box">
            <div className="panel-title">解析参考</div>
            <div className="analytical-row">
              <span>曲线：</span>
              <span>{dataset.analyticalReference.curveType}</span>
            </div>
            {Object.entries(dataset.analyticalReference.expectedMean).map(([sigId, val]) => (
              <div key={sigId} className="analytical-row">
                <span>{sigId} 均值：</span>
                <span>{val.toPrecision(7)}</span>
              </div>
            ))}
            {Object.entries(dataset.analyticalReference.expectedRms).map(([sigId, val]) => (
              <div key={sigId} className="analytical-row">
                <span>{sigId} RMS：</span>
                <span>{val.toPrecision(7)}</span>
              </div>
            ))}
          </div>
        )}
      </aside>

      <section className="scope-stage">
        {!panel && !measurement.current && dataset &&
          <PowerReport signals={dataset.signals} incomplete={!!runMeta && (!runMeta.isComplete || runMeta.hasGap)} />}
        <div className="scope-canvas-wrap">
          {dataset ? (
            <OscilloscopeCanvas
              fixtureId={dataset.fixtureId}
              signals={scopeOrder.signals}
              envelopeSignals={scopeOrder.envelope}
              overlaySeries={
                !panel && l2OverlayActive && wb.l2ShortWindowResult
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
              rulers={rulers}
              activeRulerId={activeRulerId}
              deltaPair={deltaPair}
              showRulerValues={showRulerValues}
              displayMode={displayMode}
              selectionMode={panel ? 'pan' : scopeSelectionMode}
              selectedWindow={panel ? null : wb.shortWindowSelection}
              selectedEventSequence={selectedEvent?.key.sequence ?? null}
              onViewChange={onViewChange}
              verticalRanges={verticalRanges}
              onVerticalChange={onVerticalChange}
              onCursorChange={(idx, t) => {
                if (idx === 1) setCursor1(t);
                else setCursor2(t);
              }}
              onRulerChange={(id, t) => moveRuler(id, t)}
              onSelectRuler={selectRuler}
              onWindowSelect={handleWindowSelect}
              onSelectEvent={(ev) => {
                setSelectedEvent(ev);
                const index = dataset.events.indexOf(ev);
                if (index >= 0) setEventPage(Math.floor(index / eventsPerPage));
              }}
              onResetView={handleResetView}
              onPlotWidthChange={handlePlotWidthChange}
              onRendered={handleCanvasRendered}
            />
          ) : (
            <div className="canvas-placeholder">
              {empty}
            </div>
          )}
        </div>

        {dataset && (
          <ScopeRulerStrip
            rulers={rulers}
            activeRulerId={activeRulerId}
            deltaPair={deltaPair}
            deltaInfo={deltaInfo}
            viewSpan={viewEnd - viewStart}
            showRulerValues={showRulerValues}
            onAddRuler={addRuler}
            onRemoveRuler={removeRuler}
            onSelectRuler={selectRuler}
            onChangeDeltaSlot={changeDeltaSlot}
            onSwapDeltaPair={swapDeltaPair}
            onToggleRulerValues={toggleRulerValues}
          />
        )}

        {dataset && <button type="button" className="scope-details-toggle"
          data-testid="scope-details" aria-expanded={scopeDetails} onClick={() => setScopeDetails(!scopeDetails)}>
          <span>{scopeDetails ? '▾ 收起读数' : '▸ 标尺通道读数与离散事件'} · {rulers.length} 条标尺 · {dataset.events.length} 个事件</span>
          {deltaInfo ? (
            <>
              <span style={{ color: deltaInfo.from.color }}>{deltaInfo.from.label}：{formatSIValue(deltaInfo.from.time, 's')}</span>
              <span style={{ color: deltaInfo.to.color }}>{deltaInfo.to.label}：{formatSIValue(deltaInfo.to.time, 's')}</span>
              <span>Δt：{deltaT !== null ? `${deltaT > 0 ? '+' : ''}${formatSIValue(deltaT, 's')}` : '—'}</span>
            </>
          ) : (
            <span>Δt：—</span>
          )}
        </button>}
        {dataset && scopeDetails && <div className="bottom-panels">
          <div className="cursor-panel">
            <div className="panel-title-row">
              <span className="panel-title">测量标尺与通道读数</span>
              {circuit && runMeta?.isComplete && !runMeta.hasGap && !busy &&
                <button className="btn btn-xs" data-testid="circuit-pin-metrics"
                  disabled={!baseline && !signalMetrics.size}
                  title={baseline ? '仅比较同标识、单位和时间窗的通道，差值为本次减基线' : '保存本次窗口读数，用于比较下一次运行'}
                  onClick={() => setBaseline(baseline ? null : {
                    runId: runMeta.runId, metrics: new Map(signalMetrics),
                    units: new Map(scopeOrder.signals.map(s => [s.descriptor.id, s.descriptor.unit])),
                  })}>{baseline ? '清除基线 ' + baseline.runId : '固定读数为基线'}</button>}
              <span className="cursor-times">
                {deltaInfo ? (
                  <>
                    <span style={{ color: deltaInfo.from.color }}>
                      {deltaInfo.from.label}: {formatSIValue(deltaInfo.from.time, 's')}
                    </span>
                    <span style={{ color: deltaInfo.to.color }}>
                      {deltaInfo.to.label}: {formatSIValue(deltaInfo.to.time, 's')}
                    </span>
                    <span>
                      Δt: {deltaInfo.deltaT > 0 ? '+' : ''}{formatSIValue(deltaInfo.deltaT, 's')}
                    </span>
                  </>
                ) : (
                  <span>标尺数：{rulers.length}</span>
                )}
              </span>
            </div>

            <ScopeReadingsTable
              signals={scopeOrder.signals}
              envelopeSignalById={envelopeSignalById}
              rulers={rulers}
              activeRulerId={activeRulerId}
              deltaInfo={deltaInfo}
              viewSpan={viewEnd - viewStart}
              signalMetrics={signalMetrics}
              circuit={circuit}
              baseline={baseline}
              canCompareBaseline={Boolean(runMeta?.isComplete && !runMeta.hasGap)}
              onSelectRuler={selectRuler}
              onRemoveRuler={removeRuler}
            />
          </div>

          <div className="events-panel">
            <div className="panel-title-row">
              <span className="panel-title">
                离散事件 ({dataset?.events.length ?? 0})
              </span>
              {dataset.events.length > eventsPerPage && <div className="toolbar-group">
                <button type="button" className="btn btn-xs" disabled={!eventPage} onClick={() => setEventPage(eventPage - 1)}>上一页</button>
                <span>{eventPage + 1}/{Math.ceil(dataset.events.length / eventsPerPage)}</span>
                <button type="button" className="btn btn-xs" disabled={(eventPage + 1) * eventsPerPage >= dataset.events.length}
                  onClick={() => setEventPage(eventPage + 1)}>下一页</button>
              </div>}
              {selectedEvent && (
                <span className="selected-ev-tag">
                  seq={selectedEvent.key.sequence} · {selectedEvent.key.stableId}
                </span>
              )}
            </div>
            {jointResult && <JointEventSearch events={dataset.events} onLocate={index => {
              setEventPage(Math.floor(index / eventsPerPage));
              handleSelectEventRow(dataset.events[index]);
            }} />}
            {controlEvents && selectedEvent && <ControlEventDetails event={selectedEvent} />}
            <div className="events-scroll">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>序号</th>
                    <th>{controlEvents ? '时间（s）' : '拍数'}</th>
                    <th>微步</th>
                    <th>优先级</th>
                    <th>稳定标识</th>
                    <th>{controlEvents ? '发布值' : '寄存器'}</th>
                  </tr>
                </thead>
                <tbody>
                  {dataset.events.slice(eventPage * eventsPerPage, (eventPage + 1) * eventsPerPage).map((ev) => {
                    const isSel = selectedEvent?.key.sequence === ev.key.sequence;
                    return (
                      <tr
                        key={`${ev.key.sequence}-${ev.key.tick}-${ev.key.stableId}`}
                        data-testid={controlEvents ? 'control-event-row' : undefined}
                        data-instance-path={instancePath(ev)}
                        data-sequence={ev.key.sequence}
                        className={isSel ? 'selected-row' : ''}
                        onClick={() => handleSelectEventRow(ev)}
                      >
                        <td>{ev.key.sequence}</td>
                        <td>{controlEvents ? ev.key.time : ev.key.tick}</td>
                        <td>{ev.key.microstep}</td>
                        <td>{ev.key.priority}</td>
                        <td>{jointResult && instancePath(ev) && `${instancePath(ev)} · `}{ev.key.stableId}</td>
                        <td className="reg-cell">
                          {controlEvents ? eventValue(ev.stateChanges?.right ?? ev.stateChanges?.outputs) : ev.registers ? JSON.stringify(ev.registers) : '—'}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </div>
        </div>}
      </section>
    </div>
    );
  };

  const runDiagnostics = diagnosticsOpen && runMeta && (
        <section className="diagnostics-drawer" aria-label="运行诊断">
          <div className="diagnostics-header">
            <div className="diagnostics-summary">
              <strong>运行诊断</strong>
              <span>运行 ID：{runMeta.runId}</span>
              <span>格式：{runMeta.format}</span>
              <span>状态：{formatJobStatus(runMeta.status)}</span>
              <span>终止原因：{runMeta.terminationReason ?? '—'}</span>
              <span>S：{runMeta.lastCommitS ?? '未知'}</span>
              <span>D：{runMeta.verifiedPrefixD}</span>
              <span>首个缺块序号：{runMeta.firstGapBlockSeq ?? '—'}</span>
              {runMeta.diagnosticsPath && <span>路径：{runMeta.diagnosticsPath}</span>}
            </div>
            <button type="button" className="btn" onClick={() => setDiagnosticsOpen(false)}>
              关闭
            </button>
          </div>
          <div className="diagnostics-table-wrap">
            {runMeta.diagnostics.length === 0 ? (
              <div className="empty-hint">暂无诊断记录。</div>
            ) : (
              <table className="data-table">
                <thead>
                  <tr>
                    <th>级别</th>
                    <th>诊断码</th>
                    <th>实例 / 指针</th>
                    <th>时间</th>
                    <th>说明</th>
                    <th>建议</th>
                  </tr>
                </thead>
                <tbody>
                  {runMeta.diagnostics.map((d, idx) => (
                    <tr key={idx}>
                      <td className={`sev-${d.severity ?? 'info'}`}>{formatSeverity(d.severity)}</td>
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
      );

  const scopeToolbar = (tools: React.ReactElement) => popup.target ? createPortal(
    <div className="workbench-shell" data-testid="scope-window">
      <header className="toolbar">
        <div className="toolbar-group product-header">
          <strong className="brand-title"><Icon name="scope" />波形记录</strong>
          <span>{scopeIds.length ? `${scopeIds.length} 路接线` : '全部通道'}</span>
          {runMeta && <span>{runMeta.isComplete ? '已完成' : incompleteBannerText}</span>}
          <button type="button" className="btn" data-testid="scope-dock" style={{ marginLeft: 'auto' }} onClick={() => revealScope(false)}>停靠到画布下方</button>
        </div>
        {tools}
      </header>
      {runDiagnostics}
      {renderScopeExperience()}
      <div className="status-bar">{statusMessage}</div>
    </div>, popup.target) : tools;

  const available = scopes.filter(s => !popup.targets.has(s.id));
  const renderWiredScope = (id: string, docked: boolean) => (
    <ScopeSession key={id} id={id} sessions={sessions} bridge={bridgeRef.current}
      model={measurement.current?.model ?? doc} dataset={measurement.current ? dataset : null}
      runMeta={measurement.current ? runMeta : null} bounds={bounds} selected={selectedEvent} page={eventPage}>
      {view => <div className="workbench-shell wired-scope" data-testid={docked ? 'scope-docked' : 'scope-window'} data-scope-id={id}>
        <header className="toolbar">
          {!docked && <div className="toolbar-group product-header">
            <strong className="brand-title"><Icon name="scope" />示波器 {id}</strong>
            <span>{view.channels.length} 路接线</span>
            {runMeta && <span>{formatJobStatus(runMeta.status)} · {formatSIValue(bounds.maxTime, 's')}</span>}
            <button className="btn" data-testid="scope-dock" style={{ marginLeft: 'auto' }}
              onClick={() => dockScope(id)}>停靠到画布下方</button>
          </div>}
          <div className="scope-ribbon">
            <div className="toolbar-group">
              {docked && available.map(s => <button className="btn" key={s.id} data-testid="scope-tab"
                data-scope-id={s.id} aria-pressed={s.id === id} onClick={() => dockScope(s.id)}>{s.id}</button>)}
              <button className="btn" data-testid="scope-follow" aria-pressed={view.following}
                onClick={view.follow}>{view.following ? '跟随中' : '跟随最新'}</button>
              <button className="btn" data-testid="scope-reset" onClick={view.handleResetView}>重置缩放</button>
              <button className="btn" onClick={view.toggleDisplay}>{view.displayMode === 'stacked' ? '分轨' : '叠加'}</button>
              <button className="btn" data-testid="scope-add-ruler-toolbar" onClick={view.addRuler}>+ 添加标尺</button>
              <button className="btn scope-active-ruler-btn" onClick={view.toggleCursor}>
                {view.activeRulerColor && <span className="ruler-dot" style={{ backgroundColor: view.activeRulerColor }} />}
                当前标尺：{view.activeRulerLabel}
              </button>
              {!docked && (['json', 'csv'] as const).map(format => <button className="btn" key={format}
                disabled={!view.scopeOrder.signals.length} onClick={() => bridgeRef.current?.exportRaw(format,
                  { startTime: bounds.minTime, endTime: bounds.maxTime },
                  dataset, undefined, showingLocal, view)}>导出通道 {format.toUpperCase()}</button>)}
            </div>
          </div>
        </header>
        {renderScopeExperience(docked, view)}
        {!docked && <div className="status-bar">拖动可横纵平移 · 滚轮缩放（纵轴幅值，横轴时间，绘图区双轴）· 拖动标尺测量 ·{' '}
          {formatSIValue(view.viewStart, 's')} – {formatSIValue(view.viewEnd, 's')}</div>}
      </div>}
    </ScopeSession>
  );
  const renderDockedScope = () => {
    if (!scopes.length || activeDock === '' || (!measurement.current && dataset)) return renderScopeExperience(true);
    const selected = available.find(s => s.id === activeDock) ?? available[0];
    if (selected) return renderWiredScope(selected.id, true);
    return <div className="empty-hint">所有示波器已在独立窗口打开。可在窗口中选择停靠。</div>;
  };

  return (
    <div className="workbench-shell" aria-busy={navigating} data-selected-ids={JSON.stringify(wb.selectedIds)}>
      {scopes.map(({ id }) => {
        const target = popup.targets.get(id);
        return target ? createPortal(renderWiredScope(id, false), target, id) : null;
      })}
      <header className="toolbar">
        <div className="toolbar-group product-header">
          <span className="brand-title"><Icon name="model" />DDEAsim 工作台</span>
          <div className="mode-switcher" role="group" aria-label="功能组件">
            {(['circuit', 'control'] as const).map((m) => (
              <button
                key={m}
                type="button"
                className="btn"
                aria-pressed={!pcbActive && wb.surfaceMode !== 'scope' && doc.kind === m}
                disabled={navigating || (m !== doc.kind && busy)}
                onClick={() => handleSwitchSurfaceMode(m)}
                data-testid={`mode-btn-${m}`}
              >
                {formatSurfaceMode(m)}
              </button>
            ))}
          </div>
          <button type="button" className="btn" data-testid="mode-btn-pcb" aria-pressed={pcbActive}
            disabled={navigating} onClick={() => { closePanel(); setPcbActive(true); }}>PCB 仿真</button>
          <button type="button" className="btn btn-secondary" data-testid="mode-btn-scope"
              aria-pressed={popup.targets.size > 0 || (!pcbActive && wb.surfaceMode === 'scope')} onClick={() => handleSwitchSurfaceMode('scope')}>
            示波器 ↗
          </button>
          {!pcbActive && wb.parentProject && <button type="button" className="btn" disabled={busy || navigating}
            data-testid="project-back-btn" onClick={returnToParent}>← 返回 {wb.parentProject.history.present.projectId}</button>}
          {!pcbActive && wb.draftOrigin && <button type="button" className="btn" disabled={busy || navigating}
            data-testid="draft-return-btn" onClick={() => guardNavigation(() => {
              resetProjectScope();
              setWb(wb.draftOrigin!);
              setStatusMessage('已返回原工程，未覆盖原件。');
            })}>← 返回原工程</button>}
          {!pcbActive && wb.surfaceMode !== 'scope' && <span className="current-project" data-testid="active-project"
            data-layout-dirty={layoutDirty} title={wb.sourcePath ?? undefined}>
            {wb.draftOrigin ? '草稿副本 · ' : !wb.projectLoaded && '本地 · '}{doc.projectId}{(dirty || layoutDirty) && ' *'}
          </span>}
          {!hostAvailable && <span className="badge badge-browser">浏览器回退模式</span>}
          {displayedRevision !== undefined && displayedRevision !== wb.history.modelRevision &&
            <span className="badge badge-incomplete" data-testid="circuit-result-stale">波形为第 {displayedRevision} 版 · 当前第 {wb.history.modelRevision} 版</span>}
          {runMeta && showScopeControls && (
            <span
              className={`badge ${runMeta.isComplete ? 'badge-complete' : 'badge-incomplete'}`}
            >
              {runMeta.engine === 'circuit-l1/1' && 'L1 · '}
              {runMeta.isComplete
                ? `已完成 · D=S=${runMeta.verifiedPrefixD}`
                : `${formatJobStatus(runMeta.status)} · D=${runMeta.verifiedPrefixD}`}
            </span>
          )}
          {shmStatus?.connected && (
            <span className="badge badge-shm">
              SHM · D={shmStatus.verifiedPrefixD}/S={shmStatus.lastCommitS} · 跳帧=
              {shmStatus.previewSkippedFrames}
            </span>
          )}
        </div>

        {!pcbActive && wb.surfaceMode !== 'scope' && <div className="studio-ribbon">
          <div className="tool-group">
            <Tool icon="new" data-testid="new-model-btn" disabled={busy || navigating} onClick={() => setPanel('new')}>新建</Tool>
            <Tool icon="open" data-testid="open-project-btn" disabled={busy || navigating} onClick={handleOpenProjectClick}>打开</Tool>
            <Tool icon="save" data-testid="save-project-btn" disabled={saveBlocked} onClick={() => handleSaveProject(false)}
              title={unified && saveAsCopy ? '另存独立控制实验，保留原工程' : generic && wb.requiresSaveAs ? '另存电路副本，保留原工程' : hostAvailable && wb.sourcePath ? '保存当前工程' : hostAvailable && generic ? '另存电路工程' : '下载工程副本'}>
              {(generic || unified) && wb.requiresSaveAs ? '另存副本' : '保存'}</Tool>
            {hostAvailable && generic && wb.sourcePath && !wb.draftOrigin && !wb.parentProject &&
              (canUpgrade || coupled) && doc.instances?.length === 1 && doc.resources?.length === 1 &&
              <UpgradeCopy legacy={!!canUpgrade} sourcePath={wb.sourcePath} document={doc} dirty={dirty || layoutDirty}
                busy={busy || navigating}
                request={(path, revision, token) => bridgeRef.current!.upgradeProject(path, revision, token)}
                original={upgrade?.copy === wb.treeSummary?.entryPath ? upgrade?.original : undefined}
                opened={(copy, original) => setUpgrade({ copy, original })}
                revert={path => guardNavigation(() => {
                  setNavigating(true);
                  bridgeRef.current?.openProjectPath(path);
                })} />}
            <Tool icon="undo" data-testid="canvas-undo" disabled={deviceBusy || !wb.history.undoStack.length} onClick={() => setWb(undoWorkbench)}>撤销</Tool>
            <Tool icon="redo" data-testid="canvas-redo" disabled={deviceBusy || !wb.history.redoStack.length} onClick={() => setWb(redoWorkbench)}>重做</Tool>
          </div>
          <div className="tool-group">
            <Tool icon="library" data-testid="dock-tab-library" aria-pressed={dockLayout.leftOpen && dockLayout.centerTab === 'schematic'}
              onClick={() => setWb(prev => applyDockLayoutChange(prev, { leftOpen: !dockLayout.leftOpen || dockLayout.centerTab !== 'schematic', centerTab: 'schematic' }))}>元件库</Tool>
            <Tool icon="project" data-testid="dock-tab-project" onClick={() => setPanel('project')}>工程</Tool>
            <Tool icon="probe" data-testid="dock-tab-probes" onClick={() => setPanel('probes')} title={`示波器与测量（${scopes.length}）`}>测量</Tool>
            <Tool icon="edit" data-testid="dock-tab-inspector" onClick={() => setPanel('inspector')}>属性</Tool>
            <Tool icon="check" data-testid="dock-tab-diagnostics" onClick={() => setPanel('diagnostics')}>诊断 ({diagnosticCount})</Tool>
          </div>
          <div className="toolbar-group" data-testid="run-trust-bar">
            {hostAvailable && wb.projectLoaded && !unified && !(generic && wb.requiresSaveAs) && <div className="toolbar-group" data-testid="trust-gate-banner" title={wb.trust.readOnlyReason ?? undefined}>
            <span
              className={`badge ${wb.trust.trustGranted ? 'badge-complete' : 'badge-incomplete'}`}
              data-testid="trust-badge"
            >
              {wb.trust.trustGranted ? '原生代码已授信' : '原生代码未授信'}
            </span>
            {!wb.trust.trustGranted ? (
              <button
                type="button"
                className="btn btn-xs btn-secondary"
                onClick={() => bridgeRef.current?.grantTrust('native')}
                data-testid="grant-trust-btn"
              >
                授予原生信任
              </button>
            ) : (
              <button
                type="button"
                  className="btn btn-xs"
                  disabled={deviceBusy}
                  onClick={() => bridgeRef.current?.revokeTrust()}
                data-testid="revoke-trust-btn"
              >
                撤销信任
              </button>
            )}
            </div>}

            <Tool icon="settings" data-testid="simulation-settings-btn" disabled={busy || navigating}
              onClick={() => setPanel('simulation')}>仿真设置</Tool>
            {canCreateControlExperiment(doc) && !wb.draftOrigin && <Tool icon="model" data-testid="control-create-experiment"
              disabled={busy || navigating} title="查看差异，创建独立控制实验副本" onClick={() => setPanel('control')}>创建独立实验</Tool>}
            {canExportControl && <Tool icon="model" data-testid="control-template-open"
              disabled={busy || navigating || !doc.components?.length}
              title="使用画布上的控制块配置时钟与外部端口，导出供电路引用的模板"
              onClick={() => setPanel('template')}>导出控制模板</Tool>}
            {inspectable && <Tool icon="check" data-testid="control-inspect-btn"
              disabled={!hostAvailable || navigating || !!wb.controlRequestId}
              title={hostAvailable ? '只读检查控制结构和迁移差异，不执行用户模块' : '控制静态预检需要桌面工作台'}
              onClick={handleControlInspection}>控制预检</Tool>}
            <Tool icon="run" disabled={!!blocked} data-testid="job-run-btn"
              title={blocked || (local ? '在本地逐拍采样并查看波形' : '运行当前仿真')} onClick={handleRunJob}>
              {local ? '本地预览' : unified ? '运行独立实验' : level === 'L1' ? '运行' : `运行 ${level}`}
            </Tool>
            {smallSignal.busy && dockLayout.centerTab !== 'sweep' &&
              <button type="button" className="btn" onClick={smallSignal.cancel}>取消扫频</button>}
            {previewing && <button type="button" className="btn" data-testid="preview-stop" onClick={() => {
              stopPreview();
              setStatusMessage('已停止本地预览，保留已采样的波形。');
            }}>停止预览</button>}
            {(blocked || circuit) && <div className="drive-status" data-testid={driveProblem ? 'drive-status' : undefined}>
              <span role="status" data-testid={circuit ? 'circuit-compile-status' : 'run-block-reason'}
                title={blocked} className={runReason && !review.pending && !busy && !templateNotice ? 'sev-error' : ''}>
                {blocked || `预检通过 · ${review.report?.channels?.length} 路信号`}
              </span>
              <div>
                {((blocked && !templateNotice) || circuit) && <button type="button" data-testid="run-view-diagnostics" className="btn btn-xs"
                  onClick={() => setPanel('diagnostics')}>{circuit ? '查看编译与诊断' : '查看诊断'}</button>}
                {circuit && !preflight && !requested.error && !busy && !navigating &&
                  <button type="button" className="btn btn-xs" data-testid="circuit-compile-action"
                    onClick={review.pending ? review.cancel : review.retry}>{review.pending ? '取消检查' : '重新检查'}</button>}
              </div>
            </div>}
            {loadProblem && <div className="drive-status" data-testid="load-error"><span className="sev-error">{loadProblem}</span></div>}
            {offDevices.length > 0 && <div className="drive-status" data-testid="igbt-off">
              <span className="sev-error">{offDevices.join('，')}</span>
            </div>}
            {level === 'L2' && <>
              {dockLayout.centerTab !== 'l2' && <button className="btn" type="button"
                onClick={() => setWb(prev => applyDockLayoutChange(prev, { centerTab: 'l2', bottomOpen: false }))}>器件配置与结果</button>}
              {deviceBusy && <span className="badge badge-shm" role="status">
                {devicePhase === 'preparing' ? '正在生成 L1 门极' : devicePhase === 'stopping' ? '正在取消' : 'L2 · ngspice 求解中'}
              </span>}
              {devicePhase === 'solving' && <button type="button" className="btn" data-testid="l2-cancel-btn" onClick={() => {
                if (!pendingDevice.current) return;
                setDevicePhase('stopping');
                bridgeRef.current?.cancelDevice(pendingDevice.current.request.requestId);
              }}>取消 L2</button>}
              {deviceResult && <span className="badge badge-complete">L2 · 已收敛 · {deviceResult.kind === 'dpt' ? '双脉冲' : '开环短窗'}</span>}
            </>}
            {wb.job.status === 'running' && (
              <button
                type="button"
                className="btn"
                disabled={!wb.job.runId}
                onClick={() => wb.job.runId && bridgeRef.current?.pauseJob(wb.job.runId)}
                data-testid="job-pause-btn"
              >
                暂停
              </button>
            )}
            {wb.job.status === 'paused' && wb.job.frozenDocument && isCircuitL1(wb.job.frozenDocument) &&
              <button type="button" className="btn" disabled={!wb.job.runId} data-testid="circuit-step-btn"
                onClick={() => wb.job.runId && bridgeRef.current?.stepCircuit(wb.job.runId)}>单步</button>}
            {wb.job.status === 'paused' && wb.job.frozenDocument && isUnifiedControl(wb.job.frozenDocument) &&
              <button type="button" className="btn" disabled={!wb.job.runId} data-testid="control-step-btn"
                title="按冻结版本推进一条记录" onClick={() => wb.job.runId && bridgeRef.current?.stepControl(wb.job.runId)}>单步</button>}
            {wb.job.status === 'paused' && (
              <button
                type="button"
                className="btn btn-primary"
                disabled={!wb.job.runId}
                onClick={() => wb.job.runId && bridgeRef.current?.resumeJob(wb.job.runId)}
                data-testid="job-resume-btn"
              >
                继续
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
                  取消
                </button>
                <button
                  type="button"
                  className="btn btn-danger"
                  disabled={!wb.job.runId}
                  onClick={() => wb.job.runId && bridgeRef.current?.cancelJob(wb.job.runId, true)}
                  data-testid="job-force-cancel-btn"
                >
                  强制停止
                </button>
              </>
            )}
            {wb.job.status !== 'idle' && (jobActive || level === 'L1') && (
              <span className="badge badge-shm" data-testid="job-status-badge">
                {circuit && 'L1 · '}
                {formatJobStatus(wb.job.status)} · S={wb.job.S} · D={wb.job.D} ·{' '}
                {formatSIValue(wb.job.timeS, 's')}
                {wb.job.frozenRevision !== null ? ` · 冻结#r${wb.job.frozenRevision}` : ''}
              </span>
            )}
          </div>
        </div>}

        <input ref={fileInputRef} type="file" accept=".json,.raw.json,.ddec,.ddea"
          onChange={handleFileInputChange} style={{ display: 'none' }} />
        <input ref={draftInputRef} type="file" accept=".ddraft" data-testid="draft-file-input"
          onChange={e => {
            const file = e.target.files?.[0];
            e.target.value = '';
            if (file) void importDraft(file);
          }} style={{ display: 'none' }} />
        {showScopeControls && (!pcbActive || popup.target) && scopeToolbar(<div className="scope-ribbon">
        <Tool icon="open" data-testid="scope-data-btn" onClick={() => setPanel('data')}>波形数据</Tool>
        {panel === 'data' && <StudioDialog title="波形数据与连接" onClose={closePanel}>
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
            打开 JSON…
          </button>
          {hostAvailable && (
            <button type="button" className="btn btn-secondary" onClick={handleOpenRunDirClick}>
              打开运行目录…
            </button>
          )}
        </div>

        {hostAvailable && (
          <StudyPath onOpen={path => {
            clearMeasurement();
            bridgeRef.current?.loadRunPath(path);
            closePanel();
          }} />
        )}
        {hostAvailable && (
          <div className="toolbar-group">
            <input
              type="text"
              className="shm-input"
              value={shmMappingInput}
              onChange={(e) => setShmMappingInput(e.target.value)}
              placeholder="SHM 映射名称"
              aria-label="共享内存映射名称"
            />
            <button type="button" className="btn" onClick={handleToggleShm}>
              {shmStatus?.connected ? '断开 SHM' : '连接 SHM'}
            </button>
          </div>
        )}
        </StudioDialog>}

        <div className="toolbar-group">
          <button
            type="button"
            className="btn"
            onClick={() => setDisplayMode((m) => (m === 'stacked' ? 'overlay' : 'stacked'))}
          >
            视图：{displayMode === 'stacked' ? '分轨' : '叠加'}
          </button>
          {!showingLocal && <button
            type="button"
            className={`btn ${scopeSelectionMode === 'window' ? 'btn-primary' : ''}`}
            onClick={() =>
              setScopeSelectionMode((m) => (m === 'window' ? 'pan' : 'window'))
            }
            data-testid="scope-box-select-btn"
            title="切换框选模式以选取 L1 门极短窗并执行 L2 开环重放"
          >
            {scopeSelectionMode === 'window' ? '框选：开启' : '框选 L2 短窗'}
          </button>}
          {l2OverlayActive && wb.l2ShortWindowResult && (
            <button
              type="button"
              className="btn btn-secondary"
              onClick={() => setL2OverlayActive(false)}
              data-testid="scope-clear-l2-overlay-btn"
            >
              隐藏 L2 叠加
            </button>
          )}
          {runMeta && <button type="button" className="btn" data-testid="scope-follow" aria-pressed={recordFollowing}
            onClick={() => {
              setFollowing(true);
              setViewStart(bounds.minTime);
              setViewEnd(bounds.maxTime);
            }}>{recordFollowing ? '跟随中' : '跟随最新'}</button>}
          <button type="button" className="btn" onClick={handleResetView}>
            重置缩放
          </button>
          <button
            type="button"
            className="btn"
            data-testid="scope-add-ruler-toolbar"
            disabled={!dataset}
            onClick={addRuler}
            title="在当前示波器视野中添加一条测量标尺"
          >
            + 添加标尺
          </button>
          <button
            type="button"
            className="btn scope-active-ruler-btn"
            onClick={cycleActiveRuler}
            title="在画布左键点击放置当前标尺；拖动任意标尺可移动测量位置"
          >
            {activeRuler?.color && <span className="ruler-dot" style={{ backgroundColor: activeRuler.color }} />}
            当前标尺：{activeRuler?.label ?? '无'}
          </button>
          {runMeta && (
            <button
              type="button"
              className={`btn ${diagnosticsOpen ? 'btn-primary' : ''}`}
              onClick={() => setDiagnosticsOpen((v) => !v)}
            >
              诊断 ({runMeta.diagnostics.length})
            </button>
          )}
          <button
            type="button"
            className="btn btn-primary"
            disabled={!dataset}
            onClick={() => handleExport('json')}
          >
            {runMeta && scopeIds.length ? '导出原生记录 JSON' : '导出原始 JSON'}
          </button>
          <button
            type="button"
            className="btn btn-secondary"
            disabled={!dataset}
            onClick={() => handleExport('csv')}
          >
            {runMeta && scopeIds.length ? '导出原生记录 CSV' : '导出原始 CSV'}
          </button>
        </div>
        </div>)}
      </header>

      {panel === 'new' && <StudioDialog title="新建模型" onClose={closePanel}>
        <div className="model-choices">
          <button type="button" data-testid="new-signal-demo" onClick={() => newModel('control', true)}><Icon name="probe" /><strong>信号源示例</strong>阶跃与斜坡求和后放大，可直接运行</button>
          <button type="button" data-testid="new-control" onClick={() => newModel('control')}><Icon name="model" /><strong>空白控制图</strong>连接信号源、运算和延迟模块</button>
          <button type="button" data-testid="new-circuit" onClick={() => newModel('circuit')}><Icon name="chip" /><strong>空白电路图</strong>自由搭建电路并运行仿真</button>
        </div>
      </StudioDialog>}
      {panel === 'template' && canExportControl &&
        <ControlTemplate document={doc} onClose={closePanel} onApply={exportControlTemplate} />}
      {panel === 'control' && canCreateControlExperiment(doc) && <StudioDialog title="创建独立控制实验" onClose={closePanel}>
        <div className="simulation-form" data-testid="control-conversion-preview">
          <strong>迁移差异预览</strong>
          <p>控制块和接线将转为工作进程可执行的实验副本。保存时选择新的 .ddea 文件，原文件保持不变。</p>
          <p>停止时间 {settings.stop} s，记录间隔 {settings.step} s。
            {(doc.clocks?.length ?? 0) > 1 ? '保留各任务周期。' : `按本地预览步长设置任务周期 ${settings.step} s。`}
            创建后可在仿真设置中分别调整任务周期、记录间隔与断点。</p>
          <p>本地信号预览会计算终点。独立实验在终点只记录状态，任务在此之前触发。暂停后修改画布只影响下一次运行。</p>
          <footer className="settings-actions">
            <button type="button" className="btn" onClick={closePanel}>取消</button>
            <button type="button" className="btn btn-primary" data-testid="control-confirm-experiment" onClick={() => {
              const next = createControlExperiment(doc, settings);
              setWb(prev => prev.history.present !== doc ? { ...prev, editConflict: true } :
                applyCanvasCommand(prev, { category: 'model', label: '创建独立控制实验', apply: () => next, revert: () => doc }));
              if (wb.trust.trustGranted) bridgeRef.current?.revokeTrust();
              resetProjectScope();
              closePanel();
              setStatusMessage('已创建独立控制实验，可进行控制预检或运行实验。');
            }}>创建实验副本</button>
          </footer>
        </div>
      </StudioDialog>}
      {panel === 'simulation' && <SimulationSettings document={doc} local={local} settings={{ ...settings, level }}
        jointPorts={jointPorts}
        reason={runReason} selection={wb.shortWindowSelection} onClose={closePanel} onApply={(updated, next) => {
          setSettings(updated);
          if (inspectionDocument !== doc && (updated.step !== settings.step || updated.stop !== settings.stop)) {
            setWb(prev => ({ ...prev, ...clearControlInspection }));
          }
          if (next !== doc) setWb(prev => prev.history.present !== doc ? { ...prev, editConflict: true } :
            applyCanvasCommand(prev, {
              category: 'model', label: unified ? '配置独立控制实验' : '配置电路仿真',
              apply: model => unified ? { ...model, clocks: next.clocks, experiment: next.experiment }
                : { ...model, components: next.components, experiment: next.experiment,
                    ...(isCoupled(next) && { clocks: next.clocks, ports: next.ports,
                      instances: next.instances, connections: next.connections }) },
              revert: () => doc,
            }));
          if (device !== updated.device) {
            setDeviceResult(undefined);
            setDeviceError('');
          }
          closePanel();
          setStatusMessage(local ? `本地信号预览 · 停止时间 ${updated.stop} s · 步长 ${updated.step} s`
            : unified ? '已应用独立控制实验设置。' : `已应用 ${updated.level} 仿真设置`);
        }} />}

      {choices.length > 0 && <div className="trust-banner">
        选择要打开的子工程：
        {choices.map(inst => <button key={inst.instanceId} className="btn" onClick={() => handleOpenPeerInstance(inst)}>
          {inst.instanceId} · {inst.targetProjectId}
        </button>)}
        <button className="btn" onClick={() => setChoices([])}>取消</button>
      </div>}
      {draftConflict && <StudioDialog title="草稿基准发生变化" onClose={() => setDraftConflict(null)}>
        <p>草稿「{draftConflict.projectId}」与当前工程或磁盘版本不一致。原件将保留，副本没有原件的保存路径和原生授权。</p>
        <button className="btn" data-testid="draft-cancel" onClick={() => setDraftConflict(null)}>保留当前工程</button>
        <button className="btn btn-primary" data-testid="draft-copy" onClick={() => {
          resetProjectScope();
          setWb(prev => openDraftCopy(prev, draftConflict));
          setDraftConflict(null);
          setErrorBanner(null);
          setStatusMessage('已打开独立草稿副本。可继续编辑或返回原工程。');
        }}>另开副本</button>
      </StudioDialog>}
      {pendingLeave && <div className="navigation-guard">
        <div className="trust-banner" role="alertdialog" aria-modal="true" data-testid="navigation-guard">
          <span>工程 {pendingLeave.project} 有未保存的修改。要保留修改，请先取消切换并保存工程。</span>
          <button className="btn btn-primary" autoFocus onClick={() => setPendingLeave(null)} data-testid="stay-btn">取消切换</button>
          <button className="btn btn-danger" onClick={() => { setPendingLeave(null); pendingLeave.go(); }} data-testid="discard-btn">放弃修改并切换</button>
        </div>
      </div>}

      {/* Peer Editor Unavailable Inline Fallback */}
      {wb.peerFallback && (
        <div className="incomplete-banner" role="status" data-testid="peer-unavailable-banner">
          <div className="incomplete-banner-main">
            <span className="incomplete-banner-title">
              无法打开关联{formatSurfaceMode(wb.peerFallback.targetKind)}工程
            </span>
            <span className="incomplete-banner-meta">
              目标={wb.peerFallback.targetPath} · {wb.peerFallback.reason}
              {wb.peerFallback.targetSummary ? ` · ${wb.peerFallback.targetSummary}` : ''}
            </span>
          </div>
          <button
            type="button"
            className="btn btn-xs"
            onClick={() => setWb((prev) => ({ ...prev, peerFallback: null }))}
          >
            忽略
          </button>
        </div>
      )}

      {runMeta && !runMeta.isComplete && (
        <div className="incomplete-banner" role="alert" data-testid="incomplete-banner">
          <div className="incomplete-banner-main">
            <span className="incomplete-banner-title">{incompleteBannerText}</span>
            <span className="incomplete-banner-meta">
              状态={formatJobStatus(runMeta.status)}
              {runMeta.terminationReason ? ` · 原因=${runMeta.terminationReason}` : ''}
              {` · S=${runMeta.lastCommitS ?? '未知'}`}
              {runMeta.hasGap ? ` · 断块@${runMeta.firstGapBlockSeq ?? '?'}` : ''}
              {runMeta.inferredCrash ? ' · 推断崩溃' : ''}
            </span>
          </div>
          <button
            type="button"
            className="btn btn-diag-open"
            onClick={() => setDiagnosticsOpen((v) => !v)}
          >
            {diagnosticsOpen
              ? '隐藏诊断'
              : `查看诊断 (${runMeta.diagnostics.length})`}
          </button>
        </div>
      )}

      {errorBanner && (
        <div className="error-banner" role="alert">
          <button type="button" className="btn btn-xs" style={{ float: 'right' }} onClick={() => setErrorBanner(null)}>关闭</button>
          <strong>{errorBanner.source ? `[${errorBanner.source}] ` : ''}错误：</strong>
          {errorBanner.message ?? ''}
          {errorBanner.diagnostics && errorBanner.diagnostics.length > 0 && (
            <ul className="diag-list">
              {errorBanner.diagnostics.map((d, i) => (
                <li key={i}>
                  <code>{d.code ?? 'diag'}</code>
                  {d.pointer ? ` 位于 ${d.pointer}` : ''}
                  {d.line ? `（第 ${d.line} 行）` : ''}
                  {d.signalId || d.signal_id ? ` [${d.signalId ?? d.signal_id}]` : ''}：
                  {d.message}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {!popup.target && runDiagnostics}

      <PcbWorkbench client={pcbClient} extensions={pcbExtensions} active={pcbActive} available={hostAvailable}
        references={diagram.kind === 'circuit' ? (diagram.components ?? []).map(c => c.id) : []}
        selected={wb.selectedIds}
        onLocate={id => { setPcbActive(false); focusDiagnostic([id]); }} />
      {!pcbActive && measurement.current && dataset && runMeta &&
        <PowerReport signals={dataset.signals} incomplete={!runMeta.isComplete || !!runMeta.hasGap} />}
      {pcbActive ? null : wb.surfaceMode === 'scope' ? (
        renderScopeExperience(false)
      ) : (
        <DockLayout
          key={wb.sourcePath ?? doc.projectId}
          diagramLabel={doc.kind === 'control' ? '控制框图' : '电路原理图'}
          layout={dockLayout}
          onLayoutChange={patch => {
            if (patch.centerTab === 'scope') return handleSwitchSurfaceMode('scope');
            if (patch.bottomOpen && !scopes.length) popup.dismiss('');
            setWb(prev => applyDockLayoutChange(prev, patch));
          }}
          panel={panel} closePanel={closePanel}
          leftProjectContent={
            <div className="project-dock-panel">
              <div className="toolbar-group">
                <button type="button" className="btn" data-testid="export-draft-btn"
                  disabled={busy || navigating || draftPending} onClick={exportDraft}
                  title="另存独立草稿，保留断线和未完成的编辑，不覆盖正式工程">另存草稿</button>
                <button type="button" className="btn" data-testid="restore-draft-btn"
                  disabled={busy || navigating || draftPending} onClick={() => {
                    closePanel();
                    guardNavigation(() => {
                      if (hostAvailable) void importDraft();
                      else draftInputRef.current?.click();
                    });
                  }}
                  title="从当前基准工程的 .ddraft 文件恢复，可撤销">恢复草稿</button>
              </div>
              <div className="toolbar-group">
            <button
              type="button"
              className="btn"
              data-testid="save-view-btn"
              onClick={() => handleSaveProject(true)}
              disabled={!hostAvailable || !sourcePath}
              title="仅保存视图与停靠区布局元数据，不改变模型摘要"
            >
              保存视图
            </button>
            <button
              type="button"
              className="btn"
              disabled={!hostAvailable || !sourcePath}
              onClick={() =>
                bridgeRef.current?.validateProjectTree({ path: sourcePath, document: doc })
              }
            >
              校验工程
            </button>
            <button
              type="button"
              className="btn"
              disabled={!hostAvailable || !sourcePath}
              onClick={() =>
                bridgeRef.current?.checkExternalDiff({ path: sourcePath, document: doc })
              }
            >
              检查外部差异
            </button>
              </div>
              <div className="panel-title">{formatSurfaceMode(doc.kind)}工程</div>
              {circuit && <CircuitHierarchy key={wb.sourcePath ?? doc.projectId} document={doc}
                onExport={hostAvailable ? document => bridgeRef.current!.exportCircuitTemplate({ document }) : undefined}
                onApply={next => {
                  if (!wb.sourcePath) throw new Error('请先保存父工程，以确定子电路文件所在目录。');
                  if (busy || navigating) throw new Error('请在作业结束且工程加载完成后修改子电路引用。');
                  const previous = doc;
                  setWb(prev => prev.history.present !== previous ? { ...prev, editConflict: true } :
                    applyCanvasCommand(prev, {
                      category: 'model', label: '配置层次子电路',
                      apply: model => ({ ...model, instances: next.instances, netBindings: next.netBindings,
                        view: next.view, experiment: next.experiment }),
                      revert: () => previous,
                    }));
                }} />}
              <div className="inspector-kv">
                <span>工程</span>
                <code>{doc.projectId}</code>
              </div>
              {doc.kind === 'control' && !doc.connections && doc.ports.length > 0 && !doc.experiment && <div className="empty-hint" data-testid="implicit-pi">
                此模板声明了工程端口，未保存内部连线。父工程单独设置的参数仍然有效。
              </div>}
              {wb.entryProjectId && (
                <div className="empty-hint">入口：{wb.entryProjectId} · 正在编辑与保存 {wb.sourcePath}</div>
              )}

              <div className="panel-title" style={{ marginTop: 8 }}>
                子工程实例 ({(doc.instances ?? []).length})
              </div>
              {(doc.instances ?? []).length === 0 ? (
                <div className="empty-hint">暂无子工程实例。</div>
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
                {doc.kind === 'circuit' ? '器件' : '控制模块'} ({(displayDiagram.components ?? []).length})
              </div>
              <div className="comp-chip-list">
                {(displayDiagram.components ?? []).map((c) => (
                  <button
                    key={c.id}
                    data-component-id={c.id}
                    data-testid={c === pwmDevices[0] ? 'buck-pwm' : undefined}
                    type="button"
                    className={`btn btn-xs ${wb.selectedIds.includes(c.id) ? 'btn-primary' : ''}`}
                    onClick={() => editNode(c.id)}
                  >
                    {c.id} · {componentLabel(c.type)}
                  </button>
                ))}
              </div>
            </div>
          }
          leftProbesContent={
            <div className="project-dock-panel" data-testid="probe-tree-panel">
              <p>把信号接到示波器输入端。双击示波器可打开波形窗口。</p>
              <button className="btn" type="button" data-testid="place-scope" disabled={modelLocked} onClick={() => {
                closePanel();
                setWb(prev => ({ ...applyDockLayoutChange(prev, { centerTab: 'schematic' }), activePlacementType: 'Scope' }));
              }}>放置示波器</button>
              {scopes.map(s => <section key={s.id} className="inspector-section">
                <button className="btn" type="button" data-testid="open-scope" data-scope-id={s.id}
                  onClick={() => editNode(s.id)}>{s.id} · 打开波形</button>
                {scopeInputs(s.id)}
              </section>)}
            </div>
          }
          leftLibraryContent={
            <ComponentLibrary wiringV2={wiringV2} kind={doc.kind} activeType={wb.activePlacementType} disabled={modelLocked}
              onSelect={type => setWb(prev => ({ ...prev, activePlacementType: prev.activePlacementType === type ? null : type }))} />
          }
          centerSchematicContent={
            <SchematicCanvas
              document={displayDiagram}
              validation={doc.kind === 'circuit' && doc.view?.networkTags ? undefined : schematicValidation}
              selectedIds={wb.selectedIds}
              readOnly={modelLocked}
              activePlacementType={wb.activePlacementType}
              highlightedNetId={wb.highlightedNetId}
              onExecuteCommand={executeDiagram}
              onSelectionChange={(ids) => setWb((prev) => ({ ...prev, selectedIds: ids, highlightedNetId: null }))}
              onPlaceComponent={handlePlaceComponent}
              shortcutsDisabled={!!panel || !!pendingLeave || !!cblockWizardComponent || wb.externalDiffOpen}
              onEditNode={editNode}
            />
          }
          centerScopeContent={renderDockedScope()}
          centerTuningContent={
            <TuningBodePanel
              key={`${doc.projectId}:${wb.history.modelRevision}`}
              circuitRequest={circuitRequest}
              document={doc}
              selectedIds={wb.selectedIds}
              request={wb.tuningSession?.request}
              digest={wb.tuningSession?.digest}
              joint={joint}
              analyzedJoint={wb.tuningSession?.joint}
              stale={wb.tuningStale}
              result={wb.tuningResult}
              onAnalyze={handleAnalyzeTuning}
              onApply={hostAvailable && !busy && !modelLocked && (unified || canApplyPiTuning(wb) || joint?.target) ? async edit => {
                if (edit.kind === 'joint') {
                  try {
                    const receipt = await bridgeRef.current?.compileCircuit({
                      frozenDocument: structuredClone(doc), frozenRevision: wb.history.modelRevision, sourcePath,
                    });
                    const verified = jointAnalysis(doc, receipt).target;
                    if (!verified || applyTuningEdit(wb, edit, verified) === wb) {
                      review.retry();
                      setStatusMessage('联合工程、模板或工作点已变化，请重新分析。');
                      return;
                    }
                    setWb(prev => {
                      const applied = applyTuningEdit(prev, edit, verified);
                      return applied === prev ? { ...prev, editConflict: true } : applied;
                    });
                    setStatusMessage(`已复核并提交 ${edit.target} 的实例覆盖，可撤销。`);
                  } catch {
                    review.retry();
                    setStatusMessage('无法复核联合执行计划，已阻止本次整定。');
                  }
                  return;
                }
                const next = applyTuningEdit(wb, edit);
                if (next === wb) return setStatusMessage('整定目标或版本已变化，请重新分析。');
                setWb(prev => prev === wb ? next : applyTuningEdit(prev, edit));
                if (edit.kind === 'instance') bridgeRef.current?.validateProjectTree({ path: next.sourcePath, document: next.history.present });
                setStatusMessage(`已将整定参数应用至 ${edit.target}，可撤销。`);
              } : undefined}
              onUndo={!busy && !modelLocked && wb.history.undoStack.at(-1)?.command.id === 'tuning.apply' ? () => {
                setWb(prev => prev.history === wb.history ? undoWorkbench(prev) : prev);
                setStatusMessage('已撤销整定，请重新分析。');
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
              activeRunId={runMeta?.isComplete ? runMeta.runId : undefined}
              modelDiff={wb.modelDiffReport}
              doublePulseResult={wb.doublePulseResult}
              selectedWindow={wb.shortWindowSelection}
              shortWindowPreview={wb.shortWindowPreview}
              l2Result={wb.l2ShortWindowResult?.requestId ? null : wb.l2ShortWindowResult}
              availableGateSignals={(dataset?.signals ?? []).filter(s => s.descriptor.quantity === 'logic' && s.descriptor.unit === '1').map(s => s.descriptor.id)}
              busVoltageSignals={(dataset?.signals ?? []).filter(s => s.descriptor.id.startsWith('V[') && s.descriptor.unit === 'V').map(s => s.descriptor.id)}
              inductorCurrentSignals={(dataset?.signals ?? []).filter(s => s.descriptor.id.startsWith('I[') && s.descriptor.unit === 'A').map(s => s.descriptor.id)}
              onPreviewDiff={handlePreviewModelDiff}
              onLoadDoublePulse={(compId, recordPath) => {
                lastL2RequestKindRef.current = 'dpt';
                bridgeRef.current?.loadDoublePulse({
                  recordPath,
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
                if (params.recordPath !== undefined) {
                  bridgeRef.current?.runShortWindow({ recordPath: params.recordPath });
                  return;
                }
                setWb((prev) => ({
                  ...prev,
                  shortWindowSelection: { startTime: params.startTime, endTime: params.endTime },
                }));
                bridgeRef.current?.runShortWindow(params);
              }}
              onSelectComponent={id => {
                setWb(prev => applyDockLayoutChange(prev, { centerTab: 'schematic' }));
                editNode(id);
              }}
              onEnableScopeBoxSelect={() => {
                setScopeSelectionMode('window');
                revealScope();
              }}
              onShowL2InScope={showOverlay}
            >
              {level === 'L2' ? <>
                <button type="button" className="btn" disabled={busy} onClick={() => setPanel('simulation')}>编辑器件仿真设置</button>
                {deviceError && <div className="a4-section sev-error" role="alert" data-testid="l2-direct-error">{deviceError}</div>}
                {deviceResult && <div className={deviceFull ? 'device-full' : undefined}>
                  <DeviceResult result={deviceResult} full={deviceFull} expand={() => setDeviceFull(prev => !prev)}
                    overlay={replayOrigin && runMeta?.isComplete && replayOrigin === runMeta.runId
                      ? () => showOverlay(deviceResult) : undefined} />
                </div>}
                <div className="panel-title">其他工具 · 模型检查、示例与历史记录（不执行上述求解）</div>
              </> : <div className="a4-toolbar">
                {doc.kind === 'circuit' && <button type="button" className="btn btn-primary" disabled={busy}
                  onClick={() => setPanel('simulation')}>仿真设置</button>}
              </div>}
            </ModelL2Panel>
          }
          centerSweepContent={
            <SweepOverlayPanel
              smallSignal={generic && wiringV2 && <SmallSignalPanel state={smallSignal} report={review.report}
                input={{ frozenDocument: requested.document, frozenRevision: wb.history.modelRevision, sourcePath }}
                reason={level !== 'L1' ? '请在仿真设置中选择 L1 工程实验。' : blocked} />}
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
                    if (!Array.isArray(parsed?.points) || !parsed.curveId || parsed.operatingCondition?.evidence ||
                        parsed.operatingCondition?.c4) {
                      throw new Error('请在桌面宿主中导入 C4、L1 清单及外部扫频记录，以核对来源和测量定义。');
                    }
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
                  title: `${doc.projectId} 扫频与批量对比报告`,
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
                  title: `${doc.projectId} 批量与扫频对比报告`,
                  sweepOverlay: wb.sweepOverlayResult,
                  batchSummary: wb.batchSummary,
                });
              }}
            />
          }
          rightInspectorContent={
            <InspectorPanel
              document={displayDiagram}
              selectedIds={wb.selectedIds}
              readOnly={modelLocked}
              onExecuteCommand={executeDiagram}
              onOpenCBlockWizard={(comp) => {
                closePanel();
                setWb((prev) => ({
                  ...prev,
                  cblockWizardComponentId: comp.id,
                  cblockGeneratedHeader: comp.cblock
                    ? generateLocalCBlockHeader(toCBlockHeaderSpec(comp.cblock))
                    : '',
                  cblockPendingDiff: null,
                  cblockDiagnostics: [],
                }));
              }}
              onOpenPeerEditor={handleOpenPeerInstance}
              onPreviewModelDiff={handlePreviewModelDiff}
            />
          }
          rightDiagnosticsContent={
            <div className="diagnostics-dock-panel">
              <div className="panel-title">
                校验与作业诊断 ({diagnosticCount})
              </div>
              <ControlInspectionPanel inspection={inspection} document={inspectionDocument} onFocus={focusDiagnostic}
                pending={!!wb.controlRequestId} error={wb.controlInspectionError}
                projection={inspection?.mode === 'draft' && inspectionDocument !== doc} />
              <CircuitReview doc={doc} validation={schematicValidation} report={review.report} onFocus={focusDiagnostic} />
              {combinedDiagnostics.length === 0 ? (
                !inspection && !wb.controlRequestId && !wb.controlInspectionError &&
                <div className="empty-hint">{inspectable ? '暂无画布诊断，可点击「控制预检」检查当前结构。' : '暂无诊断问题，原理图与工程树校验通过。'}</div>
              ) : (
                <div className="diag-cards">
                  {combinedDiagnostics.map((d, i) => (
                    <div key={i} className="signal-card">
                      <div className="signal-header">
                        <span className={`sev-${d.severity ?? 'error'}`}>
                          {formatSeverity(d.severity ?? 'error')}
                        </span>
                        <code>{d.code ?? 'diag'}</code>
                      </div>
                      <div className="diag-msg-cell">{d.message}</div>
                      {d.suggestion && <div className="empty-hint">{d.suggestion}</div>}
                      {diagnosticTargets(diagram, d).length > 0 && <button type="button" className="btn btn-xs"
                        data-testid="locate-diagnostic" data-code={d.code} data-component-id={diagnosticTargets(diagram, d)[0]}
                        onClick={() => focusDiagnostic(diagnosticTargets(diagram, d))}>
                        定位 {diagnosticTargets(diagram, d).join('、')}</button>}
                      {d.pointer && <div className="empty-hint">{d.pointer}</div>}
                    </div>
                  ))}
                </div>
              )}
            </div>
          }
          bottomContent={
            dockLayout.centerTab !== 'scope' ? renderDockedScope() : undefined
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
        controlRecord={controlRecord}
        activeDiagnostics={wb.job.diagnostics}
        result={nativeResult && nativeResult.meta.runId === wb.job.runId &&
          debugSource.current?.componentId === cblockWizardComponent?.id ? nativeResult : undefined}
        onGenerateStrictHeader={hostAvailable ? spec => bridgeRef.current?.generateCBlockHeader(spec, true) : undefined}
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
          setStatusMessage(`已更新 C-Block "${cblockWizardComponent.id}" 的端口定义`);
        }}
        onGrantTrust={() => {
          if (wb.draftOrigin) return setStatusMessage('草稿副本不能授予原生信任，请先另存并重新打开正式工程。');
          bridgeRef.current?.grantTrust('native');
        }}
        onCompileCBlock={(config) => {
          if (wb.draftOrigin) return setStatusMessage('草稿副本不能编译原生代码。');
          if (!cblockWizardComponent) return;
          bridgeRef.current?.compileCBlock({
            sourcePath: wb.sourcePath,
            document: doc,
            componentId: cblockWizardComponent.id,
            config,
          });
        }}
        onDebugRunCBlock={({ config, breakpoints, pauseForDebugger, samples, vectors, origin }) => {
          if (wb.draftOrigin) return setStatusMessage('草稿副本不能调试原生代码。');
          if (!cblockWizardComponent) return;
          if (vectors && !wb.trust.trustGranted) return setStatusMessage('请先授权当前工程，再调试多端口输入。');
          clearMeasurement();
          setActiveDock('');
          setWb(prev => applyDockLayoutChange(prev, { bottomOpen: true, centerTab: 'schematic' }));
          debugSource.current = { componentId: cblockWizardComponent.id, origin };
          bridgeRef.current?.debugRunCBlock({
            sourcePath: wb.sourcePath,
            document: doc,
            componentId: cblockWizardComponent.id,
            config,
            breakpoints,
            pauseForDebugger,
            frozenRevision: wb.history.modelRevision,
            vectors, samples,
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

      {!pcbActive && <footer className="status-bar">
        <span title={statusMessage}>{wb.activePlacementType ? `点击画布放置${componentLabel(wb.activePlacementType)} · Esc 取消` : statusMessage}</span>
        <span>{showScopeControls ? `视图 ${formatSIValue(viewStart, 's')} – ${formatSIValue(viewEnd, 's')}${lastStats ? ` · ${lastStats.rawSampleCount} 点` : ''}` :
          `${wb.selectedIds.length ? `已选 ${wb.selectedIds.length} · ` : ''}${displayDiagram.components?.length ?? 0} 个元件 · 修订 ${wb.history.modelRevision}`}
          {showScopeControls && envelopeMeta && ` · 共享缓冲 #${envelopeMeta.generation ?? 1}`}</span>
      </footer>}
    </div>
  );
};
