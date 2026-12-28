import {
  getComponentTypeDescriptor, isLocalSignalBlock,
  type ComponentDecl, type SchematicDocument,
} from '@ddea/canvas';
import { defaultThresholdVoltage, signalDefaults } from './signals.js';
import { isCircuitL1 } from './circuitExperiment.js';
import { controlCapability, isUnifiedControl } from './controlInspection.js';

type Kind = SchematicDocument['kind'];

// 描述编辑器能表达的端口和操作。实际能否执行、是否有对应通道仍取决于所选实验和运行记录。
function item<T extends string>(type: T, label: string, keywords = '') {
  const descriptor = getComponentTypeDescriptor(type);
  if (!descriptor || (!descriptor.ports.length && type !== 'Mutual')) throw new Error(`元件「${label}」缺少端口定义。`);
  const shared = isLocalSignalBlock(type);
  const observable = !!descriptor.isMeasurementProbe;
  const physical = descriptor.ports.some(port => port.kind === 'physical');
  const mixed = physical && descriptor.ports.some(port => port.kind !== 'physical');
  const numericOutput = descriptor.ports.some(port => port.kind === 'signal' && port.direction === 'output');
  const capabilities = {
    placement: shared || type === 'StateSpace' ? 'shared' : descriptor.domain === 'control' ? 'control' : 'circuit',
    connection: type === 'Scope' ? 'sink' : mixed ? 'bridge' : descriptor.domain,
    persistence: shared || observable ? 'instrumentOrModel' : 'model',
    execution: observable || type === 'Scope' ? 'observer'
      : controlCapability(type)?.preview ? 'localSignal'
      : 'requiresTargetCheck',
    measurement: observable ? 'differential' : type === 'Scope' ? 'sink'
      : numericOutput || type === 'PWM' ? 'output' : physical ? 'requiresChannel' : 'none',
  } as const;
  return { type, label, keywords, descriptor, capabilities };
}

const groups = [
  { title: '仪表与调制', items: [
    item('Scope', '示波器', '波形 测量 四通道'),
    item('PWM', 'PWM 调制', '脉宽调制 开关频率 占空比 数值输入 电气输出 门极驱动 理想电压源 可控电压源'),
  ] },
  { title: '数值信号源', items: [
    item('Constant', '常量', '常数 直流'),
    item('Step', '阶跃', '阶跃信号'),
    item('Ramp', '斜坡', '斜坡信号'),
    item('SineWave', '正弦波', '正弦信号 sin'),
    item('PulseGenerator', '脉冲发生器', '脉冲波 方波 矩形波'),
    item('TriangleWave', '三角波'),
    item('Sawtooth', '锯齿波'),
    item('Clock', '仿真时间', '时间信号'),
  ] },
  { title: '基础元件', items: [
    item('R', '电阻', 'resistor Ω'),
    item('VariableResistor', '可变电阻', '可调电阻 受控负载 Ω 阶跃'),
    item('L', '电感', 'inductor 线圈'),
    item('Mutual', '互感', '耦合电感 同名端'),
    item('C', '电容', 'capacitor'),
    item('Ground', '接地', 'gnd 参考地'),
  ] },
  { title: '电源与受控源', items: [
    item('Voltage', '电压源', '直流电压源'),
    item('Current', '电流源', '直流电流源'),
    item('VCVS', '压控电压源'),
    item('VCCS', '压控电流源'),
    item('CCVS', '流控电压源', '电流控制电压源 跨阻'),
    item('CCCS', '流控电流源', '电流控制电流源 电流增益'),
    item('ControlledSource', '受控源'),
  ] },
  { title: '半导体与测量', items: [
    item('IGBT', 'IGBT', '绝缘栅双极型晶体管 开关管 功率管 栅极'),
    item('Switch', '开关（兼容）'),
    item('Diode', '二极管'),
    item('MOSFET', 'MOSFET', '场效应管 功率管'),
    item('MeasurementProbe', '电压表', '电压测量 测量探针 并联'),
    item('Ammeter', '电流表', '电流测量 电流探针 串联'),
  ] },
  { title: '数学运算', items: [
    item('Gain', '增益', '放大 倍数'),
    item('Sum', '求和器', '加法器 加减'),
    item('Saturation', '饱和限制', '限幅器'),
    item('Comparator', '比较器'),
  ] },
  { title: '控制器与模型', items: [
    item('PI', 'PI 控制器', '比例积分'),
    item('PID', 'PID 控制器', '比例积分微分'),
    item('TransferFn', '传递函数'),
    item('StateSpace', '状态空间'),
    item('BuckAveragePlant', 'Buck 平均模型', '降压变换器'),
    item('CBlock', 'C-Block 自定义块', '代码'),
  ] },
  { title: '离散与触发', items: [
    item('UnitDelay', '单位延迟', '延时'),
    item('Hold', '零阶保持', 'ZOH'),
    item('ADC', 'ADC 采样', '模数转换'),
    item('ClockSource', '触发时钟', '时钟源'),
    item('ISR', 'ISR 中断', '中断服务'),
  ] },
];

type CatalogEntry = typeof groups[number]['items'][number];
export type CatalogType = CatalogEntry['type'];

const entries = new Map<string, CatalogEntry>();
for (const group of groups) {
  for (const entry of group.items) entries.set(entry.type, entry);
}

export function componentLabel(type: string): string {
  // 历史别名只用于显示，保留工程中原有标识和大小写。
  const alias = type === 'ZOH' ? 'Hold' : type === 'Mosfet' ? 'MOSFET'
    : type === 'TransferFunction' ? 'TransferFn' : type === 'Limit' ? 'Saturation' : type;
  return entries.get(alias)?.label ?? type;
}

export function canPlaceComponent(kind: Kind, type: string, readOnly = false): boolean {
  if (kind === 'control' && !controlCapability(type)?.place) return false;
  const target = entries.get(type)?.capabilities.placement;
  return !readOnly && (target === 'shared' || target === kind);
}

export function filterCatalog(kind: Kind, query = '') {
  const term = query.trim().toLowerCase();
  return groups.map(({ title, items }) => ({
    title,
    items: items.filter(({ label, type, keywords }) => canPlaceComponent(kind, type) &&
      [label, type, keywords, title].some(value => value.toLowerCase().includes(term))),
  })).filter(group => group.items.length > 0);
}

// 点击和拖放由同一工厂创建。数组、端口和状态逐个实例分配，避免一次参数编辑污染下一次放置。
export function createCatalogComponent(doc: SchematicDocument, type: string, id: string): ComponentDecl {
  if (!canPlaceComponent(doc.kind, type)) throw new Error(`当前工程不能放置元件「${componentLabel(type)}」。`);
  const clockId = doc.clocks?.[0]?.clockId ?? 'sample';
  const part = doc.kind === 'control' && (doc.controlLinks !== undefined || isUnifiedControl(doc))
    ? { id, type, clockId } : { id, type };
  switch (type) {
    case 'R': return { ...part, value: 10 };
    case 'IGBT': return { ...part, thresholdVoltage: defaultThresholdVoltage };
    case 'PWM': {
      if (isCircuitL1(doc)) return { ...part, switchFrequency: 100000, gateVoltage: doc.experiment?.gateVoltage ?? 15 };
      return { ...part, ...signalDefaults(type) };
    }
    case 'L': return { ...part, value: 1e-4, initialCurrent: 0 };
    case 'C': return { ...part, value: 2.2e-4, initialVoltage: 0 };
    case 'Voltage': return { ...part, value: 24 };
    case 'Current': return { ...part, value: 1 };
    case 'Sum': return isUnifiedControl(doc) ? { ...part, bias: 0, weights: { in1: 1, in2: 1 } }
      : { ...part, bias: 0, signs: [1, 1] };
    case 'StateSpace': return doc.kind === 'circuit'
      ? { ...part, a: -1000, b: 1000, c: 1, d: 0, initial: 0, controlP: '', controlN: '' }
      : { ...part, a: [[-1000]], b: [1000], c: [1], d: 0 };
    case 'Mutual': {
      const coils = doc.components?.filter(c => c.type === 'L') ?? [];
      return { ...part, p: coils[0]?.id, n: coils[1]?.id, value: 1e-5 };
    }
    case 'CCCS':
    case 'CCVS': return { ...part, value: 1 };
    case 'TransferFn': return { ...part, num: [1], den: [1, 1] };
    case 'UnitDelay': return { ...part, initialValue: 0 };
    case 'Saturation': return { ...part, lowerLimit: -1, upperLimit: 1 };
    case 'BuckAveragePlant': return { ...part, vin: 24, l: 1e-4, c: 2.2e-4, rLoad: 12, duty: 0.5, switchingHz: 100000 };
    case 'PI': return { ...part, kp: 0.01, ki: 10, clockId };
    case 'PID': return { ...part, kp: 0.01, ki: 10, kd: 0, filterRadS: 1000, clockId };
    case 'Gain': return { ...part, gain: 1 };
    case 'VCVS':
    case 'VCCS':
      if (isCircuitL1(doc)) return { ...part, value: 1 };
      return { ...part, gain: 1 };
    case 'ControlledSource': return { ...part, gain: 1 };
    case 'CBlock': {
      const blockName = id.toLowerCase();
      return { ...part, blockName, cblock: {
        blockName,
        params: [{ id: 'kp', dtype: 'double', width: 1 }],
        inputs: [{ id: 'u', dtype: 'double', width: 1 }],
        outputs: [{ id: 'y', dtype: 'double', width: 1 }],
        state: [],
      } };
    }
    default: return { ...part, ...signalDefaults(type) };
  }
}
