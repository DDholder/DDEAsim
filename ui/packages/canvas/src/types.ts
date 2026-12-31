import type { RouteGraph } from './routeGraph.js';

export type ProjectKind = 'circuit' | 'control';

export type PortDirection = 'input' | 'output' | 'inout';

export type PortKind = 'signal' | 'trigger' | 'physical';

export type PortDtype = 'double' | 'float' | 'int32_t' | 'uint8_t' | 'bool';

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
  reentrant?: boolean;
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
  /** 栅极的电气节点，与旧驱动标识 drive 独立。 */
  gate?: string;
  drive?: string;
  /** 可变电阻的源标识；画布通过显式信号线编辑。 */
  resistanceSource?: string;
  model?: string;
  /** L1 基础元件。省略时使用理想模型，工程参数统一使用 SI 单位。 */
  modelLevel?: 'ideal' | 'engineering';
  dcr?: number;
  esr?: number;
  esl?: number;
  leakageResistance?: number;
  internalResistance?: number;
  saturationVoltage?: number;
  onResistance?: number;
  offConductance?: number;
  forwardVoltage?: number;
  bodyResistance?: number;
  /** 固定工作温度（℃）。表列按温度线性插值，覆盖同名工程常量。 */
  temperatureC?: number;
  temperatureCurve?: Array<{ temperatureC: number } & Partial<Pick<ComponentDecl,
    'dcr' | 'saturationVoltage' | 'onResistance' | 'offConductance' | 'forwardVoltage' | 'bodyResistance'>>>;
  /** 普通电阻与可变电阻默认计入输出负载。 */
  powerRole?: 'load' | 'loss';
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
  /** 展开由元件求解直接获得的数值端口。 */
  showMeasurements?: boolean;
  x: number;
  y: number;
  rotation?: number;
  width?: number;
  height?: number;
}

export interface WireViewLayout {
  waypoints: Point[];
  /** 电气、数值或测量支线的接点。实际连通关系仍由端点决定。 */
  tap?: Point;
}

/** 不含手动折点的母线和引线。仅在同一组端子、接线和位置仍然匹配时复用。 */
export interface NetRouteLayout {
  signature: string;
  branches: Point[][];
  rail: boolean;
  ground?: Point;
}

export interface ViewportState {
  panX: number;
  panY: number;
  zoom: number;
}

/** 旧工程的显式接口绑定。编辑图不显示根端口时仍保留实际端口标识。 */
export interface LegacyControllerInterface {
  id: string;
  feedback: string;
  command: string;
  input: string;
  output: string;
}

export interface CanvasViewState {
  /** 保存导入模板的端口摘要，供工程树尚未展开时绘制实例。 */
  instancePorts?: Record<string, PortDecl[]>;
  /** 标签和短线保留编辑几何。运行模型只包含展开后的原生连线、端口与节点。 */
  networkTags?: {
    components: ComponentDecl[];
    connections: ConnectionDecl[];
    generated: string[];
    ports: string[];
    pins: { id: string; pin: string; original?: string; resolved: string }[];
    bindings: { instanceId: string; portId: string; original?: string; resolved: string }[];
    issue?: string;
  };
  viewport: ViewportState;
  components: Record<string, NodePlacement>;
  instances: Record<string, NodePlacement>;
  ports: Record<string, NodePlacement>;
  wires: Record<string, WireViewLayout>;
  netRoutes?: Record<string, NetRouteLayout>;
  /** 统一路由布局，按模型签名复用；不参与电气并网和模型摘要。 */
  routeGraphs?: Record<string, RouteGraph>;
  gridSize?: number;
  snapToGrid?: boolean;
  dockLayout?: unknown;
  /** 已绑定到物理节点的支路在画布上实际接到的同网端子。 */
  terminalLinks?: ConnectionDecl[];
  /** 断线中的电气网络草稿，重接后清除，不能直接用于原生求解。 */
  openNets?: import('./wireSegments.js').WireGraph[];
  /** 改接时拆分出的节点及其原节点。仅用于识别未接完的编辑图，实际连接取自 p/n。 */
  splitNodes?: Record<string, string>;
  /** 编辑中附加的电压源、栅极等电气连接；不改变原生工程的字段。 */
  voltageLinks?: ConnectionDecl[];
  instruments?: { components: ComponentDecl[]; connections: ConnectionDecl[] };
  /** 旧控制器的接线已转换为显式元件。删除元件后不再自动补回。 */
  controllerWiring?: 1 | LegacyControllerInterface;
  buckDrive?: {
    /** 正在驱动开关的库 PWM，缺省为内置 BuckPWM。 */
    pwm?: string;
    /** 库 PWM 接管驱动时，保留内置 BuckPWM 的独立输入。 */
    standby?: string | null;
    standbyHz?: number;
    standbyVoltage?: number;
    source?: string | null;
    gate?: boolean;
    ref?: boolean;
    sample?: boolean;
    feedback?: boolean;
    command?: boolean;
  };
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

/** 编辑期的端口分类，不随工程的 PortDecl 序列化。 */
export type PortClassification =
  | { domain: 'electrical'; role: 'terminal' }
  | { domain: 'numeric'; role: 'signal' | 'trigger' | 'measurement' };

export type ResolvedPortInstance = PortClassification & {
  ownerKind: 'component' | 'instance' | 'projectPort';
  ownerId: string;
  port: PortDecl;
  side: PortSide;
  localOffset: Point;
};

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
