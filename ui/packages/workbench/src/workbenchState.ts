import {
  CommandHistory,
  computeModelDigest,
  createEmptyDocument,
  createRenameProbeCommand,
  createUpdateComponentPropsCommand,
  createUpdateOverridesCommand,
  ensureDocumentView,
  pushCommand,
  redo,
  undo,
  withUpdatedView,
  type CBlockSpec,
  type CanvasCommand,
  type ComponentDecl,
  type HistoryState,
  type PortDecl,
  type ProbeDecl,
  type SchematicDocument,
} from '@ddea/canvas';
import type {
  BatchCaseResult,
  BatchSummary,
  CBlockBuildResult,
  CBlockHeaderDiff,
  CompositeTreeSummary,
  DiagnosticItem,
  ExternalDiffPayload,
  InstancePlan,
  JobStatusPayload,
  JobStatusValue,
  L1PiParameters,
  L2ShortWindowResult,
  ModelDiffReport,
  PeerUnavailablePayload,
  ProbeItem,
  ProbeTreeNode,
  ProjectLoadedPayload,
  ProjectSavedPayload,
  ProjectTreeValidatedPayload,
  ShortWindowPreview,
  SweepCurveInput,
  SweepOverlayResult,
  TrustStatusPayload,
  TuningAnalyzeResult,
} from './bridge.js';

export type SurfaceMode = 'scope' | 'circuit' | 'control';
export type CenterTabId = 'schematic' | 'scope' | 'tuning' | 'l2' | 'sweep' | 'batch';
export type LeftDockTabId = 'project' | 'probes' | 'library';
export type RightDockTabId = 'inspector' | 'diagnostics';

export interface DockLayoutState {
  leftOpen: boolean;
  rightOpen: boolean;
  bottomOpen: boolean;
  leftWidthPx: number;
  rightWidthPx: number;
  bottomHeightPx: number;
  centerTab: CenterTabId;
  leftTab: LeftDockTabId;
  rightTab: RightDockTabId;
}

export interface TrustState {
  trustGranted: boolean;
  pinnedDigest: string | null;
  readOnlyReason: string | null;
}

export interface ActiveJobState {
  runId: string | null;
  status: JobStatusValue | 'idle';
  S: number;
  D: number;
  timeS: number;
  pausedAtCommit: number | null;
  frozenRevision: number | null;
  frozenDocument: SchematicDocument | null;
  isComplete: boolean;
  outDir: string | null;
  diagnostics: DiagnosticItem[];
}

export interface WorkbenchState {
  surfaceMode: SurfaceMode;
  projectLoaded: boolean;
  sourcePath: string | null;
  entryProjectId: string | null;
  history: HistoryState;
  savedRevision: number;
  savedDigest: string;
  knownDigests: Record<string, string>;
  treeSummary: CompositeTreeSummary | null;
  probeTree: ProbeTreeNode | null;
  normalizedPlan: InstancePlan | null;
  selectedProbeKeys: string[];
  highlightedProbeKey: string | null;
  selectedIds: string[];
  activePlacementType: string | null;
  highlightedNetId: string | null;
  projectDiagnostics: DiagnosticItem[];
  externalDiff: ExternalDiffPayload | null;
  externalDiffOpen: boolean;
  trust: TrustState;
  job: ActiveJobState;
  cblockWizardComponentId: string | null;
  cblockGeneratedHeader: string;
  cblockPendingDiff: CBlockHeaderDiff | null;
  cblockDiagnostics: DiagnosticItem[];
  peerFallback: PeerUnavailablePayload | null;
  peerNotice: string | null;
  tuningResult: TuningAnalyzeResult | null;
  // A4 state (view/session-only, never alters model digest)
  modelDiffReport: ModelDiffReport | null;
  doublePulseResult: L2ShortWindowResult | null;
  shortWindowSelection: { startTime: number; endTime: number } | null;
  shortWindowPreview: ShortWindowPreview | null;
  l2ShortWindowResult: L2ShortWindowResult | null;
  sweepCurves: SweepCurveInput[];
  sweepOverlayResult: SweepOverlayResult | null;
  sweepImportDiagnostics: DiagnosticItem[];
  batchSummary: BatchSummary | null;
  cblockBuildResult: CBlockBuildResult | null;
  reportExportStatus: { ok: boolean; format?: string; outputPath?: string; message: string } | null;
}

export const DEFAULT_DOCK_LAYOUT: DockLayoutState = {
  leftOpen: true,
  rightOpen: true,
  bottomOpen: false,
  leftWidthPx: 270,
  rightWidthPx: 320,
  bottomHeightPx: 190,
  centerTab: 'schematic',
  leftTab: 'project',
  rightTab: 'inspector',
};

export function createDemoCircuitDocument(): SchematicDocument {
  return ensureDocumentView({
    schemaVersion: '1.0',
    interfaceVersion: '1.0',
    projectId: 'buck-coupled',
    kind: 'circuit',
    clocks: [{ clockId: 'sample', period: 1e-5 }],
    ports: [
      {
        portId: 'duty',
        name: 'Duty',
        direction: 'input',
        kind: 'signal',
        dtype: 'double',
        width: 1,
        unit: '1',
        clockId: 'sample',
      },
      {
        portId: 'vout',
        name: 'Output Voltage',
        direction: 'output',
        kind: 'signal',
        dtype: 'double',
        width: 1,
        unit: 'V',
        clockId: 'sample',
        directInputs: [],
      },
    ],
    instances: [
      {
        instanceId: 'ctrl_pi',
        targetProjectId: 'buck-pi',
        relativePath: 'buck_pi.ddea',
        interfaceVersion: '1.0',
        fidelity: 'L1',
        overrides: { kp: 0.01, ki: 10.0 },
        ports: [
          {
            portId: 'vout',
            name: 'Measured Voltage',
            direction: 'input',
            kind: 'signal',
            dtype: 'double',
            width: 1,
            unit: 'V',
            clockId: 'sample',
          },
          {
            portId: 'duty',
            name: 'Duty Command',
            direction: 'output',
            kind: 'signal',
            dtype: 'double',
            width: 1,
            unit: '1',
            clockId: 'sample',
            directInputs: ['vout'],
          },
        ],
      },
    ],
    connections: [
      {
        id: 'c_vout',
        from: { instanceId: 'self', portId: 'vout' },
        to: { instanceId: 'ctrl_pi', portId: 'vout' },
      },
      {
        id: 'c_duty',
        from: { instanceId: 'ctrl_pi', portId: 'duty' },
        to: { instanceId: 'self', portId: 'duty' },
      },
    ],
    components: [
      { id: 'Vin', type: 'Voltage', p: 'in', n: '0', value: 24 },
      { id: 'Q1', type: 'Switch', p: 'in', n: 'sw', model: 'buck-model.json', drive: 'duty' },
      { id: 'D1', type: 'Diode', p: '0', n: 'sw', model: 'buck-model.json' },
      { id: 'L1', type: 'L', p: 'sw', n: 'out', value: 0.0001 },
      { id: 'C1', type: 'C', p: 'out', n: '0', value: 0.00022 },
      { id: 'load', type: 'R', p: 'out', n: '0', value: 12 },
      { id: 'GND', type: 'Ground', gnd: '0' },
    ],
    probes: [
      {
        probeId: 'p_vout',
        name: 'Output Voltage',
        unit: 'V',
        dtype: 'double',
        policy: 'commit',
        side: 'left',
      },
    ],
    experiment: {
      endTime: 0.02,
      switchFrequency: 100000,
      workload: { kind: 'buck-g1', mode: 'pi' },
    },
  });
}

export function createDemoControlDocument(): SchematicDocument {
  return ensureDocumentView({
    schemaVersion: '1.0',
    interfaceVersion: '1.0',
    projectId: 'buck-pi-control',
    kind: 'control',
    clocks: [
      { clockId: 'fast_pwm', period: 1e-5 },
      { clockId: 'outer_loop', period: 2e-4 },
    ],
    parameters: [
      { parameterId: 'kp', default: 0.01, min: 0, max: 1, unit: '1', visible: true },
      { parameterId: 'ki', default: 10, min: 0, max: 100, unit: '1', visible: true },
    ],
    ports: [
      {
        portId: 'vout',
        name: 'Vout',
        direction: 'input',
        kind: 'signal',
        dtype: 'double',
        width: 1,
        unit: 'V',
        clockId: 'fast_pwm',
      },
      {
        portId: 'duty',
        name: 'Duty',
        direction: 'output',
        kind: 'signal',
        dtype: 'double',
        width: 1,
        unit: '1',
        clockId: 'fast_pwm',
        directInputs: ['vout'],
      },
    ],
    components: [
      { id: 'PI1', type: 'PI', kp: 0.01, ki: 10, clockId: 'fast_pwm' },
      {
        id: 'PlantL0',
        type: 'BuckAveragePlant',
        vin: 24,
        l: 0.0001,
        c: 0.00022,
        rLoad: 12,
        duty: 0.5,
        switchingHz: 100000,
        clockId: 'fast_pwm',
      },
    ],
    connections: [
      {
        id: 'sig_fb',
        from: { instanceId: 'self', portId: 'vout' },
        to: { instanceId: 'PI1', portId: 'in' },
      },
      {
        id: 'sig_cmd',
        from: { instanceId: 'PI1', portId: 'out' },
        to: { instanceId: 'self', portId: 'duty' },
      },
    ],
    probes: [
      {
        probeId: 'p_duty',
        name: 'Duty',
        unit: '1',
        dtype: 'double',
        policy: 'commit',
        side: 'right',
      },
    ],
  });
}

export function buildFallbackProbeTree(doc: SchematicDocument): ProbeTreeNode {
  const rootProbes: ProbeItem[] = (doc.probes ?? []).map((p: ProbeDecl, idx: number) => ({
    slot: idx,
    probeId: p.probeId,
    key: p.probeId,
    name: p.name,
    unit: p.unit,
    dtype: p.dtype,
    policy: p.policy ?? 'commit',
    side: p.side ?? 'left',
    instancePath: '',
    ...(p.target !== undefined ? { target: p.target } : {}),
  }));

  return {
    nodeId: '',
    instancePath: '',
    projectId: doc.projectId,
    kind: doc.kind,
    probes: rootProbes,
    children: (doc.instances ?? []).map((inst) => ({
      nodeId: inst.instanceId,
      instancePath: inst.instanceId,
      projectId: inst.targetProjectId,
      kind: doc.kind === 'circuit' ? 'control' : 'circuit',
      probes: [],
      children: [],
    })),
  };
}

export function flattenProbeTreeItems(node: ProbeTreeNode | null): ProbeItem[] {
  if (!node) return [];
  const out = [...node.probes];
  for (const child of node.children) {
    out.push(...flattenProbeTreeItems(child));
  }
  return out;
}

export function resolveDockLayout(doc: SchematicDocument): DockLayoutState {
  const raw = doc.view?.dockLayout;
  if (!raw || typeof raw !== 'object') {
    return { ...DEFAULT_DOCK_LAYOUT };
  }
  const obj = raw as Partial<DockLayoutState>;
  return {
    leftOpen: typeof obj.leftOpen === 'boolean' ? obj.leftOpen : DEFAULT_DOCK_LAYOUT.leftOpen,
    rightOpen: typeof obj.rightOpen === 'boolean' ? obj.rightOpen : DEFAULT_DOCK_LAYOUT.rightOpen,
    bottomOpen:
      typeof obj.bottomOpen === 'boolean' ? obj.bottomOpen : DEFAULT_DOCK_LAYOUT.bottomOpen,
    leftWidthPx:
      typeof obj.leftWidthPx === 'number' && Number.isFinite(obj.leftWidthPx)
        ? Math.max(200, Math.min(480, obj.leftWidthPx))
        : DEFAULT_DOCK_LAYOUT.leftWidthPx,
    rightWidthPx:
      typeof obj.rightWidthPx === 'number' && Number.isFinite(obj.rightWidthPx)
        ? Math.max(240, Math.min(540, obj.rightWidthPx))
        : DEFAULT_DOCK_LAYOUT.rightWidthPx,
    bottomHeightPx:
      typeof obj.bottomHeightPx === 'number' && Number.isFinite(obj.bottomHeightPx)
        ? Math.max(120, Math.min(420, obj.bottomHeightPx))
        : DEFAULT_DOCK_LAYOUT.bottomHeightPx,
    centerTab:
      obj.centerTab === 'schematic' ||
      obj.centerTab === 'scope' ||
      obj.centerTab === 'tuning' ||
      obj.centerTab === 'l2' ||
      obj.centerTab === 'sweep' ||
      obj.centerTab === 'batch'
        ? obj.centerTab
        : DEFAULT_DOCK_LAYOUT.centerTab,
    leftTab:
      obj.leftTab === 'project' || obj.leftTab === 'probes' || obj.leftTab === 'library'
        ? obj.leftTab
        : DEFAULT_DOCK_LAYOUT.leftTab,
    rightTab:
      obj.rightTab === 'inspector' || obj.rightTab === 'diagnostics'
        ? obj.rightTab
        : DEFAULT_DOCK_LAYOUT.rightTab,
  };
}

export function createSetDockLayoutCommand(
  prevLayout: DockLayoutState,
  nextLayout: DockLayoutState,
): CanvasCommand {
  return {
    label: 'Update dock layout',
    category: 'view',
    mergeKey: 'dockLayout',
    apply: (doc) =>
      withUpdatedView(doc, (view) => ({
        ...view,
        dockLayout: { ...nextLayout },
      })),
    revert: (doc) =>
      withUpdatedView(doc, (view) => ({
        ...view,
        dockLayout: { ...prevLayout },
      })),
  };
}

export function createInitialWorkbenchState(
  initialSurfaceMode: SurfaceMode = 'scope',
  initialDoc?: SchematicDocument,
): WorkbenchState {
  const doc = ensureDocumentView(
    initialDoc ??
      createEmptyDocument(initialSurfaceMode === 'control' ? 'control' : 'circuit'),
  );
  const history = new CommandHistory(doc).getState();
  const digest = computeModelDigest(doc);
  return {
    surfaceMode: initialSurfaceMode,
    projectLoaded: Boolean(initialDoc),
    sourcePath: null,
    entryProjectId: null,
    history,
    savedRevision: history.modelRevision,
    savedDigest: digest,
    knownDigests: {},
    treeSummary: null,
    probeTree: buildFallbackProbeTree(doc),
    normalizedPlan: null,
    selectedProbeKeys: [],
    highlightedProbeKey: null,
    selectedIds: [],
    activePlacementType: null,
    highlightedNetId: null,
    projectDiagnostics: [],
    externalDiff: null,
    externalDiffOpen: false,
    trust: {
      trustGranted: false,
      pinnedDigest: null,
      readOnlyReason: 'Project opened in read-only inspection mode until explicitly trusted.',
    },
    job: {
      runId: null,
      status: 'idle',
      S: 0,
      D: 0,
      timeS: 0,
      pausedAtCommit: null,
      frozenRevision: null,
      frozenDocument: null,
      isComplete: false,
      outDir: null,
      diagnostics: [],
    },
    cblockWizardComponentId: null,
    cblockGeneratedHeader: '',
    cblockPendingDiff: null,
    cblockDiagnostics: [],
    peerFallback: null,
    peerNotice: null,
    tuningResult: null,
    modelDiffReport: null,
    doublePulseResult: null,
    shortWindowSelection: null,
    shortWindowPreview: null,
    l2ShortWindowResult: null,
    sweepCurves: [],
    sweepOverlayResult: null,
    sweepImportDiagnostics: [],
    batchSummary: null,
    cblockBuildResult: null,
    reportExportStatus: null,
  };
}

export function isWorkbenchDirty(state: WorkbenchState): boolean {
  return state.history.modelRevision !== state.savedRevision;
}

export function isJobActive(status: ActiveJobState['status']): boolean {
  return status === 'accepted' || status === 'running' || status === 'paused';
}

export function collectFidelityL2Diagnostics(doc: SchematicDocument): DiagnosticItem[] {
  const diags: DiagnosticItem[] = [];
  (doc.instances ?? []).forEach((inst, idx) => {
    if (inst.fidelity === 'L2') {
      diags.push({
        severity: 'error',
        code: 'fidelity.unavailable',
        pointer: `/instances/${idx}/fidelity`,
        message: `Instance "${inst.instanceId}" requests fidelity L2, which is unavailable (no implicit fallback).`,
      });
    }
  });
  (doc.pathOverrides ?? []).forEach((po, idx) => {
    if (po.fidelity === 'L2') {
      diags.push({
        severity: 'error',
        code: 'fidelity.unavailable',
        pointer: `/pathOverrides/${idx}/fidelity`,
        message: `Path override "${po.path}" requests fidelity L2, which is unavailable (no implicit fallback).`,
      });
    }
  });
  return diags;
}

export interface RunReadiness {
  allowed: boolean;
  reasons: string[];
}

export function getJobRunReadiness(state: WorkbenchState): RunReadiness {
  const reasons: string[] = [];
  if (isJobActive(state.job.status)) {
    reasons.push(`Simulation job is currently ${state.job.status}.`);
  }
  if (state.externalDiff?.breaking) {
    reasons.push(
      `Breaking external template change (${state.externalDiff.affectedConnections.length} affected connection(s)).`,
    );
  }
  const l2Diags = collectFidelityL2Diagnostics(state.history.present);
  if (l2Diags.length > 0) {
    reasons.push(l2Diags[0].message);
  }
  const blockingErr = state.projectDiagnostics.find(
    (d) => d.severity === 'error' || d.severity === 'fatal',
  );
  if (blockingErr) {
    reasons.push(`[${blockingErr.code ?? 'error'}] ${blockingErr.message}`);
  }
  return {
    allowed: reasons.length === 0,
    reasons,
  };
}

export function syncProbeTreeNamesFromDoc(
  tree: ProbeTreeNode | null,
  doc: SchematicDocument,
): ProbeTreeNode {
  if (!tree) return buildFallbackProbeTree(doc);
  const nameById = new Map<string, string>();
  for (const p of doc.probes ?? []) {
    nameById.set(p.probeId, p.name);
  }
  const updatedRootProbes: ProbeItem[] = tree.probes.map((item) => {
    const nextName = nameById.get(item.probeId);
    return nextName !== undefined ? { ...item, name: nextName } : item;
  });
  // Append any newly added root probes not yet in tree
  const existingIds = new Set(updatedRootProbes.map((p) => p.probeId));
  for (const p of doc.probes ?? []) {
    if (!existingIds.has(p.probeId)) {
      updatedRootProbes.push({
        slot: updatedRootProbes.length,
        probeId: p.probeId,
        key: p.probeId,
        name: p.name,
        unit: p.unit,
        dtype: p.dtype,
        policy: p.policy ?? 'commit',
        side: p.side ?? 'left',
        instancePath: '',
      });
    }
  }
  return {
    ...tree,
    probes: updatedRootProbes,
  };
}

export function applyProjectLoaded(
  state: WorkbenchState,
  payload: ProjectLoadedPayload,
): WorkbenchState {
  if (!payload.document) {
    return {
      ...state,
      // Keep the existing draft paired with its own save target when opening fails.
      projectDiagnostics: [...(payload.diagnostics ?? [])],
      trust: {
        trustGranted: false,
        pinnedDigest: null,
        readOnlyReason:
          payload.diagnostics?.[0]?.message ?? 'Project failed to load (read-only).',
      },
    };
  }

  // The alias selects an experiment; edits, save and freeze must all use its root.
  const rootPath = payload.tree?.redirectedFromEntry && payload.rootDocument ? payload.tree.rootPath : null;
  const doc = ensureDocumentView(rootPath && payload.rootDocument ? payload.rootDocument : payload.document);
  const history = new CommandHistory(doc).getState();
  const digest = computeModelDigest(doc);
  const probeTree = payload.probeTree ?? buildFallbackProbeTree(doc);
  const allKeys = flattenProbeTreeItems(probeTree).map((p) => p.key);
  const nextMode: SurfaceMode = payload.document.kind === 'control' ? 'control' : 'circuit';

  return {
    ...state,
    surfaceMode: nextMode,
    projectLoaded: true,
    sourcePath: rootPath || payload.sourcePath || null,
    entryProjectId: rootPath ? payload.document.projectId : null,
    tuningResult: null,
    history,
    savedRevision: history.modelRevision,
    savedDigest: digest,
    knownDigests: { ...(payload.knownDigests ?? {}) },
    treeSummary: payload.tree,
    probeTree,
    normalizedPlan: payload.normalizedPlan,
    selectedProbeKeys: allKeys,
    selectedIds: [],
    activePlacementType: null,
    highlightedNetId: null,
    projectDiagnostics: [...(payload.diagnostics ?? [])],
    externalDiff: null,
    externalDiffOpen: false,
    trust: {
      // Security invariant: never auto-trust unless host explicitly reports granted
      trustGranted: Boolean(payload.trustGranted),
      pinnedDigest: payload.trustGranted ? digest : null,
      readOnlyReason: payload.trustGranted
        ? null
        : payload.readOnly
          ? 'Read-only inspection mode (native trust not granted)'
          : 'Native trust not granted',
    },
    peerFallback: null,
    peerNotice: null,
    modelDiffReport: null,
    doublePulseResult: null,
    shortWindowPreview: null,
    l2ShortWindowResult: null,
    cblockBuildResult: null,
  };
}

export function applyProjectTreeValidated(
  state: WorkbenchState,
  payload: ProjectTreeValidatedPayload,
): WorkbenchState {
  return {
    ...state,
    treeSummary: payload.tree ?? state.treeSummary,
    probeTree: payload.probeTree ?? state.probeTree,
    normalizedPlan: payload.normalizedPlan ?? state.normalizedPlan,
    projectDiagnostics: [...(payload.diagnostics ?? [])],
  };
}

export function applyCanvasCommand(
  state: WorkbenchState,
  command: CanvasCommand,
): WorkbenchState {
  const res = pushCommand(state.history, command);
  const nextProbeTree = res.modelChanged
    ? syncProbeTreeNamesFromDoc(state.probeTree, res.state.present)
    : state.probeTree;

  // View-only edits NEVER invalidate trust or alter modelRevision
  const nextTrust: TrustState = res.modelChanged
    ? {
        trustGranted: false,
        pinnedDigest: null,
        readOnlyReason: 'Model edited since last native trust grant.',
      }
    : state.trust;

  return {
    ...state,
    history: res.state,
    probeTree: nextProbeTree,
    trust: nextTrust,
  };
}

export function undoWorkbench(state: WorkbenchState): WorkbenchState {
  const res = undo(state.history);
  if (!res.command) return state;
  return {
    ...state,
    history: res.state,
    probeTree: res.modelChanged
      ? syncProbeTreeNamesFromDoc(state.probeTree, res.state.present)
      : state.probeTree,
    trust: res.modelChanged
      ? {
          trustGranted: false,
          pinnedDigest: null,
          readOnlyReason: 'Model reverted via Undo; native trust invalidated.',
        }
      : state.trust,
  };
}

export function redoWorkbench(state: WorkbenchState): WorkbenchState {
  const res = redo(state.history);
  if (!res.command) return state;
  return {
    ...state,
    history: res.state,
    probeTree: res.modelChanged
      ? syncProbeTreeNamesFromDoc(state.probeTree, res.state.present)
      : state.probeTree,
    trust: res.modelChanged
      ? {
          trustGranted: false,
          pinnedDigest: null,
          readOnlyReason: 'Model reapplied via Redo; native trust invalidated.',
        }
      : state.trust,
  };
}

export function applyDockLayoutChange(
  state: WorkbenchState,
  patch: Partial<DockLayoutState>,
): WorkbenchState {
  const prevLayout = resolveDockLayout(state.history.present);
  const nextLayout: DockLayoutState = { ...prevLayout, ...patch };
  return applyCanvasCommand(state, createSetDockLayoutCommand(prevLayout, nextLayout));
}

export function renameProbeInWorkbench(
  state: WorkbenchState,
  probeId: string,
  nextName: string,
): WorkbenchState {
  const trimmed = nextName.trim();
  if (!trimmed) return state;
  // Persistent keys in selectedProbeKeys remain untouched!
  return applyCanvasCommand(state, createRenameProbeCommand(probeId, trimmed));
}

export function canApplyBuckTuning(state: WorkbenchState): boolean {
  const doc = state.history.present;
  const workload = doc.experiment?.workload as { kind?: string; mode?: string } | undefined;
  const controller = doc.instances?.[0];
  return (
    !isJobActive(state.job.status) && !state.externalDiff?.breaking &&
    state.projectDiagnostics.length === 0 && doc.kind === 'circuit' &&
    workload?.kind === 'buck-g1' && workload.mode === 'pi' &&
    doc.instances?.length === 1 && controller?.instanceId === 'ctrl_pi' &&
    controller.targetProjectId === 'buck-pi' && controller.fidelity === 'L1' &&
    // A higher-priority path override could silently mask the exported coefficients.
    !doc.pathOverrides?.some((item) => item.path === controller.instanceId)
  );
}

export function applyBuckTuning(state: WorkbenchState, pi: L1PiParameters): WorkbenchState {
  if (!canApplyBuckTuning(state) || ![pi.kp, pi.ki, pi.bias].every(Number.isFinite)) return state;
  const controller = state.history.present.instances![0];
  return applyCanvasCommand(state, createUpdateOverridesCommand(controller.instanceId, {
    ...controller.overrides, kp: pi.kp, ki: pi.ki, bias: pi.bias,
  }));
}

export function toggleProbeSelection(state: WorkbenchState, persistentKey: string): WorkbenchState {
  const exists = state.selectedProbeKeys.includes(persistentKey);
  return {
    ...state,
    selectedProbeKeys: exists
      ? state.selectedProbeKeys.filter((k) => k !== persistentKey)
      : [...state.selectedProbeKeys, persistentKey],
  };
}

export function applyProjectSaved(
  state: WorkbenchState,
  payload: ProjectSavedPayload,
): WorkbenchState {
  const nextKnown = { ...state.knownDigests };
  if (payload.sourcePath) {
    nextKnown[payload.sourcePath] = payload.digest;
  }
  // Crucial invariant: saving during running/paused updates savedRevision & savedDigest
  // without unfreezing or mutating state.job.frozenDocument or state.job.frozenRevision!
  return {
    ...state,
    sourcePath: payload.sourcePath || state.sourcePath,
    savedRevision: payload.viewOnly ? state.savedRevision : state.history.modelRevision,
    savedDigest: payload.digest || state.savedDigest,
    knownDigests: nextKnown,
  };
}

export function prepareJobRun(state: WorkbenchState): {
  state: WorkbenchState;
  frozenDocument: SchematicDocument;
  frozenRevision: number;
} {
  const frozenDocument = structuredClone(state.history.present);
  const frozenRevision = state.history.modelRevision;
  const nextState: WorkbenchState = {
    ...state,
    job: {
      runId: null,
      status: 'accepted',
      S: 0,
      D: 0,
      timeS: 0,
      pausedAtCommit: null,
      frozenRevision,
      frozenDocument,
      isComplete: false,
      outDir: null,
      diagnostics: [],
    },
  };
  return { state: nextState, frozenDocument, frozenRevision };
}

export function applyJobStatus(
  state: WorkbenchState,
  payload: JobStatusPayload,
): WorkbenchState {
  const diags = payload.diagnostics ?? [];
  const trustDenied = diags.some((d) => d.code === 'trust.denied');
  return {
    ...state,
    trust: trustDenied
      ? {
          trustGranted: false,
          pinnedDigest: null,
          readOnlyReason:
            diags.find((d) => d.code === 'trust.denied')?.message ??
            'Native trust verification failed.',
        }
      : state.trust,
    job: {
      ...state.job,
      runId: payload.runId,
      status: payload.status,
      S: payload.S,
      D: payload.D,
      timeS: payload.timeS,
      pausedAtCommit: payload.pausedAtCommit,
      // Keep the frozen revision & frozen document pinned to the active run
      frozenRevision:
        state.job.frozenRevision !== null ? state.job.frozenRevision : payload.frozenRevision,
      isComplete: payload.isComplete,
      outDir: payload.outDir,
      diagnostics: diags,
    },
  };
}

export function applyTrustStatus(
  state: WorkbenchState,
  payload: TrustStatusPayload,
): WorkbenchState {
  return {
    ...state,
    trust: {
      trustGranted: Boolean(payload.trustGranted),
      pinnedDigest: payload.pinnedDigest ?? null,
      readOnlyReason: payload.readOnlyReason ?? null,
    },
  };
}

export function applyExternalDiff(
  state: WorkbenchState,
  payload: ExternalDiffPayload,
): WorkbenchState {
  // Never discard or overwrite state.history (unsaved parent edits & pathOverrides remain in memory).
  return {
    ...state,
    externalDiff: payload,
    externalDiffOpen: payload.hasChanges,
  };
}

export function applyCBlockSpecConfirmation(
  state: WorkbenchState,
  componentId: string,
  spec: CBlockSpec,
  defaultClockId = 'sample',
): WorkbenchState {
  const comp: ComponentDecl | undefined = (state.history.present.components ?? []).find(
    (c) => c.id === componentId,
  );
  if (!comp) return state;

  const ports: PortDecl[] = [
    ...(spec.inputs ?? []).map((f) => ({
      portId: f.id,
      name: f.id,
      direction: 'input' as const,
      kind: 'signal' as const,
      dtype: f.dtype,
      width: f.width || 1,
      unit: f.unit ?? '1',
      clockId: f.clockId ?? defaultClockId,
    })),
    ...(spec.outputs ?? []).map((f) => ({
      portId: f.id,
      name: f.id,
      direction: 'output' as const,
      kind: 'signal' as const,
      dtype: f.dtype,
      width: f.width || 1,
      unit: f.unit ?? '1',
      clockId: f.clockId ?? defaultClockId,
      ...(f.directInputs ? { directInputs: f.directInputs } : {}),
    })),
  ];

  const next = applyCanvasCommand(
    state,
    createUpdateComponentPropsCommand(componentId, {
      cblock: spec,
      ports,
    }),
  );

  return {
    ...next,
    cblockWizardComponentId: null,
    cblockPendingDiff: null,
    cblockDiagnostics: [],
  };
}

export function applyPeerUnavailable(
  state: WorkbenchState,
  payload: PeerUnavailablePayload,
): WorkbenchState {
  return {
    ...state,
    peerFallback: payload,
    peerNotice: null,
  };
}

export function applyPeerOpened(
  state: WorkbenchState,
  targetPath: string,
  targetKind: 'circuit' | 'control',
): WorkbenchState {
  return {
    ...state,
    peerFallback: null,
    peerNotice: `Opened ${targetKind} peer editor for ${targetPath}`,
  };
}

export function sortBatchCasesByCaseId<T extends { caseId: string }>(cases: readonly T[]): T[] {
  return [...cases].sort((a, b) => (a.caseId < b.caseId ? -1 : a.caseId > b.caseId ? 1 : 0));
}

export function normalizeBatchSummary(summary: BatchSummary): BatchSummary {
  const sortedCases = sortBatchCasesByCaseId<BatchCaseResult>(summary.cases ?? []);
  const completedCount = sortedCases.filter((c) => c.status === 'completed').length;
  const failedCount = sortedCases.filter((c) => c.status === 'failed').length;
  const cancelledCount = sortedCases.filter((c) => c.status === 'cancelled').length;
  const notExecutedCount = sortedCases.filter((c) => c.status === 'not_executed').length;
  const totalCases = sortedCases.length;
  const allPassed =
    totalCases > 0 &&
    completedCount === totalCases &&
    failedCount === 0 &&
    cancelledCount === 0 &&
    notExecutedCount === 0;

  return {
    ...summary,
    totalCases,
    completedCount,
    failedCount,
    cancelledCount,
    notExecutedCount,
    allPassed,
    cases: sortedCases,
  };
}

export function upsertSweepCurve(
  curves: readonly SweepCurveInput[],
  nextCurve: SweepCurveInput,
): SweepCurveInput[] {
  const idx = curves.findIndex((c) => c.curveId === nextCurve.curveId);
  if (idx >= 0) {
    return curves.map((c, i) => (i === idx ? nextCurve : c));
  }
  return [...curves, nextCurve];
}

export function convertTuningResultToSweepCurve(
  result: TuningAnalyzeResult,
  curveKind: 'continuous' | 'discrete' = 'continuous',
  label?: string,
): SweepCurveInput | null {
  const curve = curveKind === 'discrete' ? result.discrete : result.continuous;
  if (!curve || curve.points.length === 0) return null;

  const op = result.buckOperatingPoint;
  return {
    curveId: `l0_${curveKind}`,
    label:
      label ??
      (curveKind === 'discrete'
        ? `L0 Analytical (${curve.method?.kind?.toUpperCase() ?? 'Discrete'})`
        : 'L0 Analytical (Continuous)'),
    sourceKind: 'L0_analytical',
    frequencyUnit: 'rad/s',
    phaseUnit: 'deg',
    loopSign: 1,
    operatingCondition: op
      ? {
          vinV: op.vin,
          voutV: op.voltageV,
          ioutA: op.currentA,
          loadOhm: op.rLoad,
          switchingHz: op.switchingHz,
          note: op.ccm ? 'CCM' : 'DCM',
        }
      : undefined,
    points: curve.points.map((pt) => ({
      freq: pt.omegaRadS,
      magDb: pt.gainDb,
      phase: pt.phaseDeg,
      valid: pt.valid,
      ...(pt.reason ? { invalidReason: pt.reason } : {}),
    })),
  };
}
