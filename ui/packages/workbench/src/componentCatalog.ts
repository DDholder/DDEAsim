import {
  getComponentTypeDescriptor, isLocalSignalBlock, isNetworkTag, isWiredSignalBlock, isWiringV2,
  type ComponentDecl, type SchematicDocument,
} from '@ddea/canvas';
import { defaultThresholdVoltage, signalDefaults } from './signals.js';
import { isCircuitL1 } from './circuitExperiment.js';
import { controlCapability, isUnifiedControl } from './controlInspection.js';

type Kind = SchematicDocument['kind'];

// 描述编辑器能表达的端口和操作。实际能否执行、是否有对应通道仍取决于所选实验和运行记录。
function item<T extends string>(type: T, label: string, keywords = '') {
  const descriptor = getComponentTypeDescriptor(type);
  if (!descriptor || (!descriptor.ports.length && !['Mutual', 'SystemAnalysis'].includes(type))) throw new Error(`元件「${label}」缺少端口定义。`);
  const shared = isLocalSignalBlock(type) || type === 'Goto' || type === 'From';
  const observable = !!descriptor.isMeasurementProbe;
  const instrument = observable || ['PowerMeter', 'EnergyMeter', 'SystemAnalysis'].includes(type);
  const physical = descriptor.ports.some(port => port.kind === 'physical');
  const mixed = physical && descriptor.ports.some(port => port.kind !== 'physical');
  const numericOutput = descriptor.ports.some(port => port.kind === 'signal' && port.direction === 'output');
  const capabilities = {
    placement: shared || type === 'StateSpace' ? 'shared' : descriptor.domain === 'control' ? 'control' : 'circuit',
    connection: type === 'Scope' ? 'sink' : mixed ? 'bridge' : descriptor.domain,
    persistence: shared || instrument ? 'instrumentOrModel' : 'model',
    execution: instrument || type === 'Scope' ? 'observer'
      : controlCapability(type)?.preview ? 'localSignal'
      : 'requiresTargetCheck',
    measurement: observable ? 'differential' : type === 'Scope' ? 'sink'
      : numericOutput || type === 'PWM' ? 'output' : physical ? 'requiresChannel' : 'none',
  } as const;
  return { type, label, keywords, descriptor, capabilities };
}

const groups = [
  { title: '仪表与调制', items: [
    item('Scope', '示波器', '波形 测量 多通道 输入端口'),
    item('PWM', 'PWM 调制', '脉宽调制 开关频率 占空比 数值输入 电气输出 门极驱动 理想电压源 可控电压源'),
  ] },
  { title: '飞线与端口', items: [
    item('Goto', '对内发送', '信号标签 飞线 发送端 Goto'),
    item('From', '对内接收', '信号标签 飞线 接收端 From'),
    item('NetLabel', '对内电气标签', '电气网络 节点 飞线'),
    item('NetPort', '对外电气标签', '电气网络 端口 子电路 飞线'),
    item('SignalInput', '对外信号输入', '端口 子系统 飞线'),
    item('SignalOutput', '对外信号输出', '端口 子系统 飞线'),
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
    item('ControlledVoltage', '信号控制电压源', '受控电压源 数值 电压 V'),
    item('ControlledCurrent', '信号控制电流源', '受控电流源 数值 电流 A'),
    item('VCVS', '压控电压源'),
    item('VCCS', '压控电流源'),
    item('CCVS', '流控电压源', '电流控制电压源 跨阻'),
    item('CCCS', '流控电流源', '电流控制电流源 电流增益'),
    item('ControlledSource', '受控源'),
  ] },
  { title: '半导体与测量', items: [
    item('IGBT', 'IGBT', '绝缘栅双极型晶体管 开关管 功率管 栅极'),
    item('Switch', '电压控制开关'),
    item('Diode', '二极管'),
    item('MOSFET', 'MOSFET', '场效应管 功率管'),
    item('MeasurementProbe', '电压表', '电压测量 测量探针 并联'),
    item('Ammeter', '电流表', '电流测量 电流探针 串联'),
    item('PowerMeter', '功率表', '瞬时功率 W 支路 测量'),
    item('EnergyMeter', '能量表', '累计能量 J 积分 测量'),
    item('SystemAnalysis', '整机分析', '损耗 效率 报告 功率 能量 统计'),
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

export function canPlaceComponent(kind: Kind, type: string, readOnly = false, wiringV2 = false): boolean {
  if (readOnly || !entries.has(type)) return false;
  if (kind === 'circuit') {
    if (wiringV2 && type === 'ControlledSource') return false;
    if (type === 'ControlledVoltage' || type === 'ControlledCurrent') return wiringV2;
    if (wiringV2 && (isWiredSignalBlock(type) || type === 'SignalInput' || type === 'SignalOutput')) return true;
  }
  if (kind === 'control' && !controlCapability(type)?.place) return false;
  const target = entries.get(type)?.capabilities.placement;
  return target === 'shared' || target === kind;
}

export function filterCatalog(kind: Kind, query = '', wiringV2 = false) {
  const term = query.trim().toLowerCase();
  return groups.map(({ title, items }) => ({
    title,
    items: items.filter(({ label, type, keywords }) => canPlaceComponent(kind, type, false, wiringV2) &&
      [label, type, keywords, title].some(value => value.toLowerCase().includes(term))),
  })).filter(group => group.items.length > 0);
}

// 点击和拖放由同一工厂创建。数组、端口和状态逐个实例分配，避免一次参数编辑污染下一次放置。
export function createCatalogComponent(doc: SchematicDocument, type: string, id: string): ComponentDecl {
  const wired = doc.kind === 'circuit' && isWiringV2(doc);
  if (!canPlaceComponent(doc.kind, type, false, wired)) throw new Error(`当前工程不能放置元件「${componentLabel(type)}」。`);
  if (isNetworkTag(type)) {
    const others = [...(doc.view?.networkTags?.components ?? []), ...(doc.components ?? [])];
    const sender = type === 'From' && others.filter(c => c.type === 'Goto').at(-1);
    if (sender) return { id, type, tagName: sender.tagName };
    const prefix = { Goto: '信号', From: '信号', NetLabel: '节点', NetPort: '端子', SignalInput: '输入', SignalOutput: '输出' }[type];
    let n = 1;
    while (others.some(c => c.tagName === prefix + n)) n++;
    return { id, type, tagName: prefix + n };
  }
  const clockId = doc.clocks?.[0]?.clockId ?? 'sample';
  const sampled = wired && isWiredSignalBlock(type) &&
    !['Scope', 'PWM', 'Constant', 'Step', 'PulseGenerator', 'ADC', 'ISR'].includes(type);
  const part = doc.kind === 'control' && (doc.controlLinks !== undefined || isUnifiedControl(doc))
    ? { id, type, clockId } : sampled ? { id, type, samplePeriod: 1e-5, samplePhase: 0 } : { id, type };
  if (wired) {
    switch (type) {
      case 'Clock': return { ...part, unit: 's', samplePeriod: 0 };
      case 'Ramp':
      case 'SineWave':
      case 'TriangleWave': return { ...part, ...signalDefaults(type), samplePeriod: 0 };
      case 'ADC': return { ...part, triggerMode: 'wired', windowTime: 1e-7, conversionTime: 2e-7,
        initialValue: 0, bits: 0, lowerLimit: -10, upperLimit: 10 };
      case 'ISR': return { ...part, triggerMode: 'wired', writeDelay: 8e-7, initialValue: 0 };
      case 'CCCS':
      case 'CCVS': return { ...part, value: 1, controlMode: 'wired' };
      case 'PWM': return { ...part, triggerMode: 'wired', switchFrequency: 100000, gateVoltage: 15, lowVoltage: 0,
        phase: 0, deadTime: 0, inverted: false, tickPeriod: 0 };
      case 'Switch':
      case 'MOSFET': return { ...part, thresholdVoltage: defaultThresholdVoltage };
      case 'PI':
      case 'PID': return { ...part, kp: 0.01, ki: 10, ...(type === 'PID' ? { kd: 0 } : {}),
        bias: 0, initial: 0, min: 0, max: 1 };
      case 'Gain': return { ...part, gain: 1, bias: 0 };
      case 'Comparator': return { ...part, outputMode: 'numeric' };
      case 'Hold': return { ...part, initialValue: 0 };
      case 'VCVS':
      case 'VCCS': return { ...part, value: 1 };
    }
  }
  switch (type) {
    case 'PowerMeter':
    case 'EnergyMeter': return { ...part, sign: 1 };
    case 'SystemAnalysis': return part;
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
