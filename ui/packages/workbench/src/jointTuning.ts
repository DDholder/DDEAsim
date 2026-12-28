import { buckStage, canonicalJson, type SchematicDocument } from '@ddea/canvas';
import type { CircuitCompileReport, HostTuningAnalyzeRequest, TuningAnalyzeResult } from './bridge.js';
import { circuitAnalysis } from './circuitAnalysis.js';
import { couplingIssue, couplingOf, jointDiagram, type Coupling } from './coupling.js';
import type { TuningEdit } from './controlTuning.js';
import { matchingL1Pi } from './tuningAdapter.js';

interface PlanAddress { path: string[]; componentId?: string; portId: string }
interface PlanRoute { from: PlanAddress; to: PlanAddress; transfer?: unknown }
interface PlanBlock {
  path: string[]; id: string; type: string; clockId: string;
  parameters: Record<string, unknown>;
}

export interface JointTarget {
  instanceId: string;
  controller: string;
  kind: 'PI' | 'PID';
  planDigest: string;
  controlDigest: string;
  reference: number;
  feedback: string;
  driver: string;
  c3: boolean;
  values: Record<string, number>;
  effective: Record<string, number>;
  design: Record<string, unknown>;
}

export type JointAnalysis = { target: JointTarget; error?: never } | { error: string; target?: never };

const only = <T,>(items: T[] | undefined) => items?.length === 1 ? items[0] : undefined;
const pathMatches = (path: string[], id: string) => path.length === 1 && path[0] === id;

function bindingSignature(config: Coupling) {
  const sorted = (items: unknown[]) => items.map(canonicalJson).sort();
  return canonicalJson({
    version: config.version, measurements: sorted(config.measurements), drivers: sorted(config.drivers),
    continuous: sorted(config.continuous ?? []),
  });
}

/** 从已编译的端口、有效参数与实际负反馈路径还原单路 Buck。不能按实例名、顺序或文件名推定它的角色。 */
export function jointAnalysis(doc: SchematicDocument, report?: CircuitCompileReport): JointAnalysis {
  const plan = report?.controlPlan;
  if (!report?.ok || !report.planDigest || !plan?.digest || !plan.ports || !plan.instances || !report.coupling) {
    return { error: '请先完成联合电路预检，确认控制实例、端口与测量绑定。' };
  }
  const config = couplingOf(doc);
  const frozen = couplingOf({ ...doc, experiment: { ...doc.experiment, coupling: report.coupling } });
  if (!config || couplingIssue(doc) || !frozen || bindingSignature(config) !== bindingSignature(frozen)) {
    return { error: '联合绑定已变化或不完整，请先复核当前电路。' };
  }
  const stage = buckStage(doc);
  const driver = only(config?.drivers);
  if (!stage || !driver || driver.id !== stage.gate.drive || config.continuous?.length || driver.mode !== 'synchronous') {
    return { error: '自动整定需要单路同步 PWM 和独立的 Buck 功率级。' };
  }
  const projected = jointDiagram(doc, plan.ports);
  const analysis = circuitAnalysis({
    ...projected, components: projected.components?.map(c => c.id === stage.gate.id ? { ...c, drive: driver.dutyPort } : c),
    experiment: { ...doc.experiment, switchFrequency: driver.frequency },
  });
  const plant = analysis.request?.plant;
  if (plant?.kind !== 'buckAverage') return { error: analysis.error ?? '未找到有效的 Buck 工作点。' };
  const routes = plan.routes as PlanRoute[];
  const source = (path: string[], portId: string, componentId?: string) => {
    const wire = only(routes.filter(r => r.to.componentId === componentId && r.to.portId === portId &&
      canonicalJson(r.to.path) === canonicalJson(path)));
    if (wire && !wire.transfer) return wire.from;
  };
  const output = source([], driver.dutyPort);
  const instance = output?.path.length === 1 && doc.instances?.find(item => item.instanceId === output.path[0]);
  if (!output || !instance || instance.fidelity !== 'L1' || doc.pathOverrides?.some(p => p.path === instance.instanceId)) {
    return { error: '占空比必须由唯一的 L1 控制实例驱动，且不能被路径覆盖遮蔽。' };
  }
  const id = instance.instanceId;
  const blocks = (plan.blocks as PlanBlock[]).filter(block => pathMatches(block.path, id));
  const upstream = (portId: string, blockId?: string) => {
    const address = source([id], portId, blockId);
    if (!address || !pathMatches(address.path, id) || address.portId !== 'out') return;
    return blocks.find(block => block.id === address.componentId);
  };
  const controller = upstream(output.portId);
  const sum = controller && upstream('in', controller.id);
  if (!controller || (controller.type !== 'PI' && controller.type !== 'PID') || sum?.type !== 'Sum' ||
      (sum.parameters.bias ?? 0) !== 0 ||
      routes.some(r => pathMatches(r.to.path, id) && r.to.componentId === controller.id && r.to.portId !== 'in')) {
    return { error: '未找到可直接整定的求和器与 PI 或滤波 PID 回路，请检查控制器接线、偏置与复位。' };
  }
  if (driver.enablePort) {
    const enable = source([], driver.enablePort);
    const enabled = enable && pathMatches(enable.path, id) && upstream(enable.portId);
    if (!enabled || enabled.type !== 'Constant' || enabled.parameters.value !== 1) return { error: '使能信号未固定为有效状态。' };
  }
  const inputs = routes.filter(r => pathMatches(r.to.path, id) && r.to.componentId === sum.id);
  const measurement = (sign: number) => {
    const wire = only(inputs.filter(r => {
      const weights = sum.parameters.weights as Record<string, number> | undefined;
      const index = Number(r.to.portId.slice(2)) - 1;
      const signs = sum.parameters.signs as number[] | undefined;
      return (weights?.[r.to.portId] ?? signs?.[index] ?? 1) === sign;
    }));
    if (!wire || wire.transfer || !pathMatches(wire.from.path, id) || wire.from.componentId) return;
    const root = source([id], wire.from.portId);
    if (root?.path.length === 0) return config.measurements.find(item => item.portId === root.portId);
  };
  const feedback = measurement(-1), reference = measurement(1);
  if (inputs.length !== 2 || feedback?.kind !== 'voltage' || feedback.p !== stage.coil.n || feedback.n !== '0' ||
      reference?.kind !== 'stimulus' || reference.changes?.length || reference.initial !== plant.duty * plant.vin) {
    return { error: '反馈极性、实际测点或恒定参考电压与 Buck 工作点不一致。' };
  }
  const task = only((plan.tasks as { path: string[]; clockId: string; period: number; phase: number }[])
    .filter(row => pathMatches(row.path, id) && row.clockId === controller.clockId));
  const p = controller.parameters;
  const c3 = p.realization === 'c3';
  if (!task || task.phase !== 0 || task.period !== 1 / driver.frequency || task.period !== analysis.request?.ts ||
      controller.clockId !== sum.clockId ||
      driver.initialDuty !== plant.duty || (p.bias ?? 0.5) !== plant.duty ||
      (p.initialIntegral ?? p.initial ?? 0) !== 0 || (p.initialFilter ?? 0) !== 0) {
    return { error: '采样周期、相位、初始状态或命令偏置与整定工作点不一致。' };
  }
  if (!c3 && controller.type === 'PID') return { error: '当前 PID 与 C3 的滤波时序不同，不能截断或替换微分支路。' };
  const effective = only((plan.instances as { path: string[]; parameters: Record<string, number> }[])
    .filter(item => pathMatches(item.path, id)))?.parameters;
  if (!effective || !['kp', 'ki', 'bias'].every(key => Number.isFinite(effective[key]) && effective[key] === p[key])) {
    return { error: '请在模板声明可覆盖的比例、积分与偏置参数。' };
  }
  const method = p.method as { kind: string; prewarpRadS?: number } | undefined;
  const values: Record<string, number> = { kp: effective.kp + (c3 ? 0 : effective.ki * task.period), ki: effective.ki };
  if (controller.type === 'PID') {
    values.kd = Number(p.kd);
    values.filterRadS = Number(p.filterRadS ?? p.nFilter);
  }
  const design = {
    format: 'ddea.buck-tuning/1', vin_v: plant.vin, l_h: plant.l, c_f: plant.c, load_ohm: plant.rLoad,
    switching_hz: driver.frequency, duty: plant.duty, limits: [p.min ?? p.lowerLimit ?? 0.05, p.max ?? p.upperLimit ?? 0.95],
    method: method?.kind ?? 'zoh', ...(method?.prewarpRadS && { prewarp_rad_s: method.prewarpRadS }),
    omega_rad_s: [10, 100, 300, 1000, 3000, 6000, 10000, 30000, 100000].filter(w => w < Math.PI / task.period),
    reference_step_v: 0.2, periods: 100, ticks_per_period: 100,
  };
  return { target: {
    planDigest: report.planDigest, controlDigest: plan.digest, driver: driver.id,
    controller: controller.id, instanceId: id, kind: controller.type, reference: reference.initial,
    feedback: `${feedback.p} − ${feedback.n}`, design, values, effective, c3,
  } };
}

export function jointDesign(target: JointTarget, values: Record<string, number>, grid?: number[]) {
  return {
    ...target.design, kp: values.kp, ki: values.ki,
    ...(target.kind === 'PID' && { derivative: { kd: values.kd, filter_rad_s: values.filterRadS } }),
    ...(grid && { omega_rad_s: grid }),
  };
}

export function jointPreview(target: JointTarget, request: HostTuningAnalyzeRequest, result: TuningAnalyzeResult):
    { edit: TuningEdit; error?: never } | { error: string; edit?: never } {
  const design = request.buckDesign;
  const analysis = result.buckAnalysis;
  const trace = analysis?.trace as { linearization_valid: boolean }[] | undefined;
  if (!design || !request.requestId || !result.parameterVersion || !result.buckOperatingPoint?.ccm ||
      !(result.buckOperatingPoint.valleyCurrentA > 0) || canonicalJson(analysis?.design) !== canonicalJson(design) ||
      !Array.isArray(trace) || trace.length !== design.periods || trace.some(row => row.linearization_valid !== true)) {
    return { error: '整定反馈已过期、丢失或进入限幅，不能自动应用。' };
  }
  const derivative = design.derivative as { kd: number; filter_rad_s: number } | undefined;
  const candidate = { kp: Number(design.kp), ki: Number(design.ki), kd: Number(derivative?.kd), filterRadS: Number(derivative?.filter_rad_s) };
  if ((target.kind === 'PID') !== !!derivative ||
      canonicalJson(jointDesign(target, candidate, design.omega_rad_s as number[])) !== canonicalJson(design)) {
    return { error: '控制器类型、离散方法或功率级不匹配。不能截断 PID。' };
  }
  const patch: Record<string, number> = {};
  if (target.c3) {
    patch.kp = candidate.kp;
    patch.ki = candidate.ki;
    if (derivative) {
      for (const key of ['kd', 'filterRadS'] as const) {
        if (candidate[key] === target.values[key]) continue;
        const field = key === 'filterRadS' && 'nFilter' in target.effective ? 'nFilter' : key;
        if (!(field in target.effective)) return { error: '模板未开放所选微分或滤波参数覆盖，已保留原始 PID。' };
        patch[field] = candidate[key];
      }
    }
  } else {
    const pi = matchingL1Pi(design, result);
    if (!pi) return { error: '当前工作点、限幅或采样时序无法映射到逐拍 PI。' };
    if (pi.bias !== target.effective.bias || pi.ki !== candidate.ki ||
        Math.abs(pi.kp - (candidate.kp - candidate.ki / Number(design.switching_hz))) > 1e-12) {
      return { error: '宿主返回的逐拍 PI 与本次 C3 等效增益不一致。' };
    }
    Object.assign(patch, { kp: pi.kp, ki: pi.ki, bias: pi.bias });
  }
  if (!Object.values(patch).every(Number.isFinite)) return { error: '整定结果包含无效参数。' };
  if (Object.entries(patch).every(([key, value]) => value === target.effective[key])) return { error: '整定参数与当前有效值一致。' };
  return { edit: {
    requestId: request.requestId, parameterVersion: result.parameterVersion, target: target.instanceId,
    kind: 'joint', patch, before: target.effective,
  } };
}
