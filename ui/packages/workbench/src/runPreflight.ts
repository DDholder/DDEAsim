import { buckStage, type SchematicDocument } from '@ddea/canvas';
import type { DeviceSolveRequest } from './bridge.js';
import type { SimulationLevel } from './simulation.js';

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

function isBuck(doc: SchematicDocument): boolean {
  return doc.kind === 'circuit' && (doc.experiment?.workload as { kind?: string } | undefined)?.kind === 'buck-g1';
}

// 只预报 BuckPlant::from_model 能确定拒绝的支路。使用原始端子，不把编辑时的拆分节点别名当成实际连接。
export function buckBranchIssue(doc: SchematicDocument) {
  if (!isBuck(doc)) return;
  const parts = doc.components ?? [];
  const first = new Map<string, string>();
  for (const [index, { type, id }] of parts.entries()) {
    const role = type === 'Switch' || type === 'IGBT' ? '开关'
      : type === 'Voltage' ? '电压源' : type === 'Diode' ? '续流二极管' : undefined;
    if (!role) continue;
    if (first.has(role)) return {
      componentId: id,
      pointer: `/components/${index}`,
      message: `当前 Buck 求解器只支持一个${role}，请检查 ${first.get(role)} 和 ${id}。`,
    };
    first.set(role, id);
  }
  const node = parts.find(c => c.type === 'Switch' || c.type === 'IGBT')?.n;
  if (!node) return;
  const stage = buckStage(doc);
  // 多个电感分接到不同节点时 buckStage 不能识别功率级，此时按输出电容定位应接的节点。
  const coils = parts.filter(c => c.type === 'L' && c.n);
  const caps = parts.filter(c => c.type === 'C' && c.n === '0');
  const capNodes = new Set(caps.map(c => c.p));
  const output = stage?.coil.n ?? coils.find(c => c.p === node && capNodes.has(c.n))?.n
    ?? coils[0]?.n;
  if (!output) return;
  const initialVoltage = caps.find(c => c.p === output)?.initialVoltage ?? 0;
  for (const [index, part] of parts.entries()) {
    const { id, type, p, n } = part;
    const issue = (reason: string) => ({
      componentId: id,
      pointer: `/components/${index}`,
      message: `Buck 支路 ${id}（${p ?? '悬空'} → ${n ?? '悬空'}）：${reason}`,
    });
    if (type === 'L' && (p !== node || n !== output)) {
      return issue(`电感正端应接开关节点 ${node}，负端应接输出节点 ${output}。`);
    }
    if (type === 'C') {
      if (p !== output || n !== '0') return issue(`电容正端应接输出节点 ${output}，负端应接地（0）。`);
      if ((part.initialVoltage ?? 0) !== initialVoltage) return issue('并联电容的初始电压须一致。');
    }
    if (stage && (type === 'R' || type === 'VariableResistor') && !stage.inputResistors.includes(part)
        && !(p === output && n === '0') && !(p === '0' && n === output)) {
      return issue(`负载须跨接在输出节点 ${output} 与地（0）之间。输入侧只允许无分支的普通电阻串联。`);
    }
    if (['Current', 'VCVS', 'VCCS', 'ControlledSource'].includes(type)) {
      return issue(`当前 Buck 求解器不支持该类型（${type}）。`);
    }
  }
}

/** 按实际发起的任务选择校验。独立双脉冲不消费 L1 回路，但仍需桌面宿主、已保存的模型和原生授权。 */
export function runPreflight(input: RunPreflightInput): string | undefined {
  const { doc, level, deviceKind, deviceSpec, driveProblem, loadProblem } = input;
  const independent = level === 'L2' && deviceKind === 'dpt';
  if (!independent && doc.view?.openNets?.length) {
    return driveProblem || '电气线已断开，可接入新元件或接回断点。';
  }
  if (input.local) return;
  if (doc.kind === 'control' && !doc.experiment) return '这是工程模板。请返回组合工程，或新建控制图运行信号源。';
  if (!input.hostAvailable || !input.projectLoaded) return '请在桌面工作台打开工程，或新建控制图进行本地仿真。';
  if (!independent && (driveProblem || loadProblem)) return driveProblem || loadProblem;
  if (level === 'L0') return input.analysisError;

  if (level === 'L2') {
    if (!independent && buckStage(doc)?.inputResistors.length) return 'L2 短窗不支持输入串联电阻，请使用 L1。';
    if (input.dirty) return '请先保存模型修改，再授予原生信任。';
    if (!input.trustGranted) return '确认工程及器件模型可信后，请点击工具栏的「授予原生信任」。';
    if (typeof deviceSpec === 'string') return deviceSpec;
    if (independent) return;
    if (!isBuck(doc)) return '短窗需要标准 Buck 组合工程。也可选择独立双脉冲。';
  }
  if (!doc.experiment) return '当前模板不含实验，请返回组合工程运行。';
  return buckBranchIssue(doc)?.message ?? (input.reasons.join('；') || undefined);
}
