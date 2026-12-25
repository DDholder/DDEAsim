export type ProjectKind = 'circuit' | 'control';

export type PortDirection = 'input' | 'output' | 'inout';

export type PortKind = 'signal' | 'trigger' | 'physical';

export type PortDtype = 'double' | 'float' | 'int32_t' | 'uint8_t';

export type FidelityLevel = 'L0' | 'L1' | 'L2';

export type ParasiticPolicy = 'keep' | 'open' | 'short';

export interface L2Parasitics {
  lGateH?: number;
  lDrainH?: number;
  lSourceH?: number;
  cGsF?: number;
  cGdF?: number;
  cDsF?: number;
}

export interface L2DeviceConfig {
  subckt?: string;
  pinMap?: Record<string, string>;
  driveRef?: string;
  rgOnOhm?: number;
  rgOffOhm?: number;
  vgsOnV?: number;
  vgsOffV?: number;
  tempC?: number;
  parasiticPolicy?: ParasiticPolicy;
  parasitics?: L2Parasitics;
}

export type PortSide = 'left' | 'right' | 'top' | 'bottom';

export interface Point {
  x: number;
  y: number;
}

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ClockSpec {
  clockId: string;
  period: number;
  phase?: number;
  name?: string;
}

export interface PortDecl {
  portId: string;
  name: string;
  direction: PortDirection;
  kind: PortKind;
  dtype: PortDtype;
  width: number;
  unit: string;
  clockId: string;
  directInputs?: string[];
}

export interface ParameterDecl {
  parameterId: string;
  default: number;
  min?: number;
  max?: number;
  unit: string;
  visible?: boolean;
  structural?: boolean;
}

export interface InstanceDecl {
  instanceId: string;
  targetProjectId: string;
  relativePath: string;
  interfaceVersion: string;
  fidelity?: FidelityLevel;
  overrides?: Record<string, number>;
  /** Optional port summary cached from resolved template for rendering/validation. */
  ports?: PortDecl[];
}

export interface PathOverrideDecl {
  path: string;
  overrides?: Record<string, number>;
  fidelity?: FidelityLevel;
}

export interface ProbeTarget {
  instanceId?: string;
  componentId?: string;
  signal?: string;
}

export interface ProbeDecl {
  probeId: string;
  name: string;
  unit: string;
  dtype: PortDtype;
  policy?: string;
  side?: 'left' | 'right';
  target?: ProbeTarget;
}

export interface ConnectionEndpoint {
  /** 'self' for root project ports, an instanceId, or a componentId on the canvas. */
  instanceId: string;
  portId: string;
  /** Optional explicit componentId when instanceId is 'self' or omitted in legacy editors. */
  componentId?: string;
}

export interface ConnectionDecl {
  id?: string;
  from: ConnectionEndpoint;
  to: ConnectionEndpoint;
  netName?: string;
  /** Optional label for display */
  label?: string;
}

export interface CBlockPortEntry {
  id: string;
  dtype: PortDtype;
  width: number;
  unit?: string;
  clockId?: string;
  directInputs?: string[];
}

export interface CBlockSpec {
  blockName: string;
  params?: CBlockPortEntry[];
  inputs?: CBlockPortEntry[];
  outputs?: CBlockPortEntry[];
  state?: CBlockPortEntry[];
  sources?: string[];
}

export interface ComponentDecl {
  id: string;
  type: string;
  /** Circuit terminal node bindings (e.g. buck.ddec uses p, n, drive, model) */
  p?: string;
  n?: string;
  gnd?: string;
  drive?: string;
  model?: string;
  l2Model?: string;
  l2Config?: L2DeviceConfig;
  value?: number;
  /** Control block parameters or arbitrary component properties */
  clockId?: string;
  directInputs?: string[];
  ports?: PortDecl[];
  cblock?: CBlockSpec;
  [key: string]: unknown;
}

export interface ResourceDecl {
  relativePath: string;
  restricted?: boolean;
  sha256?: string;
}

export interface ExperimentRootAlias {
  targetProjectId: string;
  relativePath: string;
  interfaceVersion: string;
}

export interface NodePlacement {
  x: number;
  y: number;
  rotation?: number;
  width?: number;
  height?: number;
}

export interface WireViewLayout {
  waypoints: Point[];
  /** 测量支线的抽头位置，仅用于在原信号路径上定位，不改变连接端点。 */
  tap?: Point;
}

export interface ViewportState {
  panX: number;
  panY: number;
  zoom: number;
}

export interface CanvasViewState {
  viewport: ViewportState;
  components: Record<string, NodePlacement>;
  instances: Record<string, NodePlacement>;
  ports: Record<string, NodePlacement>;
  wires: Record<string, WireViewLayout>;
  gridSize?: number;
  snapToGrid?: boolean;
  dockLayout?: unknown;
  instruments?: { components: ComponentDecl[]; connections: ConnectionDecl[] };
  buckDrive?: { source?: string | null; gate?: boolean; sample?: boolean; feedback?: boolean; command?: boolean };
}

export interface SchematicDocument {
  schemaVersion: string;
  interfaceVersion: string;
  projectId: string;
  kind: ProjectKind;
  clocks?: ClockSpec[];
  ports: PortDecl[];
  parameters?: ParameterDecl[];
  components?: ComponentDecl[];
  instances?: InstanceDecl[];
  pathOverrides?: PathOverrideDecl[];
  connections?: ConnectionDecl[];
  probes?: ProbeDecl[];
  resources?: ResourceDecl[];
  experiment?: Record<string, unknown>;
  experimentRoot?: ExperimentRootAlias;
  view?: CanvasViewState;
  [key: string]: unknown;
}

export type DiagnosticSeverity = 'error' | 'warning' | 'info';

export interface CanvasDiagnostic {
  severity: DiagnosticSeverity;
  code: string;
  pointer: string;
  message: string;
  componentIds?: string[];
  connectionIds?: string[];
  netId?: string;
  cyclePath?: string[];
  suggestion?: string;
}

export interface ElectricalTerminalRef {
  nodeId: string;
  componentId: string;
  pinId: string;
  isGroundPin?: boolean;
  isProbePin?: boolean;
}

export interface ElectricalNet {
  netId: string;
  isGround: boolean;
  nodeNames: string[];
  terminals: ElectricalTerminalRef[];
  connectionIds: string[];
}

export interface CircuitValidationResult {
  valid: boolean;
  nets: ElectricalNet[];
  diagnostics: CanvasDiagnostic[];
  /** Map from componentId.pinId or nodeName -> resolved netId */
  terminalToNet: Record<string, string>;
  /** Set of netIds involved in voltage loops */
  voltageLoopNetIds: string[];
  /** Set of componentIds involved in errors */
  errorComponentIds: string[];
  /** Set of connectionIds involved in errors */
  errorConnectionIds: string[];
}

export interface ClockBadgeInfo {
  clockId: string;
  periodS: number | null;
  freqHz: number | null;
  label: string;
  color: string;
  isContinuous: boolean;
}

export interface AlgebraicLoopInfo {
  id: string;
  nodes: string[];
  cyclePath: string[];
  edgeIds: string[];
  hasIsr: boolean;
  hasNonlinear: boolean;
  singular: boolean;
  determinant?: number;
  solution?: Record<string, number>;
}

export interface ControlValidationResult {
  valid: boolean;
  diagnostics: CanvasDiagnostic[];
  clockBadges: Record<string, ClockBadgeInfo>;
  nodeClockBadges: Record<string, ClockBadgeInfo[]>;
  algebraicLoops: AlgebraicLoopInfo[];
  loopNodeIds: string[];
  loopEdgeIds: string[];
  errorNodeIds: string[];
  errorConnectionIds: string[];
}

export interface SchematicValidationResult {
  kind: ProjectKind;
  valid: boolean;
  diagnostics: CanvasDiagnostic[];
  circuit?: CircuitValidationResult;
  control?: ControlValidationResult;
}

export interface ResolvedPortInstance {
  ownerKind: 'component' | 'instance' | 'projectPort';
  ownerId: string;
  port: PortDecl;
  side: PortSide;
  localOffset: Point;
}

export interface TuningTransferFnSpec {
  num: number[];
  den: number[];
}

export interface TuningBuckPlantSpec {
  vin: number;
  l: number;
  c: number;
  rLoad: number;
  duty?: number;
  ccm?: boolean;
}

export interface TuningControllerSpec {
  type: 'PI' | 'PID' | 'Gain' | 'TransferFn';
  kp?: number;
  ki?: number;
  kd?: number;
  nFilter?: number;
  gain?: number;
  num?: number[];
  den?: number[];
}

export interface TuningAlgebraicNodeSpec {
  id: string;
  kind: 'gain' | 'sum' | 'unit_delay' | 'isr' | 'nonlinear' | 'transfer_fn' | 'pi' | 'pid' | 'hold';
  gain?: number;
  bias?: number;
  directInputs: string[];
  inputs?: { sourceId: string; weight?: number }[];
}

export interface TuningAnalyzeRequest {
  plantKind: 'first_order' | 'buck_average' | 'transfer_fn';
  firstOrder?: { gain: number; tau: number };
  buckPlant?: TuningBuckPlantSpec;
  transferFn?: TuningTransferFnSpec;
  controller?: TuningControllerSpec;
  method: 'zoh' | 'tustin';
  sampleTimeS: number;
  prewarpRadS?: number;
  freqMinRadS?: number;
  freqMaxRadS?: number;
  points?: number;
  clocks?: { clockId: string; periodS: number; windowS?: number }[];
  algebraicNodes?: TuningAlgebraicNodeSpec[];
}

export interface TuningCompileResult {
  request: TuningAnalyzeRequest | null;
  diagnostics: CanvasDiagnostic[];
  selectedNodeIds: string[];
}
