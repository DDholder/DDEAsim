import { buckStage, validateCircuitDomain, type SchematicDocument } from '@ddea/canvas';
import type { HostTuningAnalyzeRequest } from './bridge.js';

function positive(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value) && value > 0;
}

/** 只提取占空比到输出电压的理想功率级；不把外部控制实例当成已解析的 PI。 */
export function circuitAnalysis(doc: SchematicDocument):
  | { request: HostTuningAnalyzeRequest; error?: never }
  | { error: string; request?: never } {
  if (doc.kind !== 'circuit' || doc.experimentRoot) {
    return { error: '请打开包含 Buck 功率级的电路根工程，再运行 L0 分析。' };
  }
  const stage = buckStage(doc);
  if (!stage) {
    return { error: 'L0 仅支持单路 Buck：请检查电压源、开关、续流二极管、串联电感和并联输出电容与负载的接线。' };
  }
  const parts = doc.components ?? [];
  const stageParts = Object.values(stage);
  const extra = parts.find(part => !stageParts.includes(part));
  if (extra) return { error: `L0 单路 Buck 平均模型不支持额外元件 ${extra.id}，不能忽略该支路。` };
  if (new Set(parts.map(part => part.id)).size !== parts.length) {
    return { error: '电路中存在重复的元件标识，请先为每个元件设置唯一标识。' };
  }

  const circuit = validateCircuitDomain(doc);
  const problem = circuit.diagnostics.find(d => d.severity === 'error');
  if (problem) return { error: `L0 电路校验失败：${problem.message}` };
  // 端子名称可构成 Buck，但额外的显式连线仍可能短接不同节点。
  if (circuit.nets.length !== 4 || circuit.nets.some(net => net.nodeNames.length !== 1)) {
    return { error: 'L0 要求输入、开关、输出和地为四个独立节点，请检查额外连线或外部电气端口。' };
  }

  const { supply, coil, cap, load, gate } = stage;
  const vin = supply.value;
  const l = coil.value;
  const c = cap.value;
  const rLoad = load.value;
  const switchingHz = doc.experiment?.switchFrequency;
  if (!positive(vin)) return { error: `请为电压源 ${supply.id} 设置有效的正电压（V）。` };
  if (!positive(l)) return { error: `请为电感 ${coil.id} 设置有效的正电感量（H）。` };
  if (!positive(c)) return { error: `请为电容 ${cap.id} 设置有效的正电容量（F）。` };
  if (!positive(rLoad)) return { error: `请为负载 ${load.id} 设置有效的正电阻（Ω）。` };
  if (!positive(switchingHz)) return { error: '请双击 PWM 设置有效的正开关频率（Hz）。' };

  const drives = doc.ports.filter(p => p.portId === gate.drive);
  const [drive] = drives;
  if (drives.length !== 1 || drive.kind !== 'signal' || drive.direction !== 'input' || drive.width !== 1 || drive.unit !== '1') {
    return { error: `请将开关 ${gate.id} 的驱动绑定到无量纲的单路占空比输入端口。` };
  }
  const clocks = doc.clocks?.filter(clock => clock.clockId === drive.clockId);
  const ts = clocks?.length === 1 ? clocks[0].period : undefined;
  if (!positive(ts)) return { error: `请为占空比端口 ${drive.portId} 绑定唯一时钟并设置有效的正采样周期（s）。` };

  // 开环按实际固定占空比求工作点，闭环仍沿用初始电压。
  const fixed = doc.experiment?.fixedDuty;
  if (fixed !== undefined && (!positive(fixed) || fixed >= 1)) return { error: 'L0 平均模型要求占空比在 0 和 1 之间，不含端点。' };
  const vout = typeof fixed === 'number' ? fixed * vin : cap.initialVoltage;
  if (!positive(vout) || vout >= vin) {
    return { error: `请将输出电容 ${cap.id} 的初始电压设在 0 与 ${vin} V 之间，以确定 L0 工作点。` };
  }
  const duty = typeof fixed === 'number' ? fixed : vout / vin;
  const current = duty * vin / rLoad;
  const ripple = duty * vin * (1 - duty) / l / switchingHz;
  if (!positive(current) || !positive(ripple)) {
    return { error: '负载电流或电感纹波超出 L0 数值范围，请检查电路参数和单位。' };
  }
  if (current - ripple / 2 <= 4 * Number.EPSILON * current) {
    return { error: 'L0 仅支持 CCM：电感谷值电流须大于零，请检查负载、电感和开关频率，避免临界导通或 DCM。' };
  }

  return { request: {
    plant: { kind: 'buckAverage', vin, l, c, rLoad, switchingHz, duty },
    ts, method: { kind: 'zoh' },
  } };
}
