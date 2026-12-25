import { buckStage, type ComponentDecl, type SchematicDocument } from '@ddea/canvas';
import { controllerFrequencyIssue, importOpenLoop } from './controllerWiring.js';
import { voltagePair, type VoltagePair } from './voltageProbe.js';

export type Experiment = NonNullable<SchematicDocument['experiment']>;
export type CircuitDrive = {
  id: string; frequency: number; duty?: number; dutySource?: ComponentDecl; control?: string; phase: number; deadTime: number; inverted: boolean;
};
export type CircuitStep = { component: string; time: number; value: number };
export type CircuitControl = {
  id: string; type: string; inputs: string[]; period: number; phase: number;
  [key: string]: unknown;
};

export function isCircuitL1(doc: SchematicDocument) {
  return doc.kind === 'circuit' && (doc.experiment?.workload as { kind?: string })?.kind === 'circuit-l1';
}

export const defaultCircuitTime = { endTime: 0.01, maxStep: 1e-6, samplePeriod: 1e-5 };

export function circuitTarget(doc: SchematicDocument, previous?: SchematicDocument): SchematicDocument {
  const old = doc.experiment;
  const workload = old?.workload as { kind?: string; mode?: string } | undefined;
  if (doc.kind !== 'circuit' || (old && workload?.kind !== 'buck-g1')) {
    throw new Error('此工程的实验类型无法自动转换为电路仿真。');
  }
  const experiment: Experiment = {
    seed: 1, toolchain: 'DDEAsim', ...defaultCircuitTime, ...old,
    workload: { ...workload, kind: 'circuit-l1' },
  };
  if (workload?.mode === 'open' && isLegacyCircuit(doc)) {
    // 旧开环按 100 ns 积分并记录原始轨迹。按载波周期记录会把门极脉冲采成常量。
    // 仅长记录按通用求解器的帧数和通道预算抽样，保留原积分步长。
    const tick = 1e-7;
    const channels = circuitNodes(doc).length + (doc.components?.length ?? 0);
    const intervals = Math.min(1e6, Math.floor(8e6 / channels) - 1);
    experiment.maxStep = old?.maxStep ?? tick;
    experiment.samplePeriod = old?.samplePeriod ?? tick * Math.ceil(Number(experiment.endTime) / (intervals * tick));
    return importOpenLoop({ ...doc, experiment });
  }
  if (workload?.mode === 'pi') {
    // 显式保存原反馈，后续添加滤波支路不会自动改变闭环测点。
    const outputs = new Set(doc.components?.filter(c => c.type === 'L' && c.n).map(c => c.n));
    const output = buckStage(doc)?.coil.n ?? (previous && buckStage(previous, true)?.coil.n)
      ?? (outputs.size === 1 ? [...outputs][0] : undefined);
    if (output && !experiment.feedback) experiment.feedback = { p: output, n: '0' };
  }
  return { ...doc, experiment };
}

/** 只在导入边界识别旧工程。编辑和运行均不按器件组合选择求解器。 */
export function isLegacyCircuit(doc: SchematicDocument) {
  const workload = doc.experiment?.workload as { kind?: string; mode?: string } | undefined;
  if (doc.kind !== 'circuit' || workload?.kind !== 'buck-g1') return false;
  if (workload.mode === 'pi') return !!doc.instances?.length;
  if (workload.mode !== 'open' || doc.instances?.length || controllerFrequencyIssue(Number(doc.experiment?.switchFrequency))) return false;
  // 只接管旧独立开环的保留接口。真正参与根工程接线或其它端口依赖的接口不能移除。
  const scalar = (name: string, direction: string, unit: string) => doc.ports.some(p =>
    p.portId === name && p.direction === direction && p.kind === 'signal' && p.dtype === 'double' &&
    p.width === 1 && p.unit === unit);
  return scalar('duty', 'input', '1') && scalar('vout', 'output', 'V') &&
    !doc.ports.some(p => p.directInputs?.includes('duty')) &&
    !doc.connections?.some(w => [w.from, w.to].some(ep =>
      (!ep.instanceId || ep.instanceId === 'self') && ['vout', 'duty'].includes(ep.portId))) &&
    doc.components?.filter(c => powerSwitch(c) && c.drive === 'duty').length === 1;
}

export function voltageId(pair: VoltagePair) {
  return 'V' + JSON.stringify([pair.p, pair.n]);
}

export function circuitNodes(doc: SchematicDocument) {
  return [...new Set(['0', ...(doc.components ?? []).flatMap(c => c.type === 'Mutual' ? [] :
    [c.p, c.n, c.controlP, c.controlN].filter((id): id is string => typeof id === 'string' && !!id))])];
}

export function powerSwitch(part: ComponentDecl) {
  return ['IGBT', 'Switch', 'MOSFET', 'Mosfet'].includes(part.type);
}

function probePairs(diagram: SchematicDocument) {
  const pairs = new Map<string, VoltagePair>();
  for (const part of diagram.components ?? []) {
    if (part.type !== 'MeasurementProbe') continue;
    try {
      const pair = voltagePair(diagram, part.id);
      pairs.set(voltageId(pair), pair);
    } catch {
      // 允许编辑期间只接一端。正式运行、保存前由接线检查阻断。
    }
  }
  return pairs;
}

/** 仅替换由表笔生成的观测。保留用户从 CLI 指定的其它差分测点与未知版本。 */
export function syncObservations(doc: SchematicDocument, diagram: SchematicDocument, previous?: SchematicDocument) {
  const current = doc.experiment?.observations as { version?: number; pairs?: VoltagePair[] } | undefined;
  if (current && (current.version !== 1 || !Array.isArray(current.pairs))) return doc;
  const prior = previous && probePairs(previous);
  const pairs = probePairs(diagram);
  for (const pair of current?.pairs ?? []) {
    if (!pair?.p || !pair?.n) return doc;
    if (!prior?.has(voltageId(pair))) pairs.set(voltageId(pair), pair);
  }
  if (!current && !pairs.size) return doc;
  const experiment = { ...doc.experiment };
  if (pairs.size) experiment.observations = { ...current, version: 1, pairs: [...pairs.values()] };
  else delete experiment.observations;
  return { ...doc, experiment };
}

export function circuitArrays(experiment?: Experiment) {
  return {
    drives: (Array.isArray(experiment?.drives) ? experiment.drives : []) as CircuitDrive[],
    sources: (Array.isArray(experiment?.sources) ? experiment.sources : []) as CircuitStep[],
    controls: (Array.isArray(experiment?.controls) ? experiment.controls : []) as CircuitControl[],
  };
}
