import {
  computeWindowMetrics,
  parseEnvelopeBuffer,
  type AnalyticalReference,
  type AppMode,
  type DiscreteEventRecord,
  type EnvelopeDataset,
  type SampleSide,
  type ScopeRenderStats,
  type SignalKind,
  type SignalQuantity,
  type SignalSeries,
  type Timescale,
  type WaveformDataset,
  type WaveformSample,
} from '@ddea/scope';
import type { CBlockSpec, PortDtype, SchematicDocument } from '@ddea/canvas';
import { getBuiltinFixture, type BuiltinFixtureId } from './fixtures.js';
import { powerChannel } from './powerAnalysis.js';
import { isSmallSignalResult, type SmallSignalConfig, type SmallSignalResult } from './smallSignal.js';

export const PROTOCOL_VERSION = '1.0' as const;

export interface IpcEnvelope<T = unknown> {
  protocolVersion: typeof PROTOCOL_VERSION;
  id: string;
  type: string;
  payload: T;
}

export interface ControlInspection {
  ok: boolean;
  source?: string;
  capabilityVersion?: string;
  mode: 'draft' | 'file' | 'history';
  plan?: {
    version: string;
    digest: string;
    electricalDigest?: string;
    instances?: unknown[];
    ports?: unknown[];
    blocks: unknown[];
    tasks: unknown[];
    routes: unknown[];
    sources: unknown[];
  };
  diagnostics: {
    code: string;
    pointer: string;
    message: string;
    source: string;
    path: string[];
    portId?: string;
    componentId?: string;
    suggestion: string;
  }[];
  migration: { readOnly: true; changes: string[] };
  requiresTrust: boolean;
}

export interface DiagnosticItem {
  severity?: string;
  code?: string;
  componentId?: string;
  instancePath?: string;
  pointer?: string;
  sourceLocation?: string;
  time?: number;
  residual?: number;
  components?: unknown;
  suggestion?: string;
  signalId?: string;
  signal_id?: string;
  line?: number;
  message: string;
}

export interface HostFixtureErrorPayload {
  source?: string;
  diagnostics?: DiagnosticItem[];
  message?: string;
}

export interface HostExportCompletedPayload {
  format: 'json' | 'csv';
  outputPath?: string;
  sampleCount?: number;
  verifiedPrefixD?: number;
  isComplete?: boolean;
  message?: string;
}

export interface HostExportErrorPayload {
  code?: string;
  message: string;
  diagnostics?: DiagnosticItem[];
}

export interface ThdResultData {
  fundamentalHz: number;
  steadyStartTime: number;
  windowStart: number;
  windowEnd: number;
  cycleCount: number;
  minHarmonic: number;
  maxHarmonic: number;
  resampleRateHz: number;
  resampleCount: number;
  antialiasStrategy: string;
  dcOffset: number;
  fundamentalRms: number;
  fundamentalAmplitude: number;
  thdRatio: number;
  thdPercent: number;
  harmonicRms: Record<string, number>;
}

export interface EnergyBreakdownData {
  windowStart: number;
  windowEnd: number;
  inputEnergyJ: number;
  outputEnergyJ: number;
  explicitLossEnergyJ: number;
  storedEnergyStartJ: number;
  storedEnergyEndJ: number;
  deltaStoredEnergyJ: number;
  balanceResidualJ: number;
  efficiency: number;
}

export interface StudyRecord {
  kind: 'pfc' | 'llc';
  caseId: string;
  summary: Record<string, unknown>;
  framesSha256?: string;
  snapshotSha256?: string;
}

export type StudyIdentity = Omit<StudyRecord, 'summary'> & { runId: string };

export interface RunLoadedMetadata {
  runId: string;
  study?: StudyRecord;
  engine?: string;
  format: string;
  sourcePath: string;
  status: string;
  terminationReason?: string;
  isComplete: boolean;
  inferredCrash?: boolean;
  simulated?: boolean;
  hasWaveforms?: boolean;
  verifiedPrefixD: number;
  lastCommitS: number | null;
  hasGap: boolean;
  firstGapBlockSeq?: number;
  hasPartialTail?: boolean;
  diagnosticsPath?: string;
  diagnostics: DiagnosticItem[];
  envelopeMode: 'shared_buffer' | 'inline';
  timeBounds?: { minTime: number; maxTime: number };
  metrics?: {
    signals?: Record<string, { sampleCount?: number; mean: number; rms: number; min: number; max: number }>;
    thd?: Record<string, ThdResultData> | ThdResultData;
    energy?: EnergyBreakdownData;
    energyBreakdown?: EnergyBreakdownData;
    [key: string]: unknown;
  };
}

export interface ShmStatusPayload {
  connected: boolean;
  mappingName: string;
  status: string;
  isComplete: boolean;
  verifiedPrefixD: number;
  lastCommitS: number;
  hasGap: boolean;
  firstGapBlockSeq?: number;
  hasPartialTail?: boolean;
  previewSkippedFrames: number;
  backpressureActive?: boolean;
  tailFlushed?: boolean;
  timeBounds?: { minTime: number; maxTime: number };
  diagnostics?: DiagnosticItem[];
}

export interface ScopeEnvelopeBufferMeta {
  scopeId?: string;
  requestSeq?: number;
  protocolVersion?: string;
  type?: string;
  bufferName?: string;
  generation?: number;
  byteLength?: number;
  runId?: string;
  status?: string;
  isComplete?: boolean;
  verifiedPrefixD?: number;
  lastCommitS?: number | null;
  hasGap?: boolean;
  previewSkippedFrames?: number;
}

export interface ScopeRenderedReport extends ScopeRenderStats {
  incompleteBannerRendered?: boolean;
  incompleteBannerText?: string;
  verifiedPrefixD?: number;
  isComplete?: boolean;
  diagnosticCount?: number;
}

// ---------- A3 Rust-Aligned IPC Types (M1 / M2 / §3.5) ----------

export interface ProbeItem {
  slot: number;
  probeId: string;
  key: string;
  name: string;
  unit: string;
  dtype: string;
  policy: string;
  side: string;
  instancePath: string;
  target?: unknown;
}

export interface ProbeTreeNode {
  nodeId: string;
  instancePath: string;
  projectId: string;
  kind: string;
  probes: ProbeItem[];
  children: ProbeTreeNode[];
}

export interface ClockPlan {
  clockId: string;
  period: number;
}

export interface EffectiveInstanceParams {
  parameters: Record<string, number>;
  fidelity: string;
}

export interface ResolvedInstance {
  slot: number;
  path: string;
  source: string;
  projectId: string;
  kind: string;
  effective: EffectiveInstanceParams;
  ports: string[];
  probes: ProbeItem[];
}

export interface PlanEndpoint {
  instance: number;
  port: number;
}

export interface PlanConnection {
  owner: number;
  from: PlanEndpoint;
  to: PlanEndpoint;
}

export interface InstancePlan {
  instances: ResolvedInstance[];
  connections: PlanConnection[];
  clocks: ClockPlan[];
  probeTree: ProbeTreeNode;
  contentDigest: string;
}

export interface CompositeTreeSummary {
  rootPath: string;
  entryPath: string;
  redirectedFromEntry: boolean;
  nodes: Record<string, string>;
  instances: ResolvedInstance[];
  clocks: ClockPlan[];
  contentDigest: string;
}

export interface ProjectLoadedPayload {
  controlInspection?: ControlInspection;
  sourcePath: string;
  document: SchematicDocument | null;
  rootDocument?: SchematicDocument | null;
  tree: CompositeTreeSummary | null;
  probeTree: ProbeTreeNode | null;
  normalizedPlan: InstancePlan | null;
  trustGranted: boolean;
  readOnly: boolean;
  knownDigests: Record<string, string>;
  diagnostics: DiagnosticItem[];
}

export interface ProjectSavedPayload {
  sourcePath: string;
  digest: string;
  viewOnly: boolean;
  savedRevision: number;
}

export interface ProjectTreeValidatedPayload {
  requestId?: string;
  controlInspection?: ControlInspection;
  valid: boolean;
  tree: CompositeTreeSummary | null;
  probeTree: ProbeTreeNode | null;
  normalizedPlan: InstancePlan | null;
  diagnostics: DiagnosticItem[];
}

export interface AffectedConnection {
  ownerPath: string;
  index: number;
  fromInstance: string;
  fromPort: string;
  toInstance: string;
  toPort: string;
  reason: string;
}

export interface ExternalDiffItem {
  source: string;
  projectId: string;
  kind: string;
  changeType: string;
  breaking: boolean;
  code: string;
  message: string;
  migratable: boolean;
  affectedConnections: AffectedConnection[];
}

export interface ExternalDiffPayload {
  hasChanges: boolean;
  breaking: boolean;
  items: ExternalDiffItem[];
  affectedConnections: AffectedConnection[];
}

export interface CBlockField {
  id: string;
  dtype: PortDtype;
  width: number;
}

export interface CBlockHeaderSpec {
  blockName: string;
  params: CBlockField[];
  inputs: CBlockField[];
  outputs: CBlockField[];
  state: CBlockField[];
}

export type CBlockValue = number | boolean | (number | boolean)[];
export interface CBlockVectorInstance {
  path: string[];
  trigger: 'edge' | 'periodic';
  periodTicks?: number;
  side: 'left' | 'right';
  params?: Record<string, CBlockValue>;
  bindings?: { inputs: Record<string, string | string[]>; outputs: Record<string, string> };
}
export interface CBlockInputRow {
  path: string[];
  tick: number;
  sequence: number;
  inputs: Record<string, CBlockValue>;
  reset?: boolean;
  side?: 'left' | 'right';
  dtTicks?: number;
}
export type CBlockVectors = { format: 'ddea.cblock-input/1'; instances: CBlockVectorInstance[] } & (
  { rows: CBlockInputRow[]; circuit?: never } | { circuit: { relativePath: string }; rows?: never }
);

export interface CBlockDiffEntry {
  section: string;
  id: string;
  dtype: string;
  width: number;
}

export interface CBlockTypeChange {
  section: string;
  id: string;
  oldDtype: string;
  newDtype: string;
  oldWidth: number;
  newWidth: number;
}

export interface CBlockWidthChange {
  section: string;
  id: string;
  dtype: string;
  oldWidth: number;
  newWidth: number;
}

export interface CBlockHeaderDiff {
  parsedSpec: CBlockHeaderSpec;
  added: CBlockDiffEntry[];
  removed: CBlockDiffEntry[];
  typeChanged: CBlockTypeChange[];
  widthChanged: CBlockWidthChange[];
  unchanged: CBlockDiffEntry[];
}

export interface CBlockHeaderGeneratedPayload {
  headerText: string;
  diagnostics?: DiagnosticItem[];
}

export interface CBlockHeaderDiffPayload {
  diff: CBlockHeaderDiff | null;
  diagnostics: DiagnosticItem[];
}

export type HostPlantModelSpec =
  | { kind: 'firstOrder'; gain: number; tau: number }
  | {
      kind: 'buckAverage';
      vin: number;
      l: number;
      c: number;
      rLoad: number;
      switchingHz: number;
      duty: number;
    }
  | { kind: 'transferFn'; numerator: number[]; denominator: number[] }
  | { kind: 'pi'; kp: number; ki: number }
  | { kind: 'pid'; kp: number; ki: number; kd: number; filterRadS: number }
  | { kind: 'stateSpace'; a: number[][]; b: number[]; c: number[]; d: number };

export type HostDiscretizationMethod =
  | { kind: 'zoh' }
  | { kind: 'tustin'; prewarpRadS?: number | null };

export type HostTimingTerm =
  | { kind: 'none' }
  | { kind: 'equivalent'; seconds: number }
  | { kind: 'inL1'; seconds: number };

export interface HostTimingConfig {
  hold?: HostTimingTerm;
  computation?: HostTimingTerm;
  pwmUpdate?: HostTimingTerm;
}

export interface HostMultirateRequest {
  windowS: number;
  rates: { id: string; periodS: number; phaseS?: number }[];
}

export interface HostAlgebraicEquationSpec {
  id: string;
  kind: 'affine' | 'nonlinear' | 'isr';
  bias?: number;
  terms?: Record<string, number>;
  directInputs?: string[];
}

export interface LoopSelection {
  plantId: string;
  controllerId: string;
  injectionId: string;
  returnId: string;
}

export interface LoopEdge {
  from: string;
  fromPort: string;
  to: string;
  toPort: string;
  gain: number;
}

export interface HostTuningAnalyzeRequest {
  requestId?: string;
  format?: 'ddea.control-loop/1';
  blocks?: { id: string; kind: string; params: Record<string, unknown> }[];
  edges?: LoopEdge[];
  loopSelection?: LoopSelection;
  clockId?: string;
  phaseS?: number;
  buckDesign?: Record<string, unknown>;
  plant?: HostPlantModelSpec;
  controller?: HostPlantModelSpec;
  ts?: number;
  method?: HostDiscretizationMethod;
  omegaRadS?: number[];
  timing?: HostTimingConfig;
  multirate?: HostMultirateRequest;
  algebraicLoop?: HostAlgebraicEquationSpec[];
}

export interface BuckOperatingPoint {
  ccm: boolean;
  duty: number;
  vin: number;
  rLoad: number;
  l: number;
  c: number;
  switchingHz: number;
  voltageV: number;
  currentA: number;
  valleyCurrentA: number;
}

export interface BodePoint {
  omegaRadS: number;
  gainDb: number;
  phaseDeg: number;
  valid: boolean;
  reason?: string;
}

export interface StabilityMargins {
  gainCrossoverRadS: number | null;
  phaseMarginDeg: number | null;
  phaseCrossoverRadS: number | null;
  gainMarginDb: number | null;
}

export interface BodeCurveResult {
  points: BodePoint[];
  ts: number | null;
  method: HostDiscretizationMethod | null;
  nyquistRadS: number | null;
  margins: StabilityMargins;
}

export interface ComplexPole {
  re: number;
  im: number;
}

export interface RateTriggerResult {
  id: string;
  periodS: number;
  frequencyHz: number;
  triggerCount: number;
  ticksPs?: number[];
}

export interface MultirateResult {
  windowS: number;
  rates: RateTriggerResult[];
}

export interface AlgebraicLoopResult {
  solved: boolean;
  hasCycle: boolean;
  cyclePaths: string[];
  values: Record<string, number>;
}

export type L1PiParameters = { kp: number; ki: number; bias: number };

export interface TuningAnalyzeResult {
  ok?: boolean;
  requestId?: string;
  parameterVersion?: string;
  loopSelection?: LoopSelection;
  pathIds?: string[];
  responses?: Record<'plant' | 'returnRatio' | 'closedLoop', {
    continuous: BodeCurveResult | null;
    discrete: BodeCurveResult | null;
  }>;
  buckAnalysis?: Record<string, unknown> | null;
  l1Pi?: L1PiParameters | null;
  buckOperatingPoint?: BuckOperatingPoint | null;
  continuous: BodeCurveResult | null;
  discrete: BodeCurveResult | null;
  discretePoles: ComplexPole[];
  margins: {
    continuous: StabilityMargins | null;
    discrete: StabilityMargins | null;
  };
  multirate: MultirateResult | null;
  algebraicLoop: AlgebraicLoopResult | null;
  diagnostics: DiagnosticItem[];
}

export interface TrustStatusPayload {
  trustGranted: boolean;
  pinnedDigest: string | null;
  readOnlyReason: string | null;
}

export type JobStatusValue =
  | 'accepted'
  | 'running'
  | 'paused'
  | 'completed'
  | 'failed'
  | 'cancelled';

export interface JobStatusPayload {
  runId: string;
  status: JobStatusValue;
  S: number;
  D: number;
  timeS: number;
  pausedAtCommit: number | null;
  frozenRevision: number;
  isComplete: boolean;
  outDir: string | null;
  diagnostics: DiagnosticItem[];
}

export interface PeerOpenedPayload {
  targetPath: string;
  targetKind: 'circuit' | 'control';
}

export interface PeerUnavailablePayload {
  targetPath: string;
  targetKind: 'circuit' | 'control';
  reason: string;
  targetSummary?: string;
}

export interface A3RenderedReport {
  mode: string;
  projectId?: string;
  surfaceMode: 'scope' | 'circuit' | 'control';
  panels: string[];
  instanceCount?: number;
  probeCount?: number;
  trustGranted?: boolean;
}

// ---------- A4 Rust-Aligned IPC Types (§4.1 – §4.6) ----------

export type ParasiticPolicy = 'keep' | 'open' | 'short';

export interface ModelDiffItem {
  componentId: string;
  componentType: string;
  l1Model?: string | null;
  l2ModelId?: string | null;
  subcktName?: string | null;
  tempC?: number | null;
  rgOnOhm?: number | null;
  rgOffOhm?: number | null;
  vgsOnV?: number | null;
  vgsOffV?: number | null;
  driveRef?: string | null;
  parasiticPolicy?: ParasiticPolicy | string | null;
  pinMapping?: Record<string, string>;
  foldedNodes?: string[];
  status: 'ok' | 'warning' | 'error';
  diagnostics: DiagnosticItem[];
}

export interface ModelDiffReport {
  ok: boolean;
  projectRoot?: string | null;
  items: ModelDiffItem[];
  netlistPreview: string;
  diagnostics: DiagnosticItem[];
}

export interface DoublePulseMetrics {
  vdsPeakV: number;
  dvDtVPerNs: number;
  diDtAPerNs: number;
  eOnJ: number | null;
  eOffJ: number | null;
  tempC: number;
  rgOnOhm: number;
  rgOffOhm: number;
  vgsOnV: number;
  vgsOffV: number;
  tOnWindow: [number, number] | null;
  tOffWindow: [number, number] | null;
  parasiticPolicy: string;
  modelSource: string;
}

export interface GateEdge {
  time: number;
  side?: 'left' | 'right';
  fromLevel?: number;
  toLevel?: number;
  value?: number;
}

export interface ShortWindowPreview {
  startTime: number;
  endTime: number;
  durationS: number;
  gateTransitions: GateEdge[];
  initialBusVoltageV: number;
  initialCurrentA: number;
  initialGateLevel: number;
  preRunS: number;
  openLoopReplay: boolean;
  diagnostics: DiagnosticItem[];
}

export interface DeviceSolveRequest {
  requestId: string;
  kind: 'shortWindow' | 'dpt';
  runId?: string;
  startTick: number;
  endTick: number;
  preRunTicks: number;
  continuousWindow?: { originCommit: number; startCommit: number; endCommit: number };
  cardPath?: string;
  fastDrive?: boolean;
  spicePath?: string;
}

export interface P4Evidence extends Record<string, unknown> {
  ok?: boolean;
  status?: string;
  solver?: string;
  samples?: number;
  model?: { subcircuit: string; sha256: string; origin?: string; adapter?: string };
  diff?: { componentId: string; pins: { D: string; G: string; S: string }; busV?: number;
    parasitics?: { drainL?: { policy: string; valueH: number } } };
  replay?: {
    source: { runId: string; digest: string; engine?: string; switchId?: string; loadId?: string; loadOhm?: number };
    originCommit?: number;
    startCommit?: number;
    endCommit?: number;
    gates: unknown[];
  };
  initialization?: { currentErrorA: number; voltageErrorV: number };
  metrics?: { windows: { kind: string; startS: number; endS: number; energyJ: number }[] };
}

export interface L2ShortWindowResult {
  requestId?: string;
  recordPath?: string;
  runId: string;
  source?: 'p4' | 'sample' | 'approximation';
  kind?: 'dpt' | 'shortWindow';
  status?: string;
  evidence?: P4Evidence;
  openLoopReplay: boolean;
  openLoopLabel: string;
  windowStart: number;
  windowEnd: number;
  preRunS: number;
  convergenceStatus: string;
  modelSource: string;
  metrics: DoublePulseMetrics | null;
  dataset: WaveformDataset;
  diagnostics: DiagnosticItem[];
}

export type SweepSourceKind = 'L0_analytical' | 'L1_injection' | 'prototype_measured' | 'software';

export interface SweepOperatingCondition {
  evidence?: { format: 'ddea.l1-sweep/1'; manifestJson: string } | {
    format: 'ddea.external-sweep/1'; synthetic: boolean;
    calibration?: { id: string; date: string } | null;
    uncertainty?: { gainDb: number; phaseDeg: number } | null;
  };
  vinV?: number;
  voutV?: number;
  ioutA?: number;
  loadOhm?: number;
  switchingHz?: number;
  tempC?: number;
  injectionPoint?: string;
  returnPoint?: string;
  note?: string;
  [key: string]: unknown;
}

export interface SweepPointInput {
  freq: number;
  magDb: number;
  phase: number;
  amplitude?: number;
  settled?: boolean;
  clipped?: boolean;
  unlocked?: boolean;
  modeChanged?: boolean;
  valid?: boolean;
  invalidReason?: string;
}

export interface SweepCurveInput {
  curveId: string;
  label: string;
  sourceKind: SweepSourceKind;
  frequencyUnit: 'Hz' | 'rad/s';
  phaseUnit: 'deg' | 'rad';
  loopSign?: 1 | -1;
  amplitudeRetestTolDb?: number;
  amplitudeRetestTolDeg?: number;
  operatingCondition?: SweepOperatingCondition;
  points: SweepPointInput[];
  retestPoints?: SweepPointInput[];
}

export interface SweepCurveImportedPayload {
  curve?: SweepCurveInput;
  curves?: SweepCurveInput[];
  diagnostics: DiagnosticItem[];
}

export interface MissingBand {
  startRadS: number;
  endRadS: number;
  reason?: string;
}

export interface CrossoverMargin {
  kind: 'gain' | 'phase' | string;
  omegaRadS: number;
  freqHz: number;
  phaseMarginDeg?: number | null;
  gainMarginDb?: number | null;
  magDb?: number;
  phaseDeg?: number;
}

export interface SweepNormalizedPoint {
  omegaRadS: number;
  freqHz: number;
  magDb: number;
  phaseDeg: number;
  rawPhaseDeg?: number;
  valid: boolean;
  invalidReason?: string;
  bandIndex?: number;
}

export interface SweepCurveResult {
  curveId: string;
  label: string;
  sourceKind: SweepSourceKind;
  loopSign?: 1 | -1;
  operatingCondition?: SweepOperatingCondition;
  points: SweepNormalizedPoint[];
  missingBands: MissingBand[];
  crossovers: CrossoverMargin[];
  invalidPoints?: SweepNormalizedPoint[];
}

export interface SweepComparison {
  runId: string;
  externalId: string | null;
  status: 'missing' | 'synthetic' | 'unverified' | 'incompatible' | 'pending' | 'limit';
  message: string;
  compared: number;
  differences: { omegaRadS: number; gainDb: number | null; phaseDeg: number | null }[];
}

export interface SweepOverlayResult {
  ok: boolean;
  comparisons?: SweepComparison[];
  displayFreqUnit?: 'Hz' | 'rad/s';
  curves: SweepCurveResult[];
  diagnostics: DiagnosticItem[];
}

export type BatchCaseStatus = 'completed' | 'failed' | 'cancelled' | 'not_executed';

export interface BatchCaseSpec {
  caseId: string;
  projectPath: string;
  overrides?: Record<string, number>;
  seed?: number;
  dependsOnCaseId?: string;
  thdSignalId?: string;
  fundamentalHz?: number;
}

export interface BatchSuiteSpec {
  batchId?: string;
  title?: string;
  maxConcurrency?: number;
  cases: BatchCaseSpec[];
}

export interface BatchSolverStats {
  acceptedSteps: number;
  rejectedSteps: number;
  rootEvents: number;
  luFactorizations: number;
}

export interface BatchCaseMetrics {
  voutMean?: number;
  voutRms?: number;
  thdPercent?: number;
  efficiency?: number;
  vdsPeakV?: number;
  [key: string]: unknown;
}

export interface BatchCaseResult {
  caseId: string;
  dependsOn?: string[];
  reason?: string;
  runId?: string;
  attemptDir?: string;
  resultRunId?: string;
  resultFormat?: string;
  study?: StudyRecord;
  openLoop?: boolean;
  simulated?: boolean;
  status: BatchCaseStatus;
  notExecutedReason?: string;
  dependsOnCaseId?: string;
  parameters: Record<string, unknown>;
  seed?: number;
  runDir?: string | null;
  l2Result?: L2ShortWindowResult;
  elapsedMs: number;
  peakMemoryBytes: number;
  outputBytes: number;
  outputUnavailable?: boolean;
  solverStats?: BatchSolverStats;
  metrics?: BatchCaseMetrics;
  diagnostics: DiagnosticItem[];
}

export interface BatchSummary {
  sourceFormat?: string;
  elapsedMs?: number;
  batchId?: string;
  title?: string;
  running?: boolean;
  totalCases: number;
  completedCount: number;
  failedCount: number;
  cancelledCount: number;
  notExecutedCount: number;
  allPassed: boolean;
  medianElapsedMs: number;
  p95ElapsedMs: number;
  maxPeakMemoryBytes: number;
  totalOutputBytes: number;
  outputUnavailable?: boolean;
  cases: BatchCaseResult[];
  diagnostics?: DiagnosticItem[];
}

export interface ReportExportedPayload {
  format: 'json' | 'markdown' | 'html';
  outputPath: string;
  message?: string;
}

export interface CBlockBuildConfig {
  sources: string[];
  includeDirs: string[];
  defines: string[];
  extraOptions: string[];
  toolchain: 'auto' | 'clang' | 'msvc';
  profile: 'debug' | 'release';
}

export interface CBlockBuildResult {
  ok: boolean;
  profile: 'debug' | 'release';
  toolchain: string;
  cacheKey?: string;
  dllPath?: string | null;
  symbolPath?: string | null;
  hasDebugSymbols: boolean;
  workerPid?: number | null;
  diagnostics: DiagnosticItem[];
}

export interface BridgeCallbacks {
  onPcbMessage?: (type: string, payload: unknown) => void;
  onFixtureLoaded: (dataset: WaveformDataset) => void;
  onFixtureError: (error: HostFixtureErrorPayload) => void;
  onExportCompleted: (info: HostExportCompletedPayload) => void;
  onExportError: (error: HostExportErrorPayload) => void;
  onRunLoaded?: (dataset: WaveformDataset, meta: RunLoadedMetadata) => void;
  onRunError?: (error: HostFixtureErrorPayload) => void;
  onShmStatus?: (status: ShmStatusPayload) => void;
  onEnvelopeReceived?: (
    envelope: EnvelopeDataset,
    meta: ScopeEnvelopeBufferMeta,
    byteLength: number,
  ) => void;
  // A3 Callbacks
  onProjectLoaded?: (payload: ProjectLoadedPayload) => void;
  onProjectSaved?: (payload: ProjectSavedPayload) => void;
  onProjectTreeValidated?: (payload: ProjectTreeValidatedPayload) => void;
  onExternalDiff?: (payload: ExternalDiffPayload) => void;
  onCBlockHeaderGenerated?: (payload: CBlockHeaderGeneratedPayload) => void;
  onCBlockHeaderDiff?: (payload: CBlockHeaderDiffPayload) => void;
  onTuningResult?: (payload: TuningAnalyzeResult) => void;
  onTrustStatus?: (payload: TrustStatusPayload) => void;
  onJobStatus?: (payload: JobStatusPayload) => void;
  onPeerOpened?: (payload: PeerOpenedPayload) => void;
  onPeerUnavailable?: (payload: PeerUnavailablePayload) => void;
  // A4 Callbacks
  onModelDiffResult?: (payload: ModelDiffReport) => void;
  onL2ShortWindowPreview?: (payload: ShortWindowPreview) => void;
  onL2Result?: (payload: L2ShortWindowResult) => void;
  onSweepCurveImported?: (payload: SweepCurveImportedPayload) => void;
  onSweepOverlayResult?: (payload: SweepOverlayResult) => void;
  onBatchUpdated?: (payload: BatchSummary) => void;
  onReportExported?: (payload: ReportExportedPayload) => void;
  onReportError?: (payload: HostExportErrorPayload) => void;
  onCBlockBuildResult?: (payload: CBlockBuildResult) => void;
}

interface SharedBufferReceivedEvent extends Event {
  getBuffer: () => ArrayBuffer;
  additionalData?: unknown;
}

interface WebView2Bridge {
  postMessage: (message: unknown) => void;
  addEventListener: {
    (type: 'message', listener: (event: MessageEvent) => void): void;
    (type: 'sharedbufferreceived', listener: (event: SharedBufferReceivedEvent) => void): void;
  };
  removeEventListener: {
    (type: 'message', listener: (event: MessageEvent) => void): void;
    (type: 'sharedbufferreceived', listener: (event: SharedBufferReceivedEvent) => void): void;
  };
  releaseBuffer?: (buffer: ArrayBuffer) => void;
}

declare global {
  interface Window {
    chrome?: {
      webview?: WebView2Bridge;
    };
  }
}

const DEFAULT_SIGNAL_COLORS = [
  '#38bdf8',
  '#4ade80',
  '#facc15',
  '#f472b6',
  '#a78bfa',
  '#fb923c',
  '#2dd4bf',
];

let nextMessageId = 1;

function createMessageId(): string {
  const id = `ui-${nextMessageId}`;
  nextMessageId += 1;
  return id;
}

export function isWebViewHostAvailable(): boolean {
  return typeof window !== 'undefined' && Boolean(window.chrome?.webview);
}

export function toCBlockHeaderSpec(spec: CBlockSpec): CBlockHeaderSpec {
  return {
    blockName: spec.blockName || 'custom_block',
    params: (spec.params ?? []).map((f) => ({ id: f.id, dtype: f.dtype, width: f.width || 1 })),
    inputs: (spec.inputs ?? []).map((f) => ({ id: f.id, dtype: f.dtype, width: f.width || 1 })),
    outputs: (spec.outputs ?? []).map((f) => ({ id: f.id, dtype: f.dtype, width: f.width || 1 })),
    state: (spec.state ?? []).map((f) => ({ id: f.id, dtype: f.dtype, width: f.width || 1 })),
  };
}

function asSignalQuantity(val: unknown): SignalQuantity {
  switch (val) {
    case 'voltage':
    case 'current':
    case 'dimensionless':
    case 'power':
    case 'energy':
    case 'frequency':
    case 'time':
    case 'logic':
    case 'register':
    case 'other':
      return val;
    default:
      return 'other';
  }
}

function asSignalKind(val: unknown): SignalKind {
  if (val === 'discrete' || val === 'register') return val;
  return 'analog';
}

function asSampleSide(val: unknown): SampleSide {
  if (val === 'left' || val === 'right') return val;
  return 'continuous';
}

/**
 * Normalizes host IPC payloads, raw fixture JSON files, or exported *.raw.json files
 * into the typed frontend WaveformDataset model.
 */
export function normalizeDatasetPayload(raw: unknown, fallbackSource?: string): WaveformDataset {
  if (!raw || typeof raw !== 'object') {
    throw new Error('数据集载荷必须是 JSON 对象。');
  }
  const obj = raw as Record<string, unknown>;

  const tsRaw = (obj.timescale ?? {}) as Record<string, unknown>;
  const tickSeconds =
    typeof tsRaw.tickSeconds === 'number'
      ? tsRaw.tickSeconds
      : typeof tsRaw.tick_seconds === 'number'
        ? tsRaw.tick_seconds
        : 1e-8;
  const timescale: Timescale = {
    timeUnit:
      typeof tsRaw.timeUnit === 'string'
        ? tsRaw.timeUnit
        : typeof tsRaw.time_unit === 'string'
          ? tsRaw.time_unit
          : 's',
    tickSeconds,
    epochSeconds:
      typeof tsRaw.epochSeconds === 'number'
        ? tsRaw.epochSeconds
        : typeof tsRaw.epoch_seconds === 'number'
          ? tsRaw.epoch_seconds
          : 0,
  };

  // Optional signalDictionary lookup (when loading an exported *.raw.json file)
  const dictMap = new Map<string, Record<string, unknown>>();
  if (Array.isArray(obj.signalDictionary)) {
    for (const entry of obj.signalDictionary) {
      if (entry && typeof entry === 'object') {
        const rec = entry as Record<string, unknown>;
        if (typeof rec.id === 'string') {
          dictMap.set(rec.id, rec);
        }
      }
    }
  }

  const rawSignals = Array.isArray(obj.signals) ? obj.signals : [];
  const signals: SignalSeries[] = rawSignals.map((entry, idx) => {
    const sObj = (entry ?? {}) as Record<string, unknown>;
    const descObj =
      sObj.descriptor && typeof sObj.descriptor === 'object'
        ? (sObj.descriptor as Record<string, unknown>)
        : sObj;

    const id = typeof descObj.id === 'string' ? descObj.id : `sig_${idx}`;
    const dictFallback = dictMap.get(id) ?? {};
    const name =
      typeof descObj.name === 'string'
        ? descObj.name
        : typeof dictFallback.name === 'string'
          ? dictFallback.name
          : id;
    const quantity = asSignalQuantity(descObj.quantity ?? dictFallback.quantity);
    const unit =
      typeof descObj.unit === 'string'
        ? descObj.unit
        : typeof dictFallback.unit === 'string'
          ? dictFallback.unit
          : '1';
    const kind = asSignalKind(descObj.kind ?? dictFallback.kind);

    const rawSamples = Array.isArray(sObj.samples) ? sObj.samples : [];
    const samples: WaveformSample[] = rawSamples.map((pt) => {
      const p = (pt ?? {}) as Record<string, unknown>;
      return {
        time: Number(p.time ?? 0),
        side: asSampleSide(p.side),
        value: Number(p.value ?? 0),
      };
    });

    const rawSampleCount =
      typeof sObj.rawSampleCount === 'number'
        ? sObj.rawSampleCount
        : typeof descObj.rawSampleCount === 'number'
          ? descObj.rawSampleCount
          : undefined;

    const descriptor = { id, name, quantity, unit, kind };
    const tail = (sObj.lastSample ?? descObj.lastSample) as Partial<WaveformSample> | undefined;
    const lastSample = typeof tail?.time === 'number' && typeof tail.value === 'number'
      ? { time: tail.time, side: asSampleSide(tail.side), value: tail.value } : undefined;
    return {
      descriptor,
      samples,
      color:
        typeof sObj.color === 'string'
          ? sObj.color
          : DEFAULT_SIGNAL_COLORS[idx % DEFAULT_SIGNAL_COLORS.length],
      visible: typeof sObj.visible === 'boolean' ? sObj.visible : !powerChannel(descriptor),
      ...(lastSample ? { lastSample } : {}),
      ...(rawSampleCount !== undefined ? { rawSampleCount } : {}),
    };
  });

  const rawEvents = Array.isArray(obj.events) ? obj.events : [];
  const events: DiscreteEventRecord[] = rawEvents.map((entry, idx) => {
    const ev = (entry ?? {}) as Record<string, unknown>;
    const k = ev.key && typeof ev.key === 'object' ? (ev.key as Record<string, unknown>) : ev;
    const tick = typeof k.tick === 'number' ? k.tick : 0;
    const time =
      typeof k.time === 'number'
        ? k.time
        : typeof k.time_s === 'number'
          ? k.time_s
          : tick * tickSeconds;

    return {
      key: {
        time,
        tick,
        microstep: typeof k.microstep === 'number' ? k.microstep : 0,
        priority: typeof k.priority === 'number' ? k.priority : 0,
        stableId:
          typeof k.stableId === 'string'
            ? k.stableId
            : typeof k.stable_id === 'string'
              ? k.stable_id
              : `event_${idx}`,
        sequence: typeof k.sequence === 'number' ? k.sequence : idx + 1,
      },
      source: typeof ev.source === 'string' ? ev.source : undefined,
      registers:
        ev.registers && typeof ev.registers === 'object'
          ? (ev.registers as Record<string, unknown>)
          : undefined,
      stateChanges:
        ev.stateChanges && typeof ev.stateChanges === 'object'
          ? (ev.stateChanges as Record<string, unknown>)
          : ev.state_changes && typeof ev.state_changes === 'object'
            ? (ev.state_changes as Record<string, unknown>)
            : undefined,
    };
  });

  let analyticalReference: AnalyticalReference | undefined;
  const arRaw = obj.analyticalReference ?? obj.analytical_reference;
  if (arRaw && typeof arRaw === 'object') {
    const ar = arRaw as Record<string, unknown>;
    analyticalReference = {
      curveType: String(ar.curveType ?? ar.curve_type ?? ''),
      windowStart: Number(ar.windowStart ?? ar.window_start ?? 0),
      windowEnd: Number(ar.windowEnd ?? ar.window_end ?? 0),
      expectedMean: (ar.expectedMean ?? ar.expected_mean ?? {}) as Record<string, number>,
      expectedRms: (ar.expectedRms ?? ar.expected_rms ?? {}) as Record<string, number>,
      params: (ar.params ?? undefined) as Record<string, number> | undefined,
    };
  }

  return {
    schemaVersion:
      typeof obj.schemaVersion === 'string'
        ? obj.schemaVersion
        : typeof obj.schema_version === 'string'
          ? obj.schema_version
          : '1.0',
    fixtureId:
      typeof obj.fixtureId === 'string'
        ? obj.fixtureId
        : typeof obj.fixture_id === 'string'
          ? obj.fixture_id
          : typeof obj.runId === 'string'
            ? obj.runId
            : fallbackSource ?? 'loaded_fixture',
    sourcePath:
      typeof obj.sourcePath === 'string'
        ? obj.sourcePath
        : typeof obj.source_path === 'string'
          ? obj.source_path
          : fallbackSource,
    timescale,
    signals,
    events,
    analyticalReference,
    onlineMetrics:
      obj.onlineMetrics && typeof obj.onlineMetrics === 'object'
        ? (obj.onlineMetrics as WaveformDataset['onlineMetrics'])
        : undefined,
  };
}

export interface OpenedEditorDraft {
  path: string;
  text: string;
  conflict: boolean;
}

export interface CircuitCompileInput {
  frozenDocument: SchematicDocument;
  frozenRevision: number;
  sourcePath?: string | null;
}

export interface CircuitModelAudit {
  devices: Array<{
    id: string;
    type: string;
    parameters: Array<{ name: string; value: number; unit: string; source: string }>;
    limitations: string[];
  }>;
  limitations: string[];
}

function isCircuitModelAudit(value: unknown): value is CircuitModelAudit {
  const audit = value as Partial<CircuitModelAudit> | null;
  const strings = (items: unknown) => Array.isArray(items) && items.every(s => typeof s === 'string');
  return Array.isArray(audit?.devices) && strings(audit.limitations)
    && audit.devices.every(d => typeof d?.id === 'string' && d.id && typeof d.type === 'string'
      && strings(d.limitations) && Array.isArray(d.parameters)
      && d.parameters.every(p => typeof p?.name === 'string' && Number.isFinite(p.value)
        && typeof p.unit === 'string' && typeof p.source === 'string'));
}

export interface CircuitCompileReport {
  modelAudit?: CircuitModelAudit;
  controlInspection?: ControlInspection;
  controlPlan?: ControlInspection['plan'];
  coupling?: unknown;
  requestId: string;
  frozenRevision: number;
  ok: boolean;
  planDigest?: string;
  channels?: Array<{ id: string; unit: string; side: string; kind?: string }>;
  samples?: number;
  samplePeriod?: number;
  endTime?: number;
  stage?: string;
  components?: Array<Record<string, unknown>>;
  nets?: Record<string, string[]>;
  sources?: Record<string, { path: string; pointer: string; source: string }>;
  references?: string[];
  budget?: { rows: number; workspaceBytes: number };
  diagnostics: DiagnosticItem[];
}

export interface UpgradePreview {
  token: string;
  entryPath: string;
  rootPath: string;
  changes: string[];
  files: string[];
  path?: string;
}

export function decodeUpgrade(reply: Record<string, unknown>, sourcePath: string, commit?: string): UpgradePreview {
  const { token, entryPath, rootPath, changes, files, path } = reply;
  if (typeof token !== 'string' || !token || typeof entryPath !== 'string' || !entryPath ||
    rootPath !== sourcePath || !Array.isArray(changes) || !changes.length ||
    !Array.isArray(files) || !files.length || [...changes, ...files].some(v => typeof v !== 'string' || !v) ||
    (commit ? token !== commit || typeof path !== 'string' || !path || path === entryPath : path !== undefined)) {
    throw new Error('副本回执缺失或与预览不一致，请重新核对工程。');
  }
  return { token, entryPath, rootPath, changes, files, ...(typeof path === 'string' && { path }) };
}

export class WorkbenchBridge {
  private circuitRequest?: { id: string; finish: (reply: Record<string, unknown>) => void };
  private sweepRequest?: { id: string; finish: (reply: Record<string, unknown>) => void };
  private fileRequest?: {
    id: string;
    replyType: 'editorDraft.result.v1' | 'circuit.saved.v1' | 'control.saved.v1' | 'circuit.templateExported.v1' | 'control.templateExported.v1' | 'project.upgraded.v1';
    finish: (reply: Record<string, unknown>) => void;
  };
  private callbacks: BridgeCallbacks;
  private listener: ((event: MessageEvent) => void) | null = null;
  private sharedBufferListener: ((event: SharedBufferReceivedEvent) => void) | null = null;
  // 默认帧与各台示波器分别持有最近一次包络。关闭一台不能使另一台的数组视图失效。
  private readonly scopeBuffers = new Map<string | undefined, { buffer: ArrayBuffer; generation?: number }>();
  private readonly scopeRequests = new Map<string | undefined, number | undefined>();
  private activeRunId?: string;
  private activePrefix = 0;
  private currentDataset: WaveformDataset | null = null;

  constructor(callbacks: BridgeCallbacks) {
    this.callbacks = callbacks;
  }

  public setCallbacks(callbacks: BridgeCallbacks): void {
    this.callbacks = callbacks;
  }

  public connect(mode: AppMode): void {
    const webview = typeof window !== 'undefined' ? window.chrome?.webview : undefined;
    if (webview && !this.listener) {
      this.listener = (event: MessageEvent) => {
        this.handleIncomingRaw(event.data);
      };
      webview.addEventListener('message', this.listener);
    }
    if (webview && !this.sharedBufferListener) {
      this.sharedBufferListener = (event: SharedBufferReceivedEvent) => {
        this.handleSharedBufferReceived(event);
      };
      webview.addEventListener('sharedbufferreceived', this.sharedBufferListener);
    }
    this.send('ui.ready', { mode });
  }

  public disconnect(): void {
    this.circuitRequest?.finish({ error: '宿主连接已断开，电路预检未完成。' });
    this.sweepRequest?.finish({ error: '宿主连接已断开，小信号分析未完成。' });
    this.fileRequest?.finish({ error: '宿主连接已断开，文件操作未确认。' });
    const webview = typeof window !== 'undefined' ? window.chrome?.webview : undefined;
    if (webview && this.listener) {
      webview.removeEventListener('message', this.listener);
      this.listener = null;
    }
    if (webview && this.sharedBufferListener) {
      webview.removeEventListener('sharedbufferreceived', this.sharedBufferListener);
      this.sharedBufferListener = null;
    }
    this.releaseActiveSharedBuffer();
  }

  private releaseBuffer(buffer: ArrayBuffer): void {
    const webview = typeof window !== 'undefined' ? window.chrome?.webview : undefined;
    try {
      webview?.releaseBuffer?.(buffer);
    } catch {
      // WebView2 关闭时可能已经释放了缓冲。
    }
  }

  public releaseScopeBuffer(scopeId: string): void {
    this.scopeRequests.delete(scopeId);
    const previous = this.scopeBuffers.get(scopeId);
    this.scopeBuffers.delete(scopeId);
    if (previous) this.releaseBuffer(previous.buffer);
  }

  public releaseActiveSharedBuffer(): void {
    this.activeRunId = undefined;
    this.activePrefix = 0;
    this.scopeRequests.clear();
    for (const { buffer } of this.scopeBuffers.values()) this.releaseBuffer(buffer);
    this.scopeBuffers.clear();
  }

  public send<T>(type: string, payload: T): void {
    const envelope: IpcEnvelope<T> = {
      protocolVersion: PROTOCOL_VERSION,
      id: createMessageId(),
      type,
      payload,
    };
    const webview = typeof window !== 'undefined' ? window.chrome?.webview : undefined;
    if (webview) {
      webview.postMessage(envelope);
    }
  }

  /** Allows tests and synthetic harnesses to inject incoming host envelopes cleanly. */
  public dispatchIncoming(rawData: unknown): void {
    this.handleIncomingRaw(rawData);
  }

  public loadBuiltin(fixtureId: BuiltinFixtureId): void {
    this.releaseActiveSharedBuffer();
    if (isWebViewHostAvailable()) {
      this.send('fixture.loadBuiltin', { fixtureId });
      return;
    }
    const dataset = getBuiltinFixture(fixtureId);
    this.currentDataset = dataset;
    this.callbacks.onFixtureLoaded(dataset);
  }

  public openFixtureDialog(): void {
    if (isWebViewHostAvailable()) {
      this.send('fixture.openDialog', {});
    }
  }

  public openRunDirectory(): void {
    if (isWebViewHostAvailable()) {
      this.send('run.openDir', {});
    }
  }

  public loadRunPath(path: string, study?: StudyIdentity): void {
    if (isWebViewHostAvailable()) {
      this.send('run.loadPath', { path, ...(study && { study }) });
    }
  }

  public attachShm(mappingName: string, pollIntervalMs = 50): void {
    if (isWebViewHostAvailable()) {
      this.send('shm.attach', { mappingName, pollIntervalMs });
    }
  }

  public detachShm(): void {
    if (isWebViewHostAvailable()) {
      this.send('shm.detach', {});
    }
  }

  public requestEnvelope(viewStart: number, viewEnd: number, pixelWidth: number, scopeId?: string,
    requestSeq?: number, signalIds?: readonly string[]): void {
    if (isWebViewHostAvailable()) {
      this.scopeRequests.set(scopeId, requestSeq);
      this.send('scope.requestEnvelope', {
        ...(this.activeRunId !== undefined && { runId: this.activeRunId }),
        ...(scopeId !== undefined && { scopeId }),
        ...(requestSeq !== undefined && { requestSeq }),
        ...(scopeId !== undefined && signalIds !== undefined && { signalIds: Array.from(new Set(signalIds)) }),
        viewStart,
        viewEnd,
        pixelWidth: Math.max(1, Math.floor(pixelWidth)),
      });
    }
  }

  public loadFromFileText(fileName: string, text: string): void {
    this.releaseActiveSharedBuffer();
    try {
      const parsed: unknown = JSON.parse(text);
      if (
        (fileName.endsWith('.ddec') || fileName.endsWith('.ddea')) &&
        parsed &&
        typeof parsed === 'object' &&
        'projectId' in parsed &&
        'kind' in parsed
      ) {
        const doc = parsed as SchematicDocument;
        this.callbacks.onProjectLoaded?.({
          sourcePath: fileName,
          document: doc,
          tree: null,
          probeTree: null,
          normalizedPlan: null,
          trustGranted: false,
          readOnly: true,
          knownDigests: {},
          diagnostics: [],
        });
        return;
      }
      const dataset = normalizeDatasetPayload(parsed, fileName);
      this.currentDataset = dataset;
      this.callbacks.onFixtureLoaded(dataset);
    } catch (err) {
      this.callbacks.onFixtureError({
        source: fileName,
        diagnostics: [
          {
            code: 'fixture.parse_error',
            message: err instanceof Error ? err.message : String(err),
          },
        ],
      });
    }
  }

  public notifyScopeRendered(stats: ScopeRenderedReport): void {
    if (isWebViewHostAvailable()) {
      this.send('scope.rendered', stats);
    }
  }

  // ---------- A3 Project / C-Block / Tuning / Trust / Job / Peer IPC ----------

  public openProjectDialog(): void {
    this.send('project.openDialog', {});
  }

  /** 宿主独占文件选择，不从页面接收路径。同一工作台只允许一个待处理的文件对话框。 */
  private requestFile<T>(type: 'editorDraft.save.v1' | 'editorDraft.open.v1' | 'circuit.saveAs.v1' | 'control.saveAs.v1' | 'control.exportTemplate.v1' | 'circuit.exportTemplate.v1' | 'project.upgrade.v1',
    data: Record<string, unknown>,
    decode: (reply: Record<string, unknown>) => T): Promise<T | undefined> {
    return new Promise((resolve, reject) => {
      if (!isWebViewHostAvailable()) throw new Error('桌面宿主不可用。');
      if (this.fileRequest) throw new Error('请先完成当前的草稿操作或工程另存。');
      const id = createMessageId();
      const finish = (reply: Record<string, unknown>) => {
        clearTimeout(timeout);
        this.fileRequest = undefined;
        try {
          if (typeof reply.error === 'string') throw new Error(reply.error);
          resolve(reply.cancelled === true ? undefined : decode(reply));
        } catch (error) {
          reject(error);
        }
      };
      const timeout = setTimeout(() => finish({ error: '文件操作等待超时，请检查文件后重新尝试。' }), 300_000);
      const replyType = type === 'circuit.exportTemplate.v1' ? 'circuit.templateExported.v1'
        : type === 'control.exportTemplate.v1' ? 'control.templateExported.v1'
        : type === 'project.upgrade.v1' ? 'project.upgraded.v1'
        : type === 'control.saveAs.v1' ? 'control.saved.v1'
        : type === 'circuit.saveAs.v1' ? 'circuit.saved.v1' : 'editorDraft.result.v1';
      this.fileRequest = { id, finish, replyType };
      try {
        this.send(type, { requestId: id, ...data });
      } catch {
        finish({ error: '无法向桌面宿主发送文件请求。' });
      }
    });
  }

  public saveEditorDraft(text: string): Promise<string | undefined> {
    return this.requestFile('editorDraft.save.v1', { text }, reply => {
      if (typeof reply.path !== 'string' || !reply.path) throw new Error('宿主未确认草稿保存位置。');
      return reply.path;
    });
  }

  public openEditorDraft(): Promise<OpenedEditorDraft | undefined> {
    return this.requestFile('editorDraft.open.v1', {}, ({ path, text, conflict }) => {
      if (typeof path !== 'string' || !path || typeof text !== 'string' || typeof conflict !== 'boolean') {
        throw new Error('宿主返回的草稿信息不完整。');
      }
      return { path, text, conflict };
    });
  }

  public upgradeProject(sourcePath: string, document?: SchematicDocument, commit?: string) {
    return this.requestFile('project.upgrade.v1', { sourcePath, ...(document && { document }), ...(commit && { commit }) },
      reply => decodeUpgrade(reply, sourcePath, commit));
  }

  public openProjectPath(path: string): void {
    this.send('project.openPath', { path });
  }

  public saveCircuitAs(document: SchematicDocument, sourcePath?: string | null): Promise<string | undefined> {
    return this.requestFile('circuit.saveAs.v1', { document, ...(sourcePath && { sourcePath }) }, reply => {
      if (typeof reply.path !== 'string' || !reply.path) throw new Error('宿主未确认电路保存位置。');
      return reply.path;
    });
  }

  public saveControlAs(document: SchematicDocument): Promise<string | undefined> {
    return this.requestFile('control.saveAs.v1', { document }, reply => {
      if (typeof reply.path !== 'string' || !reply.path) throw new Error('宿主未确认独立控制实验保存位置。');
      return reply.path;
    });
  }

  public exportControlTemplate(document: SchematicDocument): Promise<string | undefined> {
    return this.requestFile('control.exportTemplate.v1', { document }, reply => {
      if (typeof reply.path !== 'string' || !reply.path) throw new Error('宿主未确认控制模板保存位置。');
      return reply.path;
    });
  }

  public exportCircuitTemplate({ document }: { document: SchematicDocument }): Promise<string | undefined> {
    return this.requestFile('circuit.exportTemplate.v1', { document }, reply => {
      if (typeof reply.path !== 'string' || !reply.path) throw new Error('宿主未确认模板保存位置。');
      return reply.path;
    });
  }

  public cancelCircuitSweep(message = '已取消小信号分析。'): void {
    const pending = this.sweepRequest;
    if (!pending) return;
    pending.finish({ error: message });
    this.send('circuit.sweepCancel.v1', { requestId: pending.id });
  }

  public sweepCircuit(input: CircuitCompileInput & { planDigest: string; config: SmallSignalConfig }): Promise<SmallSignalResult> {
    return new Promise((resolve, reject) => {
      if (!isWebViewHostAvailable()) throw new Error('小信号分析需要桌面宿主。');
      this.cancelCircuitSweep();
      const { frozenRevision, frozenDocument, sourcePath, planDigest, config } = input;
      const id = createMessageId();
      const finish = (reply: Record<string, unknown>) => {
        clearTimeout(timeout);
        this.sweepRequest = undefined;
        if (typeof reply.error === 'string') return reject(new Error(reply.error));
        if (reply.frozenRevision !== frozenRevision || reply.planDigest !== planDigest ||
            !isSmallSignalResult(reply.result, planDigest, config)) {
          return reject(new Error('小信号回执不完整或与当前修订、计划、频点不匹配。'));
        }
        resolve(reply.result);
      };
      const timeout = setTimeout(() => this.cancelCircuitSweep('小信号分析超时，请减少频点或周期数。'), 300_000);
      this.sweepRequest = { id, finish };
      try {
        this.send('circuit.sweep.v1', { requestId: id, frozenDocument, frozenRevision, planDigest, config,
          ...(sourcePath && { sourcePath }) });
      } catch {
        finish({ error: '无法向桌面宿主发送小信号请求。' });
      }
    });
  }

  public cancelCircuitCompile(): void {
    const pending = this.circuitRequest;
    if (!pending) return;
    pending.finish({ error: '已取消电路预检。' });
    this.send('circuit.cancel.v1', { requestId: pending.id });
  }

  public compileCircuit(input: CircuitCompileInput): Promise<CircuitCompileReport> {
    return new Promise((resolve, reject) => {
      if (!isWebViewHostAvailable()) throw new Error('电路预检需要桌面宿主。');
      this.cancelCircuitSweep('电路已重新预检，请按新计划重新扫频。');
      this.circuitRequest?.finish({ error: '已切换到新版电路预检。' });
      const id = createMessageId();
      const revision = input.frozenRevision;
      const finish = (reply: Record<string, unknown>) => {
        clearTimeout(timeout);
        this.circuitRequest = undefined;
        if (typeof reply.error === 'string') return reject(new Error(reply.error));
        if (reply.frozenRevision !== revision || typeof reply.ok !== 'boolean'
          || !Array.isArray(reply.diagnostics)
          || reply.diagnostics.some(d => typeof d?.message !== 'string')
          || (reply.ok && (typeof reply.planDigest !== 'string' || !reply.planDigest
            || (reply.modelAudit !== undefined && !isCircuitModelAudit(reply.modelAudit))
            || !Array.isArray(reply.channels) || reply.channels.some(c =>
              typeof c?.id !== 'string' || typeof c.unit !== 'string' || typeof c.side !== 'string')))) {
          return reject(new Error('电路预检回执不完整或修订号不匹配。'));
        }
        resolve(reply as unknown as CircuitCompileReport);
      };
      const timeout = setTimeout(() => finish({ error: '电路预检超时。' }), 30_000);
      this.circuitRequest = { id, finish };
      try {
        this.send('circuit.compile.v1', {
          requestId: id, frozenRevision: revision, frozenDocument: input.frozenDocument,
          ...(input.sourcePath && { sourcePath: input.sourcePath }),
        });
      } catch {
        finish({ error: '无法向桌面宿主发送预检请求。' });
      }
    });
  }

  public saveProject(params: {
    path?: string | null;
    document: SchematicDocument;
    viewOnly?: boolean;
  }): void {
    this.send('project.save', {
      ...(params.path ? { path: params.path } : {}),
      document: params.document,
      ...(params.viewOnly !== undefined ? { viewOnly: params.viewOnly } : {}),
    });
  }

  public validateProjectTree(params: {
    path?: string | null;
    document: SchematicDocument;
    requestId?: string;
  }): void {
    this.send('project.validateTree', {
      ...(params.requestId ? { requestId: params.requestId, controlPreview: true } : {}),
      ...(params.path ? { path: params.path } : {}),
      document: params.document,
    });
  }

  public checkExternalDiff(params?: {
    path?: string | null;
    document?: SchematicDocument;
  }): void {
    this.send('project.checkExternalDiff', {
      ...(params?.path ? { path: params.path } : {}),
      ...(params?.document ? { document: params.document } : {}),
    });
  }

  public generateCBlockHeader(spec: CBlockHeaderSpec & { reentrant?: boolean }, vectors = false): void {
    this.send('cblock.generateHeader', { spec, ...(vectors && { vectors: true }) });
  }

  public importCBlockHeader(portTable: CBlockHeaderSpec, headerText?: string): void {
    this.send('cblock.importHeader', {
      portTable,
      ...(headerText !== undefined ? { headerText } : {}),
    });
  }

  public analyzeTuning(request: HostTuningAnalyzeRequest): void {
    this.send('tuning.analyze', { request });
  }

  public grantTrust(scope: 'native' = 'native'): void {
    this.send('trust.grant', { scope });
  }

  public revokeTrust(): void {
    this.send('trust.revoke', {});
  }

  public runJob(params: {
    frozenDocument: SchematicDocument;
    frozenRevision: number;
    sourcePath?: string | null;
    breakpoints?: number[];
    circuitPlanDigest?: string;
    voltageObservations?: { version: 1; pairs: Array<{ p: string; n: string }> };
  }): void {
    this.send('job.run', {
      frozenDocument: params.frozenDocument,
      frozenRevision: params.frozenRevision,
      ...(params.circuitPlanDigest && { circuitPlanDigest: params.circuitPlanDigest }),
      ...(params.voltageObservations && { voltageObservations: params.voltageObservations }),
      ...(params.sourcePath ? { sourcePath: params.sourcePath } : {}),
      ...(params.breakpoints && params.breakpoints.length > 0
        ? { breakpoints: params.breakpoints }
        : {}),
    });
  }

  public pauseJob(runId: string): void {
    this.send('job.pause', { runId });
  }

  public stepCircuit(runId: string): void {
    this.send('circuit.step.v1', { runId });
  }

  public stepControl(runId: string): void {
    this.send('control.step.v1', { runId });
  }

  public resumeJob(runId: string): void {
    this.send('job.resume', { runId });
  }

  public cancelJob(runId: string, force = false): void {
    this.send('job.cancel', { runId, ...(force ? { force: true } : {}) });
  }

  public openPeerEditor(targetPath: string, targetKind: 'circuit' | 'control'): void {
    this.send('editor.openPeer', { targetPath, targetKind });
  }

  public notifyA3Rendered(report: A3RenderedReport): void {
    if (isWebViewHostAvailable()) {
      this.send('a3.rendered', report);
    }
  }

  // ---------- A4 Model Diff / Short-Window L2 / Sweep / Batch / Report / C-Block ----------

  public previewModelDiff(params: { path?: string | null; document: SchematicDocument }): void {
    this.send('model.previewDiff', {
      ...(params.path ? { path: params.path } : {}),
      document: params.document,
    });
  }

  public previewShortWindow(params: {
    startTime: number;
    endTime: number;
    gateSignalId?: string;
    componentId?: string;
    preRunS?: number;
    tempC?: number;
    parasiticPolicy?: string;
  }): void {
    this.send('l2.previewShortWindow', params);
  }

  public solveDevice(request: DeviceSolveRequest): void {
    this.send('l2.solve', request);
  }

  public cancelDevice(requestId: string): void {
    this.send('l2.cancel', { requestId });
  }

  public runShortWindow(params: { recordPath: string; expectedRunId?: string } | {
    startTime: number;
    endTime: number;
    gateSignalId?: string;
    componentId?: string;
    preRunS?: number;
    tempC?: number;
    parasiticPolicy?: string;
  }): void {
    this.send('l2.runShortWindow', params);
  }

  public loadDoublePulse(params?: {
    recordPath?: string;
    expectedRunId?: string;
    path?: string | null;
    componentId?: string;
    document?: SchematicDocument;
  }): void {
    this.send('l2.loadDoublePulse', {
      ...(params?.recordPath !== undefined ? { recordPath: params.recordPath } : {}),
      ...(params?.expectedRunId !== undefined ? { expectedRunId: params.expectedRunId } : {}),
      ...(params?.path ? { path: params.path } : {}),
      ...(params?.componentId ? { componentId: params.componentId } : {}),
      ...(params?.document ? { document: params.document } : {}),
    });
  }

  public importSweepCurve(params: {
    path?: string;
    contentText?: string;
    format?: 'json' | 'csv';
    sourceKind: SweepSourceKind;
    label?: string;
    frequencyUnit?: 'Hz' | 'rad/s';
    phaseUnit?: 'deg' | 'rad';
    loopSign?: 1 | -1;
    operatingCondition?: SweepOperatingCondition;
  }): void {
    this.send('sweep.importCurve', params);
  }

  public analyzeSweepOverlay(params: {
    curves: SweepCurveInput[];
    displayFreqUnit?: 'Hz' | 'rad/s';
  }): void {
    this.send('sweep.analyzeOverlay', params);
  }

  public loadBatch(path?: string): void {
    this.send('batch.load', path ? { path } : {});
  }

  public runBatch(spec: BatchSuiteSpec): void {
    this.send('batch.run', { spec });
  }

  public cancelBatch(batchId: string): void {
    this.send('batch.cancel', { batchId });
  }

  public exportComparisonReport(params: {
    format: 'json' | 'markdown' | 'html';
    outputPath?: string;
    title?: string;
    sweepOverlay?: unknown;
    batchSummary?: unknown;
  }): void {
    this.send('report.exportComparison', params);
  }

  public compileCBlock(params: {
    sourcePath?: string | null;
    document: SchematicDocument;
    componentId: string;
    config: CBlockBuildConfig;
  }): void {
    this.send('cblock.compile', {
      ...(params.sourcePath ? { sourcePath: params.sourcePath } : {}),
      document: params.document,
      componentId: params.componentId,
      config: params.config,
    });
  }

  public debugRunCBlock(params: {
    sourcePath?: string | null;
    document: SchematicDocument;
    componentId: string;
    config: CBlockBuildConfig;
    samples?: number[];
    vectors?: CBlockVectors;
    frozenRevision?: number;
    breakpoints?: number[];
    pauseForDebugger?: boolean;
  }): void {
    this.send('cblock.debugRun', {
      ...(params.sourcePath ? { sourcePath: params.sourcePath } : {}),
      document: params.document,
      componentId: params.componentId,
      config: params.config,
      ...(params.samples ? { samples: params.samples } : {}),
      ...(params.vectors ? { vectors: params.vectors } : {}),
      ...(params.frozenRevision !== undefined ? { frozenRevision: params.frozenRevision } : {}),
      ...(params.breakpoints && params.breakpoints.length > 0
        ? { breakpoints: params.breakpoints }
        : {}),
      ...(params.pauseForDebugger !== undefined
        ? { pauseForDebugger: params.pauseForDebugger }
        : {}),
    });
  }

  public exportRaw(
    format: 'json' | 'csv',
    windowRange: { startTime: number; endTime: number },
    dataset: WaveformDataset | null,
    outputPath?: string,
    local = false,
    scope?: { id: string; sources: ReadonlyMap<string, string> },
  ): void {
    let active = dataset ?? this.currentDataset;
    const channels: { id: string; source: string; factor: number }[] = [];
    const instruments: Array<SignalSeries['descriptor'] & { samples: SignalSeries['samples'] }> = [];
    if (scope) {
      const signals = new Map(active?.signals.map(signal => [signal.descriptor.id, signal]));
      const selected: SignalSeries[] = [];
      if (!active || !scope.sources.size) {
        this.callbacks.onExportError({ code: 'export.no_dataset', message: '这台示波器还没有可导出的通道。' });
        return;
      }
      for (const [id, key] of scope.sources) {
        const signal = signals.get(key);
        if (!signal) {
          this.callbacks.onExportError({ code: 'export.channel', message: `当前记录缺少通道 ${key}，请重新运行。` });
          return;
        }
        const source = 'voltageSource' in signal && typeof signal.voltageSource === 'string' ? signal.voltageSource : key;
        const factor = 'voltageFactor' in signal ? signal.voltageFactor : 1;
        if (factor !== -1 && factor !== 0 && factor !== 1) {
          this.callbacks.onExportError({ code: 'export.channel', message: `无法无损导出派生电压通道 ${key}。` });
          return;
        }
        channels.push({ id, source, factor });
        selected.push({ ...signal, descriptor: { ...signal.descriptor, id } });
      }
      if (isWebViewHostAvailable() && !local) {
        if (!this.activeRunId || active.fixtureId !== this.currentDataset?.fixtureId) {
          this.callbacks.onExportError({ code: 'export.run_changed', message: '运行记录已切换，请等待新波形后再导出。' });
          return;
        }
        const native = new Set(this.currentDataset.signals.map(signal => signal.descriptor.id));
        const missing = channels.filter(channel => !native.has(channel.source));
        if (missing.length === channels.length && selected.every(signal => signal.samples.length)) {
          local = true;
        } else if (missing.length) {
          // 原生大数组留在宿主，只传该台附加的本地仪器样本。同源多端口只传一次。
          for (const key of new Set(missing.map(c => c.source))) {
            const sig = signals.get(key);
            if (!sig?.samples.length || !key.endsWith('.out')) {
              this.callbacks.onExportError({ code: 'export.local_measurement',
                message: `通道 ${key} 缺少原始采样，请重新运行。` });
              return;
            }
            instruments.push({ ...sig.descriptor, samples: sig.samples });
          }
        }
      }
      if (local || !isWebViewHostAvailable()) {
        const ids = new Set(scope.sources.values());
        active = { ...active, signals: selected, analyticalReference: undefined,
          events: active.events.filter(event => ids.has(event.source || event.key.stableId)) };
      }
    }
    // 本地控制图由工作台采样，宿主仍持有上一次原生运行，不可导出为本次结果。
    if (isWebViewHostAvailable() && !local) {
      this.send('export.raw', {
        format,
        window: windowRange,
        ...(scope && { runId: this.activeRunId, scopeId: scope.id, channels }),
        ...(instruments.length && { instruments }),
        ...(outputPath ? { outputPath } : {}),
      });
      return;
    }

    // Standalone browser fallback: export full uncompressed raw samples directly
    if (!active) {
      this.callbacks.onExportError({
        code: 'export.no_dataset',
        message: '当前没有可导出的波形数据集。',
      });
      return;
    }

    try {
      const onlineMetrics: Record<string, unknown> = {};
      for (const sig of active.signals) {
        onlineMetrics[sig.descriptor.id] = computeWindowMetrics(
          sig.samples,
          windowRange.startTime,
          windowRange.endTime,
          sig.descriptor.kind,
        );
      }

      if (format === 'json') {
        const rawPayload = {
          schemaVersion: '1.0',
          exportType: 'raw_uncompressed',
          fixtureId: active.fixtureId,
          timescale: active.timescale,
          statisticalWindow: {
            startTime: windowRange.startTime,
            endTime: windowRange.endTime,
            integrationMethod: 'variable_timestep_trapezoidal',
          },
          signalDictionary: active.signals.map((s) => ({
            id: s.descriptor.id,
            name: s.descriptor.name,
            quantity: s.descriptor.quantity,
            unit: s.descriptor.unit,
            kind: s.descriptor.kind,
            rawSampleCount: s.samples.length,
          })),
          signals: active.signals.map((s) => ({
            id: s.descriptor.id,
            samples: s.samples,
          })),
          events: active.events.map((ev) => ({
            time: ev.key.time,
            tick: ev.key.tick,
            microstep: ev.key.microstep,
            priority: ev.key.priority,
            stableId: ev.key.stableId,
            sequence: ev.key.sequence,
            ...(ev.source ? { source: ev.source } : {}),
            ...(ev.registers && Object.keys(ev.registers).length > 0
              ? { registers: ev.registers }
              : {}),
            ...(ev.stateChanges && Object.keys(ev.stateChanges).length > 0
              ? { stateChanges: ev.stateChanges }
              : {}),
          })),
          onlineMetrics,
          ...(active.analyticalReference ? { analyticalReference: active.analyticalReference } : {}),
        };
        const fileName = `${active.fixtureId}.raw.json`;
        triggerBrowserDownload(fileName, JSON.stringify(rawPayload, null, 2), 'application/json');
        this.callbacks.onExportCompleted({
          format: 'json',
          outputPath: fileName,
          message: `已下载 ${fileName}（浏览器回退模式，原始未压缩）`,
        });
      } else {
        const lines: string[] = ['signal_id,unit,kind,time_s,side,value'];
        for (const sig of active.signals) {
          for (const pt of sig.samples) {
            lines.push(
              `${sig.descriptor.id},${sig.descriptor.unit},${sig.descriptor.kind},${pt.time},${pt.side},${pt.value}`,
            );
          }
        }
        const fileName = `${active.fixtureId}.raw.csv`;
        triggerBrowserDownload(fileName, lines.join('\n'), 'text/csv');
        this.callbacks.onExportCompleted({
          format: 'csv',
          outputPath: fileName,
          message: `已下载 ${fileName}（浏览器回退模式）`,
        });
      }
    } catch (err) {
      this.callbacks.onExportError({
        code: 'export.failed',
        message: err instanceof Error ? err.message : String(err),
      });
    }
  }

  private handleSharedBufferReceived(event: SharedBufferReceivedEvent): void {
    let buf: ArrayBuffer;
    try {
      buf = event.getBuffer();
    } catch (err) {
      this.callbacks.onRunError?.({
        source: 'sharedbufferreceived',
        message: err instanceof Error ? err.message : String(err),
      });
      return;
    }

    let meta: ScopeEnvelopeBufferMeta = {};
    if (typeof event.additionalData === 'string') {
      try {
        meta = JSON.parse(event.additionalData) as ScopeEnvelopeBufferMeta;
      } catch {
        meta = {};
      }
    } else if (event.additionalData && typeof event.additionalData === 'object') {
      meta = event.additionalData as ScopeEnvelopeBufferMeta;
    }

    const key = meta.scopeId;
    const previous = this.scopeBuffers.get(key);
    if ((meta.runId !== undefined && meta.runId !== this.activeRunId) ||
        (meta.verifiedPrefixD !== undefined && meta.verifiedPrefixD < this.activePrefix) ||
        (key !== undefined && !this.scopeRequests.has(key)) ||
        ((key !== undefined || meta.requestSeq !== undefined) && this.scopeRequests.get(key) !== meta.requestSeq) ||
        (previous?.generation !== undefined && meta.generation !== undefined && meta.generation <= previous.generation)) {
      this.releaseBuffer(buf);
      return;
    }
    try {
      const envelope = parseEnvelopeBuffer(buf);
      this.scopeBuffers.set(key, { buffer: buf, generation: meta.generation });
      this.callbacks.onEnvelopeReceived?.(envelope, meta, buf.byteLength);
      if (previous && previous.buffer !== buf) this.releaseBuffer(previous.buffer);
    } catch (err) {
      if (this.scopeBuffers.get(key)?.buffer === buf) {
        if (previous) this.scopeBuffers.set(key, previous);
        else this.scopeBuffers.delete(key);
      }
      this.releaseBuffer(buf);
      this.callbacks.onRunError?.({
        source: 'envelopeBuffer',
        diagnostics: [
          {
            code: 'envelope.parse_error',
            message: err instanceof Error ? err.message : String(err),
          },
        ],
      });
    }
  }

  private handleIncomingRaw(rawData: unknown): void {
    let msg: unknown = rawData;
    if (typeof rawData === 'string') {
      try {
        msg = JSON.parse(rawData);
      } catch (err) {
        this.callbacks.onFixtureError({
          source: 'ipc',
          diagnostics: [
            {
              code: 'ipc.parse_error',
              message: err instanceof Error ? err.message : String(err),
            },
          ],
        });
        return;
      }
    }

    if (!msg || typeof msg !== 'object') return;
    const envelope = msg as Partial<IpcEnvelope<unknown>>;
    if (envelope.protocolVersion && envelope.protocolVersion !== PROTOCOL_VERSION) {
      this.callbacks.onFixtureError({
        source: 'ipc',
        diagnostics: [
          {
            code: 'ipc.version_mismatch',
            message: `不支持的 protocolVersion "${envelope.protocolVersion}"（预期 "${PROTOCOL_VERSION}"）`,
          },
        ],
      });
      return;
    }

    switch (envelope.type) {
      case 'pcb.progress.v1':
      case 'pcb.result.v1':
        this.callbacks.onPcbMessage?.(envelope.type, envelope.payload);
        return;
      case 'circuit.sweepResult.v1': {
        const reply = envelope.payload as Record<string, unknown> | undefined;
        if (this.sweepRequest && reply?.requestId === this.sweepRequest.id) this.sweepRequest.finish(reply);
        return;
      }
      case 'circuit.compiled.v1': {
        const reply = envelope.payload as Record<string, unknown> | undefined;
        if (this.circuitRequest && reply?.requestId === this.circuitRequest.id) this.circuitRequest.finish(reply);
        return;
      }
      case 'project.upgraded.v1':
      case 'control.templateExported.v1':
      case 'circuit.templateExported.v1':
      case 'circuit.saved.v1':
      case 'control.saved.v1':
      case 'editorDraft.result.v1': {
        const reply = envelope.payload as Record<string, unknown> | undefined;
        if (this.fileRequest?.replyType === envelope.type && reply?.requestId === this.fileRequest.id) {
          this.fileRequest.finish(reply);
        }
        return;
      }
      case 'fixture.loaded':
      case 'fixture.load': {
        this.releaseActiveSharedBuffer();
        try {
          const payload = envelope.payload as Record<string, unknown> | undefined;
          if (
            envelope.type === 'fixture.load' &&
            payload &&
            typeof payload.fixtureId === 'string' &&
            !Array.isArray(payload.signals)
          ) {
            const id = payload.fixtureId;
            if (id === 'b0_buck' || id === 'v01_rc' || id === 'v01_rl') {
              const dataset = getBuiltinFixture(id);
              this.currentDataset = dataset;
              this.callbacks.onFixtureLoaded(dataset);
              return;
            }
          }
          const dataset = normalizeDatasetPayload(envelope.payload);
          this.currentDataset = dataset;
          this.callbacks.onFixtureLoaded(dataset);
        } catch (err) {
          this.callbacks.onFixtureError({
            source: 'fixture.loaded',
            diagnostics: [
              {
                code: 'fixture.normalize_error',
                message: err instanceof Error ? err.message : String(err),
              },
            ],
          });
        }
        break;
      }
      case 'run.loaded': {
        try {
          const payload = (envelope.payload ?? {}) as Record<string, unknown>;
          let dataset = normalizeDatasetPayload(payload);
          const runId = String(payload.runId ?? dataset.fixtureId);
          if (this.activeRunId !== runId) this.releaseActiveSharedBuffer();
          // 实时事件仅传新增部分。暂停、最终结果和回放仍按完整快照处理。
          if (typeof payload.eventOffset === 'number' && payload.eventOffset > 0) {
            if (this.activeRunId !== runId || this.currentDataset?.events.length !== payload.eventOffset) {
              throw new Error('实时事件序号不连续，请等待下一次完整记录。');
            }
            dataset = { ...dataset, events: this.currentDataset.events.concat(dataset.events) };
          }
          this.activeRunId = runId;
          this.activePrefix = Number(payload.verifiedPrefixD ?? 0);
          this.currentDataset = dataset;
          const tbRaw =
            payload.timeBounds && typeof payload.timeBounds === 'object'
              ? (payload.timeBounds as Record<string, unknown>)
              : undefined;
          const timeBounds =
            tbRaw && typeof tbRaw.minTime === 'number' && typeof tbRaw.maxTime === 'number'
              ? { minTime: tbRaw.minTime, maxTime: tbRaw.maxTime }
              : undefined;

          const meta: RunLoadedMetadata = {
            runId,
            engine: typeof payload.engine === 'string' ? payload.engine : undefined,
            study: payload.format === 'ddea.study-record/1' && payload.isComplete === true
              && payload.status === 'completed' ? payload.study as StudyRecord : undefined,
            format: String(payload.format ?? 'ddea.run/1'),
            sourcePath: String(payload.sourcePath ?? dataset.sourcePath ?? ''),
            status: String(payload.status ?? 'unknown'),
            terminationReason:
              typeof payload.terminationReason === 'string' ? payload.terminationReason : undefined,
            isComplete: Boolean(payload.isComplete),
            inferredCrash: Boolean(payload.inferredCrash),
            simulated: typeof payload.simulated === 'boolean' ? payload.simulated : undefined,
            hasWaveforms:
              typeof payload.hasWaveforms === 'boolean' ? payload.hasWaveforms : undefined,
            verifiedPrefixD: Number(payload.verifiedPrefixD ?? 0),
            lastCommitS: typeof payload.lastCommitS === 'number' ? payload.lastCommitS : null,
            hasGap: Boolean(payload.hasGap),
            firstGapBlockSeq:
              typeof payload.firstGapBlockSeq === 'number' ? payload.firstGapBlockSeq : undefined,
            hasPartialTail: Boolean(payload.hasPartialTail),
            diagnosticsPath:
              typeof payload.diagnosticsPath === 'string' ? payload.diagnosticsPath : undefined,
            diagnostics: Array.isArray(payload.diagnostics)
              ? (payload.diagnostics as DiagnosticItem[])
              : [],
            envelopeMode: payload.envelopeMode === 'shared_buffer' ? 'shared_buffer' : 'inline',
            timeBounds,
            metrics:
              payload.metrics && typeof payload.metrics === 'object'
                ? (payload.metrics as RunLoadedMetadata['metrics'])
                : undefined,
          };

          if (this.callbacks.onRunLoaded) {
            this.callbacks.onRunLoaded(dataset, meta);
          } else {
            this.callbacks.onFixtureLoaded(dataset);
          }
        } catch (err) {
          this.callbacks.onRunError?.({
            source: 'run.loaded',
            diagnostics: [
              {
                code: 'run.normalize_error',
                message: err instanceof Error ? err.message : String(err),
              },
            ],
          });
        }
        break;
      }
      case 'run.error': {
        const errPayload = (envelope.payload ?? {}) as HostFixtureErrorPayload;
        if (this.callbacks.onRunError) {
          this.callbacks.onRunError(errPayload);
        } else {
          this.callbacks.onFixtureError(errPayload);
        }
        break;
      }
      case 'shm.status': {
        this.callbacks.onShmStatus?.((envelope.payload ?? {}) as ShmStatusPayload);
        break;
      }
      case 'fixture.error': {
        this.callbacks.onFixtureError((envelope.payload ?? {}) as HostFixtureErrorPayload);
        break;
      }
      case 'export.completed': {
        this.callbacks.onExportCompleted((envelope.payload ?? {}) as HostExportCompletedPayload);
        break;
      }
      case 'export.error': {
        this.callbacks.onExportError((envelope.payload ?? {}) as HostExportErrorPayload);
        break;
      }
      // A3 Messages
      case 'project.loaded': {
        this.callbacks.onProjectLoaded?.((envelope.payload ?? {}) as ProjectLoadedPayload);
        break;
      }
      case 'project.saved': {
        this.callbacks.onProjectSaved?.((envelope.payload ?? {}) as ProjectSavedPayload);
        break;
      }
      case 'project.treeValidated': {
        this.callbacks.onProjectTreeValidated?.(
          (envelope.payload ?? {}) as ProjectTreeValidatedPayload,
        );
        break;
      }
      case 'project.externalDiff': {
        this.callbacks.onExternalDiff?.((envelope.payload ?? {}) as ExternalDiffPayload);
        break;
      }
      case 'cblock.headerGenerated': {
        this.callbacks.onCBlockHeaderGenerated?.(
          (envelope.payload ?? {}) as CBlockHeaderGeneratedPayload,
        );
        break;
      }
      case 'cblock.headerDiff': {
        this.callbacks.onCBlockHeaderDiff?.((envelope.payload ?? {}) as CBlockHeaderDiffPayload);
        break;
      }
      case 'tuning.result': {
        this.callbacks.onTuningResult?.((envelope.payload ?? {}) as TuningAnalyzeResult);
        break;
      }
      case 'trust.status': {
        this.callbacks.onTrustStatus?.((envelope.payload ?? {}) as TrustStatusPayload);
        break;
      }
      case 'job.status': {
        this.callbacks.onJobStatus?.((envelope.payload ?? {}) as JobStatusPayload);
        break;
      }
      case 'editor.peerOpened': {
        this.callbacks.onPeerOpened?.((envelope.payload ?? {}) as PeerOpenedPayload);
        break;
      }
      case 'editor.peerUnavailable': {
        this.callbacks.onPeerUnavailable?.((envelope.payload ?? {}) as PeerUnavailablePayload);
        break;
      }
      // A4 Messages
      case 'model.diffResult': {
        this.callbacks.onModelDiffResult?.((envelope.payload ?? {}) as ModelDiffReport);
        break;
      }
      case 'l2.shortWindowPreview': {
        this.callbacks.onL2ShortWindowPreview?.((envelope.payload ?? {}) as ShortWindowPreview);
        break;
      }
      case 'l2.result': {
        const raw = (envelope.payload ?? {}) as Record<string, unknown>;
        const rawDataset = raw.dataset;
        const normalizedDataset =
          rawDataset && typeof rawDataset === 'object'
            ? normalizeDatasetPayload(rawDataset, String(raw.runId ?? 'l2_short_window'))
            : {
                schemaVersion: '1.0',
                fixtureId: String(raw.runId ?? 'l2_short_window'),
                timescale: { timeUnit: 's', tickSeconds: 1e-9 },
                signals: [],
                events: [],
              };
        this.callbacks.onL2Result?.({
          ...(raw as unknown as L2ShortWindowResult),
          openLoopReplay: raw.openLoopReplay !== false,
          openLoopLabel:
            typeof raw.openLoopLabel === 'string' && raw.openLoopLabel.trim()
              ? raw.openLoopLabel
              : '开环重放（不向 L1 反馈）',
          dataset: normalizedDataset,
        });
        break;
      }
      case 'sweep.curveImported': {
        this.callbacks.onSweepCurveImported?.((envelope.payload ?? {}) as SweepCurveImportedPayload);
        break;
      }
      case 'sweep.overlayResult': {
        this.callbacks.onSweepOverlayResult?.((envelope.payload ?? {}) as SweepOverlayResult);
        break;
      }
      case 'batch.updated': {
        this.callbacks.onBatchUpdated?.((envelope.payload ?? {}) as BatchSummary);
        break;
      }
      case 'report.exported': {
        this.callbacks.onReportExported?.((envelope.payload ?? {}) as ReportExportedPayload);
        break;
      }
      case 'report.error': {
        this.callbacks.onReportError?.((envelope.payload ?? {}) as HostExportErrorPayload);
        break;
      }
      case 'cblock.buildResult': {
        this.callbacks.onCBlockBuildResult?.((envelope.payload ?? {}) as CBlockBuildResult);
        break;
      }
      default:
        break;
    }
  }
}

export function triggerBrowserDownload(filename: string, content: string, mimeType: string): void {
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  URL.revokeObjectURL(url);
}
