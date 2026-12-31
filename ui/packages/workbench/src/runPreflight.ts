import type { SchematicDocument } from '@ddea/canvas';
import type { DeviceSolveRequest } from './bridge.js';
import type { SimulationLevel } from './simulation.js';
import { incompleteWiring, voltageObservations } from './measurements.js';
import { isCircuitL1 } from './circuitExperiment.js';
import { couplingIssue } from './coupling.js';
import { controlRunProblem, isUnifiedControl } from './controlInspection.js';

export interface RunPreflightInput {
  doc: SchematicDocument;
  local: boolean;
  level: SimulationLevel;
  deviceKind: DeviceSolveRequest['kind'];
  deviceSpec: DeviceSolveRequest | string;
  hostAvailable: boolean;
  projectLoaded: boolean;
  trustGranted: boolean;
  dirty: boolean;
  driveProblem?: string;
  loadProblem?: string;
  analysisError?: string;
  reasons: readonly string[];
}

/** 按实际发起的任务选择校验。独立双脉冲不消费 L1 回路，但仍需桌面宿主、已保存的模型和原生授权。 */
export function runPreflight(input: RunPreflightInput): string | undefined {
  const { doc, level, deviceKind, deviceSpec, driveProblem, loadProblem } = input;
  const independent = level === 'L2' && deviceKind === 'dpt';
  const control = controlRunProblem(doc, input.local);
  if (control) return control;
  if (isUnifiedControl(doc)) {
    if (!input.hostAvailable) return '独立控制实验需要桌面工作台。';
    return input.reasons[0];
  }
  if (!independent && doc.view?.openNets?.length) {
    return driveProblem || '电气线已断开，可接入新元件或接回断点。';
  }
  if (input.local) return;
  if (isCircuitL1(doc) && level === 'L1') {
    if (!input.hostAvailable) return '电路仿真需要桌面工作台。';
    return driveProblem || loadProblem || couplingIssue(doc) || incompleteWiring(doc) || input.reasons[0];
  }
  if (doc.kind === 'control' && !doc.experiment) return '这是工程模板。请返回组合工程，或新建控制图运行信号源。';
  if (!input.hostAvailable || !input.projectLoaded) return '请在桌面工作台打开工程，或新建控制图进行本地仿真。';
  if (!independent && (driveProblem || loadProblem)) return driveProblem || loadProblem;
  if (level === 'L0') return input.analysisError;

  if (level === 'L2') {
    if (input.dirty) return '请先保存模型修改，再授予原生信任。';
    if (!input.trustGranted) return '确认工程及器件模型可信后，请点击工具栏的「授予原生信任」。';
    if (typeof deviceSpec === 'string') return deviceSpec;
    if (independent) return;
    if (isCircuitL1(doc)) {
      if (doc.experiment?.wiringVersion !== 2 || !deviceSpec.continuousWindow) return '通用电路短窗需要 V2 接线和有效的 L1 提交区间。';
      return couplingIssue(doc) || incompleteWiring(doc) || input.reasons[0];
    }
  }
  if (!doc.experiment) return '当前模板不含实验，请返回组合工程运行。';
  const reason = input.reasons.join('；') || undefined;
  if (reason || level !== 'L1') return reason;
  const incomplete = incompleteWiring(doc);
  if (incomplete) return incomplete;
  try {
    voltageObservations(doc);
  } catch (error) {
    return error instanceof Error ? error.message : '请检查电压表接线。';
  }
}
