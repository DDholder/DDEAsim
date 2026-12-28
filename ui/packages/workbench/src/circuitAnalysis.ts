import { buckStage, validateCircuitDomain, type SchematicDocument } from '@ddea/canvas';
import type { HostTuningAnalyzeRequest } from './bridge.js';
import { initialResistance } from './resistance.js';
import { defaultGateVoltage, defaultThresholdVoltage } from './signals.js';
import { freezeWired } from './wiredCircuit.js';
import type { CircuitDrive, CircuitControl } from './circuitExperiment.js';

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
  const wired = doc.experiment?.wiringVersion === 2;
  if (wired) {
    try {
      if (doc.experiment?.wiring || doc.components?.some(c => c.type === 'PWM')) doc = freezeWired(doc);
    } catch (error) {
      return { error: error instanceof Error ? error.message : 'L0 无法解析电气接线。' };
    }
    if (doc.instances?.length) return { error: 'L0 单路 Buck 不支持跨实例的控制和电气支路。' };
  }
  const stage = buckStage(doc);
  if (!stage) {
    return { error: 'L0 仅支持单路 Buck：请检查电压源、开关、续流二极管、串联电感和并联输出电容与负载的接线。' };
  }
  if (stage.inputResistors.length) return { error: 'L0 理想平均模型不包含输入串联电阻，请使用 L1 进行电路仿真。' };
  const parts = doc.components ?? [];
  const engineering = parts.find(part => part.modelLevel === 'engineering');
  if (engineering) return { error: `L0 理想平均模型不包含 ${engineering.id} 的工程参数，请使用 L1 进行电路仿真。` };
  const stageParts = Object.values(stage);
  const pwmSources = parts.filter(p => p.type === 'Voltage' && p.pwmDrive !== undefined);
  const pwm = wired && pwmSources.length === 1 ? pwmSources[0] : undefined;
  if (wired && (!pwm || !stage.gate.gate || pwm.p !== stage.gate.gate || pwm.n !== stage.gate.n)) {
    return { error: 'L0 仅支持一组双端 PWM 直连开关的栅极和参考端。带栅极网络或独立驱动的回路请使用 L1。' };
  }
  const extra = parts.find(part => part !== pwm && !stageParts.includes(part));
  if (extra) return { error: `L0 单路 Buck 平均模型不支持额外元件 ${extra.id}，不能忽略该支路。` };
  if (new Set(parts.map(part => part.id)).size !== parts.length) {
    return { error: '电路中存在重复的元件标识，请先为每个元件设置唯一标识。' };
  }

  const { supply, coil, cap, load, gate } = stage;
  let rLoad: unknown, switchingHz: unknown, fixed: unknown, ts: number;
  const threshold = Number(gate.thresholdVoltage ?? defaultThresholdVoltage);
  if (pwm) {
    const drives = (doc.experiment?.drives ?? []) as (CircuitDrive & { enable?: string; tickPeriod?: number })[];
    const drive = drives[0];
    if (drives.length !== 1 || drive.id !== pwm.pwmDrive || !positive(drive.frequency)) {
      return { error: '请为栅极连接唯一的 PWM 并设置有效的开关频率。' };
    }
    if (!positive(threshold) || !positive(pwm.value) || pwm.value <= threshold || !(Number(pwm.lowVoltage ?? 0) <= threshold)) {
      return { error: 'PWM 的高、低电平须分别满足开通和关断阈值。' };
    }
    const controls = (doc.experiment?.controls ?? []) as CircuitControl[];
    const constant = (id: unknown) => controls.find(c => c.id === id && c.type === 'Constant')?.value;
    const command = constant(drive.control);
    if (!positive(command) || command >= 1 || drive.enable !== undefined && constant(drive.enable) !== 1) {
      return { error: 'L0 需要连接固定占空比，取值须在 0 与 1 之间。动态控制或保护回路请使用 L1。' };
    }
    switchingHz = drive.frequency;
    ts = 1 / drive.frequency;
    let loaded = command;
    if (drive.tickPeriod !== undefined) {
      const ticks = ts / drive.tickPeriod;
      if (!Number.isFinite(ticks) || ticks < 2 || ticks > 1e12 || Math.abs(ticks - Math.round(ticks)) > 32 * Number.EPSILON * ticks) {
        return { error: 'PWM 载波周期至少包含两拍，且须为计数周期的整数倍。' };
      }
      loaded = Math.round(command * Math.round(ticks)) / Math.round(ticks);
    }
    fixed = (drive.inverted ? 1 - loaded : loaded) - (drive.deadTime ?? 0) / ts;
    rLoad = load.type === 'VariableResistor' ? constant(load.signalControl) : load.value;
    if (!positive(rLoad)) return { error: 'L0 需要固定正阻值负载。动态阻值请使用 L1。' };
  } else {
    const drives = doc.ports.filter(p => p.portId === gate.drive);
    const [drive] = drives;
    if (drives.length !== 1 || drive.kind !== 'signal' || drive.direction !== 'input' || drive.width !== 1 || drive.unit !== '1') {
      return { error: `请将 ${gate.id} 的栅射极接入 PWM，并为 PWM 配置单路无量纲占空比输入。` };
    }
    if (Number(doc.experiment?.gateVoltage ?? defaultGateVoltage) <= threshold) {
      return { error: 'PWM 高电平未超过栅极阈值，无法建立 L0 导通工作点。' };
    }
    rLoad = initialResistance(doc, load);
    switchingHz = doc.experiment?.switchFrequency;
    const clocks = doc.clocks?.filter(clock => clock.clockId === drive.clockId);
    const nominal = clocks?.length === 1 ? clocks[0].period : undefined;
    if (!positive(nominal)) return { error: `请为占空比端口 ${drive.portId} 绑定唯一时钟并设置有效的正采样周期（s）。` };
    ts = (doc.experiment?.workload as { kind?: string })?.kind === 'buck-g1' && positive(switchingHz) ? 1 / switchingHz : nominal;
    if (doc.experiment?.dutySource !== undefined) {
      return { error: 'L0 需要固定工作点。动态占空比请运行 L1，或改接常量后分析。' };
    }
    fixed = doc.experiment?.fixedDuty;
  }
  const circuit = validateCircuitDomain(doc);
  const problem = circuit.diagnostics.find(d => d.severity === 'error');
  if (problem) return { error: `L0 电路校验失败，${problem.message}` };
  // 显式连线仍可能短接不同节点。
  if (circuit.nets.length !== (wired ? 5 : 4) || circuit.nets.some(net => net.nodeNames.length !== 1)) {
    return { error: 'L0 要求功率级及栅极使用独立节点，请检查额外连线或外部电气端口。' };
  }
  if (supply.signalControl !== undefined) return { error: 'L0 需要独立直流母线电源，受控母线请使用 L1。' };
  const vin = supply.value;
  const l = coil.value;
  const c = cap.value;
  if (!positive(vin)) return { error: `请为电压源 ${supply.id} 设置有效的正电压（V）。` };
  if (!positive(l)) return { error: `请为电感 ${coil.id} 设置有效的正电感量（H）。` };
  if (!positive(c)) return { error: `请为电容 ${cap.id} 设置有效的正电容量（F）。` };
  if (!positive(rLoad)) return { error: `请为负载 ${load.id} 设置有效的正电阻（Ω）。` };
  if (!positive(switchingHz)) return { error: '请双击 PWM 设置有效的正开关频率（Hz）。' };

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
