import { buckStage, canonicalJson, computeModelDigest, type ComponentDecl, type SchematicDocument } from '@ddea/canvas';
import type {
  HostDiscretizationMethod, HostTimingConfig, HostTuningAnalyzeRequest, LoopEdge, LoopSelection, TuningAnalyzeResult,
} from './bridge.js';
import { circuitAnalysis } from './circuitAnalysis.js';
import { controlDiagram, isUnifiedControl } from './controlInspection.js';
import { matchingL1Pi } from './tuningAdapter.js';
import { jointPreview, type JointTarget } from './jointTuning.js';
import { isCoupled } from './coupling.js';

const plantTypes = ['TransferFn', 'TransferFunction', 'StateSpace', 'BuckAveragePlant'];
const controllerTypes = ['PI', 'PID', 'Gain', 'TransferFn', 'TransferFunction', 'StateSpace'];

function inputGain(part: ComponentDecl, port: string): number {
  if (part.type !== 'Sum') return 1;
  const weights = part.weights as Record<string, unknown> | undefined;
  const index = /^in([1-9]\d*)$/.exec(port);
  const legacy = Array.isArray(part.signs) && index ? part.signs[Number(index[1]) - 1] : undefined;
  const gain = weights?.[port] ?? legacy ?? 1;
  return typeof gain === 'number' ? gain : NaN;
}

export function edgeKey(edge: LoopEdge): string {
  return JSON.stringify([edge.from, edge.fromPort, edge.to, edge.toPort]);
}

/** 只使用实际接线。排序消除元件放置次序和支路绘制顺序的影响。 */
export function controlLoopGraph(doc: SchematicDocument) {
  const parts = (doc.kind === 'control' ? doc.components ?? [] : []).filter(part => part.type !== 'Scope')
    .sort((a, b) => a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
  const byId = new Map(parts.map(part => [part.id, part]));
  const edges: LoopEdge[] = [];
  for (const wire of controlDiagram(doc).connections ?? []) {
    const from = wire.from.componentId ?? wire.from.instanceId;
    const to = wire.to.componentId ?? wire.to.instanceId;
    const target = byId.get(to);
    if (!target || !byId.has(from)) continue;
    edges.push({ from, fromPort: wire.from.portId, to, toPort: wire.to.portId, gain: inputGain(target, wire.to.portId) });
  }
  edges.sort((a, b) => edgeKey(a) < edgeKey(b) ? -1 : edgeKey(a) > edgeKey(b) ? 1 : 0);
  return {
    parts, byId, edges,
    plants: parts.filter(part => plantTypes.includes(part.type)),
    controllers: parts.filter(part => controllerTypes.includes(part.type)),
  };
}
type Graph = ReturnType<typeof controlLoopGraph>;

function unique<T>(choices: T[]) {
  return choices.length === 1 ? choices[0] : undefined;
}

export function initialLoopSelection(graph: Graph, selectedIds: readonly string[]): LoopSelection {
  const pick = (choices: ComponentDecl[]) => (unique(choices.filter(part => selectedIds.includes(part.id))) ?? unique(choices))?.id ?? '';
  // 多环不能按数组顺序猜断环点。仅自动选择唯一的负反馈返回线。
  const feedback = unique(graph.edges.filter(edge => edge.gain < 0));
  const plantId = pick(graph.plants);
  const controllers = graph.controllers.filter(part => part.id !== plantId);
  return {
    plantId, controllerId: pick(controllers),
    injectionId: feedback?.to ?? '', returnId: feedback?.from ?? '',
  };
}

export function controllerParameters(part: ComponentDecl) {
  if (part.type === 'Gain') return { gain: Number(part.gain ?? 1) } as Record<string, number>;
  if (part.type !== 'PI' && part.type !== 'PID') return {} as Record<string, number>;
  const values: Record<string, number> = { kp: Number(part.kp ?? 0.01), ki: Number(part.ki ?? 10), bias: Number(part.bias ?? 0.5) };
  if (part.type === 'PID') {
    values.kd = Number(part.kd ?? 0);
    const key = part.nFilter !== undefined && part.filterRadS === undefined ? 'nFilter' : 'filterRadS';
    values[key] = Number(part[key] ?? 1000);
  }
  return values;
}

function reachable(edges: LoopEdge[], start: string, reverse: boolean) {
  const links = new Map<string, string[]>();
  for (const edge of edges) {
    if (edge.gain === 0) continue;
    const from = reverse ? edge.to : edge.from;
    if (!links.has(from)) links.set(from, []);
    links.get(from)!.push(reverse ? edge.from : edge.to);
  }
  const visited = new Set([start]);
  for (const id of visited) for (const next of links.get(id) ?? []) visited.add(next);
  return visited;
}

interface Options {
  requestId: string;
  draft?: Record<string, string>;
  timing?: HostTimingConfig;
}

type Compiled = { error: string; request?: never } | { error?: never; request: HostTuningAnalyzeRequest };

/** 仅对选中的控制器应用整定草稿。宿主负责从原图提取环路和验证线性化条件。 */
export function compileControlLoop(doc: SchematicDocument, graph: Graph, selection: LoopSelection, options: Options): Compiled {
  const { plantId, controllerId, injectionId, returnId } = selection;
  if (!graph.plants.length) return { error: '当前控制图中没有可分析的被控对象。请添加传递函数、状态空间或 Buck 平均模型。' };
  if (graph.byId.size !== graph.parts.length) return { error: '控制图中有重复的元件标识，无法定位实际环路。' };
  const controller = graph.controllers.find(part => part.id === controllerId);
  if (!controller || controllerId === plantId || !graph.plants.some(part => part.id === plantId)) {
    return { error: '请明确选择实际被控对象和独立的控制器。' };
  }
  const cut = unique(graph.edges.filter(edge => edge.from === returnId && edge.to === injectionId));
  if (!cut || cut.gain === 0) return { error: '请选择唯一的非零返回点 → 注入点接线。并行同端点接线无法唯一断环。' };
  const edges = graph.edges.filter(edge => edge !== cut);
  const forward = reachable(edges, injectionId, false);
  const back = reachable(edges, returnId, true);
  if (![plantId, controllerId].every(id => forward.has(id) && back.has(id))) {
    return { error: '断环后，从注入点到返回点的有向路径必须经过所选对象和控制器。请检查接线。' };
  }
  const clockId = controller.clockId ?? unique(doc.clocks ?? [])?.clockId;
  const clock = unique(doc.clocks?.filter(item => item.clockId === clockId) ?? []);
  const phaseS = clock?.phase ?? 0;
  if (!clock || !Number.isFinite(clock.period) || clock.period <= 0 || !Number.isFinite(phaseS) || phaseS < 0 || phaseS >= clock.period) {
    return { error: '请为控制器绑定唯一时钟，周期须为正数，采样相位应在零到周期之间且小于周期。' };
  }
  if (graph.edges.some(edge => !Number.isFinite(edge.gain))) return { error: '求和器的输入权重必须是有限数值。' };
  if (Object.values(options.timing ?? {}).some(term => term.kind !== 'none' && (!Number.isFinite(term.seconds) || term.seconds < 0))) {
    return { error: '等效延迟必须是非负有限秒数。' };
  }
  const params = controllerParameters(controller);
  const changed: Record<string, number> = {};
  for (const [key, value] of Object.entries(options.draft ?? {})) {
    if (!Object.hasOwn(params, key) || !value.trim() || !Number.isFinite(Number(value))) return { error: '请填写与控制器匹配的有限数值。' };
    if (Number(value) !== params[key]) changed[key] = Number(value);
  }
  if (controller.type === 'PID' && !(Number(changed.filterRadS ?? changed.nFilter ?? params.filterRadS ?? params.nFilter) > 0)) {
    return { error: 'PID 的滤波角频率必须大于零。' };
  }
  if (controller.realization === 'c3') {
    const min = Number(controller.min ?? controller.lowerLimit ?? 0.05);
    const max = Number(controller.max ?? controller.upperLimit ?? 0.95);
    const bias = changed.bias ?? params.bias;
    if (!(0 <= min && min < max && max <= 1 && min <= bias && bias <= max)) {
      return { error: 'C3 控制器的偏置必须在有效限幅范围内。' };
    }
  }
  const method: HostDiscretizationMethod = (controller.method as HostDiscretizationMethod | undefined) ?? { kind: 'zoh' };
  const blocks = graph.parts.map(({ id, type: kind, ports: _, ...original }) => ({
    id, kind, params: {
      clockId, ...original, ...(id === controllerId && changed),
    },
  }));
  return { request: {
    format: 'ddea.control-loop/1', requestId: options.requestId, blocks, edges: graph.edges, loopSelection: selection,
    clockId, ts: clock.period, phaseS, method, ...(options.timing && { timing: options.timing }),
    omegaRadS: Array.from({ length: 121 }, (_, i) => 10 ** (i / 20)),
  } };
}

export interface TuningEdit {
  requestId: string;
  parameterVersion: string;
  target: string;
  kind: 'component' | 'instance' | 'joint';
  before: Record<string, number | undefined>;
  patch: Record<string, number>;
}

type Preview = { error: string; edit?: never } | { error?: never; edit: TuningEdit };

export function tuningPreview(doc: SchematicDocument, request: HostTuningAnalyzeRequest, result: TuningAnalyzeResult, digest: string, joint?: JointTarget): Preview {
  if (digest !== computeModelDigest(doc)) return { error: '画布模型已变化，请重新分析。' };
  const { requestId } = request;
  const { parameterVersion } = result;
  if (!requestId || !parameterVersion || requestId !== result.requestId || result.ok !== true) {
    return { error: '分析结果缺少匹配的参数版本，请重新分析。' };
  }
  if (result.buckOperatingPoint && !result.buckOperatingPoint.ccm) return { error: 'DCM 工作点不支持自动应用。' };
  if (isCoupled(doc)) return joint ? jointPreview(joint, request, result) : { error: '请从当前联合实例分析，示例参数不能直接应用。' };
  if (request.buckDesign) {
    if (request.buckDesign.derivative) return { error: 'PID 包含微分与滤波参数，不能截断为 L1 PI。' };
    const pi = matchingL1Pi(request.buckDesign, result);
    const instance = unique(doc.instances ?? []);
    const op = result.buckOperatingPoint;
    if (!instance || !pi || !op || !Object.values(pi).every(Number.isFinite) || !op.ccm || !(op.valleyCurrentA > 0)) {
      return { error: '请打开兼容的单一 L1 PI 闭环电路，并确认当前工作点为 CCM。' };
    }
    const analysis = circuitAnalysis(doc);
    if (analysis.error) return { error: analysis.error };
    const plant = analysis.request?.plant;
    const feedback = doc.experiment?.feedback as { p: string; n: string } | undefined;
    if (plant?.kind !== 'buckAverage' || !(['l', 'c', 'vin', 'rLoad', 'switchingHz', 'duty'] as const).every(key => plant[key] === op[key]) ||
      analysis.request?.ts !== 1 / op.switchingHz || op.duty !== pi.bias ||
      (feedback && (feedback.p !== buckStage(doc)?.coil.n || feedback.n !== '0'))) {
      return { error: '目标电路的功率级、反馈点、采样周期或偏置与分析工作点不一致，已阻止自动应用。' };
    }
    const { kp, ki, bias } = instance.overrides ?? {};
    return { edit: { requestId, parameterVersion, target: instance.instanceId, kind: 'instance',
      before: { kp, ki, bias }, patch: { kp: pi.kp, ki: pi.ki, bias: pi.bias } } };
  }
  const selection = request.loopSelection;
  if (!isUnifiedControl(doc) || !selection || canonicalJson(result.loopSelection) !== canonicalJson(selection) || !result.responses) {
    return { error: '请在独立控制实验中分析当前选定的环路。' };
  }
  const target = selection.controllerId;
  const block = request.blocks?.find(part => part.id === target);
  const original = doc.components?.find(part => part.id === target);
  if (!original || !block || original.type !== block.kind || !controllerTypes.includes(block.kind) ||
      !result.pathIds?.includes(target) || !result.pathIds.includes(selection.plantId)) {
    return { error: '控制器类型或环路目标不匹配，已阻止自动应用。' };
  }
  const before = controllerParameters(original);
  const patch: Record<string, number> = {};
  for (const [key, initial] of Object.entries(before)) {
    const value = block.params[key];
    if (typeof value === 'number' && value !== initial && Number.isFinite(value)) patch[key] = value;
  }
  const checked = compileControlLoop(doc, controlLoopGraph(doc), selection, {
    requestId, timing: request.timing, draft: Object.fromEntries(Object.entries(patch).map(([key, value]) => [key, String(value)])),
  });
  if (!checked.request || canonicalJson(checked.request) !== canonicalJson(request)) {
    return { error: '控制器参数、接线或时钟已变化，请重新分析。' };
  }
  if (!Object.keys(patch).length) return { error: '参数与当前控制器一致。可调整增益后重新分析。' };
  return { edit: { requestId, parameterVersion, target, kind: 'component', before, patch } };
}
