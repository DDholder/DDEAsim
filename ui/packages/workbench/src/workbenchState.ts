import {
  CommandHistory,
  canonicalJson,
  computeModelDigest,
  createEmptyDocument,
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
  HostTuningAnalyzeRequest,
  ControlInspection,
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
import { controllerId } from './controllerWiring.js';
import { tuningPreview, type TuningEdit } from './controlTuning.js';
import type { JointTarget } from './jointTuning.js';
import { isUnifiedControl } from './controlInspection.js';
import { resolveCircuitDocument } from './measurements.js';
import { newWiredCircuit } from './wiredCircuit.js';
import { isCircuitL1, isLegacyCircuit } from './circuitExperiment.js';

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
  // 仅用于工作台导航，不写入工程，也不沿用父工程的信任状态。
  parentProject?: WorkbenchState;
  draftOrigin?: WorkbenchState;
  surfaceMode: SurfaceMode;
  projectLoaded: boolean;
  sourcePath: string | null;
  /** 旧格式工程扩展为新拓扑后只能另存副本，不能覆盖原文件。 */
  requiresSaveAs?: boolean;
  entryProjectId: string | null;
  history: HistoryState;
  editConflict?: boolean;
  savedRevision: number;
  savedDigest: string;
  /** 已确认写入的布局。与模型修订号分开，撤销到已保存几何后可清除提示。 */
  savedLayout: SchematicDocument['view'];
  knownDigests: Record<string, string>;
  treeSummary: CompositeTreeSummary | null;
  probeTree: ProbeTreeNode | null;
  normalizedPlan: InstancePlan | null;
  selectedIds: string[];
  activePlacementType: string | null;
  highlightedNetId: string | null;
  projectDiagnostics: DiagnosticItem[];
  controlInspection?: ControlInspection;
  /** 只存放打开时读取的子工程接口，断线期间仍能重新接回，不写入工程。 */
  jointPorts?: unknown[];
  controlRequestId?: string;
  controlInspectionError?: string;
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
  tuningSession?: { request: HostTuningAnalyzeRequest; revision: number; digest: string; joint?: JointTarget };
  tuningStale?: boolean;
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
  rightOpen: false,
  bottomOpen: false,
  leftWidthPx: 238,
  rightWidthPx: 274,
  bottomHeightPx: 190,
  centerTab: 'schematic',
  leftTab: 'library',
  rightTab: 'inspector',
};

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
    label: '更新停靠区布局',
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
  const doc = ensureDocumentView(resolveCircuitDocument(
    initialDoc ??
      createEmptyDocument(initialSurfaceMode === 'control' ? 'control' : 'circuit'),
  ));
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
    savedLayout: doc.view,
    knownDigests: {},
    treeSummary: null,
    probeTree: buildFallbackProbeTree(doc),
    normalizedPlan: null,
    selectedIds: [],
    activePlacementType: null,
    highlightedNetId: null,
    projectDiagnostics: [],
    externalDiff: null,
    externalDiffOpen: false,
    trust: {
      trustGranted: false,
      pinnedDigest: null,
      readOnlyReason: '工程默认以只读检视模式打开，需显式授予原生信任。',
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

export function isModelDirty(state: WorkbenchState): boolean {
  return state.history.modelRevision !== state.savedRevision;
}

/** 视口、缩放和面板开关不属于工程布线。只比较已提交的布局，不接触预览。 */
export function isLayoutDirty(state: WorkbenchState): boolean {
  const saved = state.savedLayout, current = state.history.present.view;
  if (current === saved) return false;
  for (const key of ['components', 'instances', 'ports', 'wires', 'netRoutes', 'routeGraphs'] as const) {
    const a = saved?.[key], b = current?.[key];
    if (a === b) continue;
    // 视口命令会浅拷贝位置和折点字典，无需重新序列化整张图。
    const before = Object.keys(a ?? {});
    if (before.length !== Object.keys(b ?? {}).length) return true;
    if (before.some(id => a?.[id] !== b?.[id] && canonicalJson(a?.[id]) !== canonicalJson(b?.[id]))) return true;
  }
  return false;
}

export function isWorkbenchDirty(state: WorkbenchState): boolean {
  return isModelDirty(state) || isLayoutDirty(state);
}

export function createBlankWorkspace(kind: 'control' | 'circuit'): WorkbenchState {
  const doc = kind === 'control' ? createEmptyDocument('control') : newWiredCircuit(createEmptyDocument('circuit'));
  const state = createInitialWorkbenchState(kind, doc);
  return { ...state, projectLoaded: false };
}

export type Navigation = 'child' | 'back' | 'open';

export function navigateProject(state: WorkbenchState, payload: ProjectLoadedPayload, action: Navigation): WorkbenchState {
  if (!payload.document) return state;
  const parent = action === 'back' ? state.parentProject : undefined;
  const next = applyProjectLoaded(createInitialWorkbenchState(), payload);
  if (action === 'child') return { ...next, parentProject: state };
  if (!parent) return next;
  next.parentProject = parent.parentProject;
  // 重新读取并校验父工程；不得让历史快照覆盖外部修订或恢复过期的原生信任。
  if (!isWorkbenchDirty(parent) && parent.sourcePath === next.sourcePath &&
      computeModelDigest(parent.history.present) === next.savedDigest &&
      !isLayoutDirty({ ...next, history: parent.history })) {
    next.history = parent.history;
    next.savedRevision = parent.savedRevision;
    next.selectedIds = parent.selectedIds;
    if (parent.treeSummary?.contentDigest === next.treeSummary?.contentDigest) next.job = parent.job;
  }
  return next;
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
        message: `实例 "${inst.instanceId}" 不支持 L2 闭环（不执行隐式回退）。请恢复 L1，在「仿真设置」中选择 L2 器件瞬态。`,
      });
    }
  });
  (doc.pathOverrides ?? []).forEach((po, idx) => {
    if (po.fidelity === 'L2') {
      diags.push({
        severity: 'error',
        code: 'fidelity.unavailable',
        pointer: `/pathOverrides/${idx}/fidelity`,
        message: `路径覆盖 "${po.path}" 不支持 L2 闭环（不执行隐式回退）。请恢复 L1，在「仿真设置」中选择 L2 器件瞬态。`,
      });
    }
  });
  return diags;
}

export interface RunReadiness {
  allowed: boolean;
  reasons: string[];
}

const draftJobReason = '独立草稿副本不能直接提交作业，请先另存正式工程并重新打开。';

export function getJobRunReadiness(state: WorkbenchState): RunReadiness {
  const reasons: string[] = [];
  if (state.draftOrigin) reasons.push(draftJobReason);
  if (isJobActive(state.job.status)) {
    const statusLabel =
      state.job.status === 'accepted'
        ? '已受理'
        : state.job.status === 'running'
          ? '运行中'
          : state.job.status === 'paused'
            ? '已暂停'
            : state.job.status;
    reasons.push(`仿真作业当前处于${statusLabel}状态。`);
  }
  if (state.externalDiff?.breaking) {
    reasons.push(
      `外部模板存在破坏性端口变更（影响 ${state.externalDiff.affectedConnections.length} 条连接）。`,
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

export const clearControlInspection = {
  controlInspection: undefined, controlRequestId: undefined, controlInspectionError: undefined,
};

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
          payload.diagnostics?.[0]?.message ?? '工程加载失败（只读）。',
      },
    };
  }

  // The alias selects an experiment; edits, save and freeze must all use its root.
  const rootPath = payload.tree?.redirectedFromEntry && payload.rootDocument ? payload.tree.rootPath : null;
  const source = rootPath && payload.rootDocument ? payload.rootDocument : payload.document;
  const doc = ensureDocumentView(resolveCircuitDocument(source));
  const trusted = !isLegacyCircuit(source) && computeModelDigest(doc) === computeModelDigest(source) &&
    Boolean(payload.trustGranted);
  const history = new CommandHistory(doc).getState();
  const digest = computeModelDigest(doc);
  const probeTree = payload.probeTree ?? buildFallbackProbeTree(doc);
  const nextMode: SurfaceMode = payload.document.kind === 'control' ? 'control' : 'circuit';

  return {
    ...state,
    parentProject: undefined,
    draftOrigin: undefined,
    surfaceMode: nextMode,
    projectLoaded: true,
    sourcePath: rootPath || payload.sourcePath || null,
    requiresSaveAs: isLegacyCircuit(source) || (source.kind === 'control' && !isUnifiedControl(source)),
    entryProjectId: rootPath ? payload.document.projectId : null,
    tuningSession: undefined,
    tuningStale: false,
    tuningResult: null,
    history,
    savedRevision: history.modelRevision,
    savedDigest: digest,
    savedLayout: doc.view,
    knownDigests: { ...(payload.knownDigests ?? {}) },
    treeSummary: payload.tree,
    probeTree,
    normalizedPlan: payload.normalizedPlan,
    selectedIds: [],
    activePlacementType: null,
    highlightedNetId: null,
    projectDiagnostics: [...(payload.diagnostics ?? [])],
    ...clearControlInspection,
    controlInspection: payload.controlInspection,
    jointPorts: payload.controlInspection?.plan?.ports,
    externalDiff: null,
    externalDiffOpen: false,
    trust: {
      // Security invariant: never auto-trust unless host explicitly reports granted
      trustGranted: trusted,
      pinnedDigest: trusted ? digest : null,
      readOnlyReason: trusted
        ? null
        : payload.readOnly
          ? '只读检视模式（未授予原生信任）'
          : '未授予原生信任',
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
  // 控制预检只读取送检副本。不能将其运行计划、探针、信任或诊断写入活动工程树。
  if (payload.requestId !== undefined) {
    if (!state.controlRequestId || payload.requestId !== state.controlRequestId) return state;
    return {
      ...state, ...clearControlInspection, controlInspection: payload.controlInspection,
      controlInspectionError: payload.controlInspection ? undefined :
        payload.diagnostics?.[0]?.message ?? '宿主未返回控制预检结果，请重新检查。',
    };
  }
  // 副本没有宿主工程。原件发出的校验不能把旧路径、探针或运行计划带入副本。
  if (state.draftOrigin) return state;
  return {
    ...(payload.tree && payload.tree.contentDigest !== state.treeSummary?.contentDigest ? invalidateTuning(state) : state),
    treeSummary: payload.tree ?? state.treeSummary,
    probeTree: payload.probeTree ?? state.probeTree,
    normalizedPlan: payload.normalizedPlan ?? state.normalizedPlan,
    controlInspection: state.controlRequestId ? state.controlInspection : payload.controlInspection,
    projectDiagnostics: [...(payload.diagnostics ?? [])],
  };
}

export function beginTuning(state: WorkbenchState, request: HostTuningAnalyzeRequest, joint?: JointTarget): WorkbenchState {
  return {
    ...state, tuningResult: null, tuningStale: false,
    tuningSession: { request, revision: state.history.modelRevision, digest: computeModelDigest(state.history.present), joint },
  };
}

function currentTuning(state: WorkbenchState) {
  const session = state.tuningSession;
  return session && session.revision === state.history.modelRevision && session.digest === computeModelDigest(state.history.present);
}

export function receiveTuning(state: WorkbenchState, result: TuningAnalyzeResult): WorkbenchState {
  const request = state.tuningSession?.request;
  if (!request || result.requestId !== request.requestId || state.tuningResult || !currentTuning(state)) return state;
  if (request.format && result.ok && (!result.responses || canonicalJson(result.loopSelection) !== canonicalJson(request.loopSelection))) {
    return invalidateTuning(state);
  }
  return { ...state, tuningResult: result };
}

function invalidateTuning(state: WorkbenchState): WorkbenchState {
  if (!state.tuningSession && !state.tuningResult) return state;
  return { ...state, tuningSession: undefined, tuningResult: null, tuningStale: true };
}

export function applyTuningEdit(state: WorkbenchState, edit: TuningEdit, verified?: JointTarget): WorkbenchState {
  if (!state.tuningSession || !state.tuningResult || !currentTuning(state) || isJobActive(state.job.status) ||
      state.externalDiff?.breaking || state.editConflict || state.batchSummary?.running) return state;
  const { request, joint } = state.tuningSession;
  const { edit: expected } = tuningPreview(state.history.present, request, state.tuningResult, state.tuningSession.digest, joint);
  if (!expected || canonicalJson(expected) !== canonicalJson(edit)) return state;
  if (edit.kind === 'joint') {
    if (!joint || !verified || canonicalJson(verified) !== canonicalJson(joint) || state.projectDiagnostics.length ||
        state.externalDiff?.hasChanges || state.draftOrigin) return state;
    const instance = state.history.present.instances?.find(item => item.instanceId === edit.target);
    if (!instance || instance.fidelity !== 'L1' || state.history.present.pathOverrides?.some(item => item.path === edit.target)) return state;
    const command = createUpdateOverridesCommand(instance.instanceId, { ...instance.overrides, ...edit.patch });
    return applyCanvasCommand(state, { ...command, label: `整定联合实例 ${edit.target}`, id: 'tuning.apply' });
  }
  if (edit.kind === 'instance') {
    if (!canApplyPiTuning(state) || controllerId(state.history.present) !== edit.target) return state;
    const { kp, ki, bias } = edit.patch;
    return applyPiTuning(state, { kp, ki, bias });
  }
  return applyCanvasCommand(state, { ...createUpdateComponentPropsCommand(edit.target, edit.patch),
    label: `整定控制器 ${edit.target}`, id: 'tuning.apply' });
}

export function applyCanvasCommand(
  state: WorkbenchState,
  command: CanvasCommand,
): WorkbenchState {
  // 同一次接线和它所需的实验格式共用历史快照，撤销与重做不会留下过期的运行目标。
  const res = pushCommand(state.history, command.category === 'view' ? command : {
    ...command, apply: doc => resolveCircuitDocument(command.apply(doc), doc),
  });
  if (!res.command) return state;
  const nextProbeTree = res.modelChanged
    ? syncProbeTreeNamesFromDoc(state.probeTree, res.state.present)
    : state.probeTree;

  // View-only edits NEVER invalidate trust or alter modelRevision
  const nextTrust: TrustState = res.modelChanged
    ? {
        trustGranted: false,
        pinnedDigest: null,
        readOnlyReason: '上次授予原生信任后模型已修改。',
      }
    : state.trust;

  return {
    ...(res.modelChanged ? invalidateTuning(state) : state),
    history: res.state,
    ...(res.modelChanged && clearControlInspection),
    probeTree: nextProbeTree,
    trust: nextTrust,
  };
}

/** 恢复只替换编辑内容。保存位置和外部依赖信息来自当前工作台，作业结果与授权不继承。 */
export function applyDraftRestore(state: WorkbenchState, document: SchematicDocument): WorkbenchState {
  const previous = state.history.present;
  const edited = applyCanvasCommand(state, {
    category: 'model', label: '恢复独立草稿', apply: () => document, revert: () => previous,
  });
  const clean = createInitialWorkbenchState(state.surfaceMode, document);
  return {
    ...clean, history: edited.history,
    trust: { ...clean.trust, readOnlyReason: '恢复草稿后需重新校验工程并授予原生信任。' },
    parentProject: state.parentProject, draftOrigin: state.draftOrigin, projectLoaded: state.projectLoaded, sourcePath: state.sourcePath,
    requiresSaveAs: state.requiresSaveAs,
    entryProjectId: state.entryProjectId, savedRevision: state.savedRevision, savedDigest: state.savedDigest,
    savedLayout: state.savedLayout,
    knownDigests: state.knownDigests, treeSummary: state.treeSummary,
    projectDiagnostics: state.projectDiagnostics, externalDiff: state.externalDiff, externalDiffOpen: state.externalDiffOpen,
  };
}

/** 冲突副本不能继承原件的保存目标、运行记录或授权。返回原件也不恢复旧授权。 */
export function openDraftCopy(original: WorkbenchState, candidate: SchematicDocument): WorkbenchState {
  const copy = createInitialWorkbenchState(candidate.kind, candidate);
  return {
    ...copy, projectLoaded: false, savedRevision: -1,
    trust: { ...copy.trust, readOnlyReason: '独立草稿副本不继承原生信任。' },
    draftOrigin: { ...original, trust: { ...copy.trust, readOnlyReason: '打开草稿后需重新授予原生信任。' } },
  };
}

export function undoWorkbench(state: WorkbenchState): WorkbenchState {
  const res = undo(state.history);
  if (!res.command) return state;
  return {
    ...(res.modelChanged ? invalidateTuning(state) : state),
    history: res.state,
    ...(res.modelChanged && clearControlInspection),
    probeTree: res.modelChanged
      ? syncProbeTreeNamesFromDoc(state.probeTree, res.state.present)
      : state.probeTree,
    trust: res.modelChanged
      ? {
          trustGranted: false,
          pinnedDigest: null,
          readOnlyReason: '已通过撤销恢复模型，原生信任已失效。',
        }
      : state.trust,
  };
}

export function redoWorkbench(state: WorkbenchState): WorkbenchState {
  const res = redo(state.history);
  if (!res.command) return state;
  return {
    ...(res.modelChanged ? invalidateTuning(state) : state),
    history: res.state,
    ...(res.modelChanged && clearControlInspection),
    probeTree: res.modelChanged
      ? syncProbeTreeNamesFromDoc(state.probeTree, res.state.present)
      : state.probeTree,
    trust: res.modelChanged
      ? {
          trustGranted: false,
          pinnedDigest: null,
          readOnlyReason: '已通过重做重新应用模型，原生信任已失效。',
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

export function canApplyPiTuning(state: WorkbenchState): boolean {
  const doc = state.history.present;
  const workload = doc.experiment?.workload as { kind?: string; mode?: string } | undefined;
  const controller = doc.instances?.[0];
  return (
    !isJobActive(state.job.status) && !state.externalDiff?.breaking &&
    state.projectDiagnostics.length === 0 && doc.kind === 'circuit' &&
    isCircuitL1(doc) && workload?.mode === 'pi' && doc.experiment?.fixedDuty === undefined &&
    doc.experiment?.dutySource === undefined &&
    doc.instances?.length === 1 && controller?.fidelity === 'L1' &&
    !['kd', 'filterRadS', 'nFilter'].some(key => controller.overrides?.[key] !== undefined ||
      state.normalizedPlan?.instances.find(instance => instance.path === controller.instanceId)?.effective.parameters[key] !== undefined) &&
    controllerId(doc) === controller.instanceId &&
    // 优先级更高的路径覆盖会遮蔽本次整定的参数。
    !doc.pathOverrides?.some((item) => item.path === controller.instanceId)
  );
}

export function applyPiTuning(state: WorkbenchState, pi: L1PiParameters): WorkbenchState {
  if (!canApplyPiTuning(state) || ![pi.kp, pi.ki, pi.bias].every(Number.isFinite)) return state;
  const controller = state.history.present.instances![0];
  return applyCanvasCommand(state, { ...createUpdateOverridesCommand(controller.instanceId, {
    ...controller.overrides, kp: pi.kp, ki: pi.ki, bias: pi.bias,
  }), label: `整定 L1 实例 ${controller.instanceId}`, id: 'tuning.apply' });
}

export function applyProjectSaved(
  state: WorkbenchState,
  payload: ProjectSavedPayload,
  submitted: Pick<HistoryState, 'present' | 'modelRevision'> = state.history,
): WorkbenchState {
  // 迟到的原件回执和浏览器下载文件名都不能成为副本的原生保存路径。
  if (state.draftOrigin) return state;
  const nextKnown = { ...state.knownDigests };
  if (payload.sourcePath) {
    nextKnown[payload.sourcePath] = payload.digest;
  }
  // Crucial invariant: saving during running/paused updates savedRevision & savedDigest
  // without unfreezing or mutating state.job.frozenDocument or state.job.frozenRevision!
  return {
    ...state,
    sourcePath: payload.sourcePath || state.sourcePath,
    savedRevision: payload.viewOnly ? state.savedRevision : submitted.modelRevision,
    savedLayout: submitted.present.view,
    savedDigest: payload.digest || state.savedDigest,
    knownDigests: nextKnown,
  };
}

export function prepareJobRun(state: WorkbenchState): {
  state: WorkbenchState;
  frozenDocument: SchematicDocument;
  frozenRevision: number;
} {
  if (state.draftOrigin) throw new Error(draftJobReason);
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
  if (state.draftOrigin) return state;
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
            '原生信任校验失败。',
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
  if (state.draftOrigin || (state.requiresSaveAs &&
    (isCircuitL1(state.history.present) || isUnifiedControl(state.history.present)))) return state;
  return {
    ...state,
    trust: {
      trustGranted: Boolean(payload.trustGranted),
      pinnedDigest: payload.trustGranted ? payload.pinnedDigest ?? null : null,
      readOnlyReason: payload.readOnlyReason ?? null,
    },
  };
}

export function applyExternalDiff(
  state: WorkbenchState,
  payload: ExternalDiffPayload,
): WorkbenchState {
  // 宿主监视的仍是原工程。返回时展示它的外部变化，避免副本拿原工程路径发起迁移。
  if (state.draftOrigin) return { ...state, draftOrigin: applyExternalDiff(state.draftOrigin, payload) };
  // Never discard or overwrite state.history (unsaved parent edits & pathOverrides remain in memory).
  return {
    ...(payload.hasChanges ? invalidateTuning(state) : state),
    externalDiff: payload,
    ...(payload.hasChanges && clearControlInspection),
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
  const kindLabel = targetKind === 'control' ? '控制' : '电路';
  return {
    ...state,
    peerFallback: null,
    peerNotice: `已定位${kindLabel}子工程：${targetPath}`,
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
        ? `L0 解析（${curve.method?.kind?.toUpperCase() ?? '离散域'}）`
        : 'L0 解析（连续域）'),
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
