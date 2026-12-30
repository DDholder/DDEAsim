import type { ComponentDecl, ConnectionDecl, SchematicDocument } from '@ddea/canvas';
import { describe, expect, it } from 'vitest';
import { isSignalSource, sampleSignal, signalDefaults, simulateSignals, validateSignal } from '../src/signals.js';

function control(components: ComponentDecl[], connections: ConnectionDecl[] = []): SchematicDocument {
  return { schemaVersion: '1.0', interfaceVersion: '1.0', projectId: 'test', kind: 'control', ports: [], components, connections };
}

function wire(source: string, target: string, portId = 'in'): ConnectionDecl {
  return { from: { instanceId: source, portId: 'out' }, to: { instanceId: target, portId } };
}

const clock = { id: 'T', type: 'Clock' };
const gain = { id: 'G', type: 'Gain', gain: 2 };
const constant = { id: 'C', type: 'Constant', value: 2 };

describe('信号源预览与本地采样', () => {
  it('识别无参数时钟，默认值互不影响，不把普通元件或原型属性当作信号源', () => {
    expect(isSignalSource('Clock')).toBe(true);
    expect(signalDefaults('Clock')).toEqual({});
    const p = signalDefaults('SineWave');
    p.amplitude = 10;
    expect(signalDefaults('SineWave').amplitude).toBe(1);
    for (const type of ['Gain', 'constructor', '__proto__']) {
      expect(isSignalSource(type)).toBe(false);
      expect(signalDefaults(type)).toEqual({});
    }
    expect(validateSignal(gain)).toBeNull();
    expect(() => sampleSignal(gain, 0)).toThrow(/不是支持的信号源/);
  });

  it('常数、阶跃与斜坡使用初值、终值和斜率，阶跃在指定时刻生效', () => {
    const step = { id: 'S', type: 'Step', stepTime: 0.5, initialValue: -2, finalValue: 5 };
    const ramp = { id: 'R', type: 'Ramp', startTime: 0.5, initialValue: 2, slope: -4 };
    expect(sampleSignal(constant, 0)).toBe(2);
    expect([0.1, 0.5, 1].map(t => sampleSignal(step, t))).toEqual([-2, 5, 5]);
    expect([0.1, 0.5, 1].map(t => sampleSignal(ramp, t))).toEqual([2, 2, 0]);
  });

  it('频率用 Hz、相位用 rad，三角波和锯齿波按峰值幅度缩放并叠加偏置', () => {
    const p = { id: 'S', amplitude: 3, bias: -1, phase: Math.PI / 2, frequency: 2 };
    expect(sampleSignal({ ...p, type: 'SineWave' }, 0)).toBeCloseTo(2);
    expect(sampleSignal({ ...p, type: 'SineWave' }, 0.25)).toBeCloseTo(-4);
    expect(sampleSignal({ ...p, type: 'TriangleWave' }, 0.125)).toBeCloseTo(2);
    expect(sampleSignal({ ...p, type: 'TriangleWave' }, 0.375)).toBeCloseTo(-4);
    expect(sampleSignal({ ...p, type: 'Sawtooth' }, 0)).toBeCloseTo(-2.5);
    expect(sampleSignal({ ...p, type: 'Sawtooth' }, 0.375)).toBeCloseTo(-4);
    expect(sampleSignal({ ...p, phase: -Math.PI / 2, type: 'Sawtooth' }, 0)).toBeCloseTo(0.5);
  });

  it('脉冲延迟前为零，百分比脉宽左闭右开，正确处理十进制边沿与 0%、100%', () => {
    const pulse = { id: 'P', type: 'PulseGenerator', amplitude: 5, period: 0.1, phaseDelay: 0.1, pulseWidth: 50 };
    expect([0.09, 0.1, 0.15, 0.2, 0.3, 0.35].map(t => sampleSignal(pulse, t))).toEqual([0, 5, 0, 5, 5, 0]);
    expect(sampleSignal({ ...pulse, pulseWidth: 0 }, 0.1)).toBe(0);
    expect(sampleSignal({ ...pulse, pulseWidth: 100 }, 0.09)).toBe(0);
    expect(sampleSignal({ ...pulse, pulseWidth: 100 }, 0.199)).toBe(5);
    expect(sampleSignal({ ...pulse, period: 0.001 }, 0.102)).toBe(5);
  });

  it('浮点步长落在阶跃及延迟边沿时不晚一拍', () => {
    const doc = control([
      { id: 'S', type: 'Step', stepTime: 0.9 },
      { id: 'P', type: 'PulseGenerator', phaseDelay: 0.9 },
    ]);
    expect(simulateSignals(doc, 1.2, 0.3).signals.map(s => s.samples[3].value)).toEqual([1, 1]);
    expect(simulateSignals(doc, 0.9, 0.3).signals[0].samples[3].time).toBe(0.9);
  });

  it.each([
    { type: 'Constant', value: Infinity }, { type: 'Ramp', slope: '3' }, { type: 'Ramp', startTime: -1 },
    { type: 'Step', stepTime: -0.1 }, { type: 'SineWave', frequency: 0 }, { type: 'TriangleWave', phase: NaN },
    { type: 'Sawtooth', bias: null }, { type: 'PulseGenerator', period: 0 }, { type: 'PulseGenerator', phaseDelay: -1 },
    { type: 'PulseGenerator', pulseWidth: -1 }, { type: 'PulseGenerator', pulseWidth: 101 },
  ])('预览与仿真一致拒绝非法参数：%j', params => {
    const source = { id: 'S', ...params };
    const error = validateSignal(source);
    expect(error).toMatch(/S 的/);
    expect(() => sampleSignal(source, 0)).toThrow(error!);
    expect(() => simulateSignals(control([source]))).toThrow(error!);
  });
});

describe('控制图本地时域仿真', () => {
  it('默认 1 s 内共 1001 点，返回本地示波器数据，不修改工程；非整拍停止时不越界', () => {
    const doc = control([clock]);
    const data = simulateSignals(doc);
    expect(data.fixtureId).toBe('local-control');
    expect(data.timescale).toEqual({ timeUnit: 's', tickSeconds: 0.001 });
    expect(data.signals[0].descriptor).toMatchObject({ id: 'T.out', quantity: 'time', unit: 's' });
    expect(data.signals[0].samples).toHaveLength(1001);
    expect(data.signals[0].samples[1000]).toEqual({ time: 1, value: 1, side: 'continuous' });
    expect(simulateSignals(doc, 0.3, 0.1).signals[0].samples.map(s => s.time)).toEqual([0, 0.1, 0.2, 0.3]);
    expect(simulateSignals(doc, 0.29, 0.1).signals[0].samples.map(s => s.time)).toEqual([0, 0.1, 0.2]);
    expect(doc).toEqual(control([{ id: 'T', type: 'Clock' }]));
  });

  it('拓扑求值与元件顺序无关，支持分支、旧端点、加权求和与限幅', () => {
    const sum = { id: 'S', type: 'Sum', signs: [1, -1], weights: { in1: 0.5 }, bias: 1 };
    const limit = { id: 'L', type: 'Saturation', lowerLimit: -0.5, upperLimit: 0.5 };
    const branch = wire('T', 'G');
    branch.from = { instanceId: 'self', componentId: 'T', portId: 'out' };
    const doc = control([limit, sum, gain, clock], [branch, wire('T', 'S', 'in1'), wire('G', 'S', 'in2'), wire('S', 'L')]);
    const data = simulateSignals(doc, 1, 0.5);
    expect(data.signals.map(s => s.descriptor.id)).toEqual(['L.out', 'S.out', 'G.out', 'T.out']);
    expect(data.signals.map(s => s.samples.map(p => p.value))).toEqual([
      [0.5, 0.25, -0.5], [1, 0.25, -0.5], [0, 1, 2], [0, 0.5, 1],
    ]);

    // 6 输入 +-+-+- 求和器：10 - 3 + 5 - 2 + 8 - 4 = 14
    const sum6 = { id: 'S6', type: 'Sum', signs: [1, -1, 1, -1, 1, -1], bias: 0 };
    const doc6 = control([
      { id: 'A', type: 'Constant', value: 10 },
      { id: 'B', type: 'Constant', value: 3 },
      { id: 'C', type: 'Constant', value: 5 },
      { id: 'D', type: 'Constant', value: 2 },
      { id: 'E', type: 'Constant', value: 8 },
      { id: 'F', type: 'Constant', value: 4 },
      sum6,
    ], [
      wire('A', 'S6', 'in1'), wire('B', 'S6', 'in2'),
      wire('C', 'S6', 'in3'), wire('D', 'S6', 'in4'),
      wire('E', 'S6', 'in5'), wire('F', 'S6', 'in6'),
    ]);
    const data6 = simulateSignals(doc6, 0.1, 0.1);
    const s6 = data6.signals.find(s => s.descriptor.id === 'S6.out');
    expect(s6?.samples.map(p => p.value)).toEqual([14, 14]);
  });

  it('单位延迟在反馈环中只读取上一拍，级联延迟同步更新，重复仿真不继承状态', () => {
    const doc = control([
      { id: 'D1', type: 'UnitDelay', initialValue: 1 }, { id: 'D2', type: 'UnitDelay', initial: 3 },
      { id: 'S', type: 'Sum' }, constant,
    ], [wire('D1', 'D2'), wire('S', 'D1'), wire('D2', 'S', 'in1'), wire('C', 'S', 'in2')]);
    const first = simulateSignals(doc, 0.3, 0.1);
    expect(first.signals.map(s => s.samples.map(p => p.value))).toEqual([
      [1, 5, 3, 7], [3, 1, 5, 3], [5, 3, 7, 5], [2, 2, 2, 2],
    ]);
    expect(first.signals.every(s => s.descriptor.kind === 'discrete')).toBe(true);
    expect(simulateSignals(doc, 0.3, 0.1)).toEqual(first);
  });

  it('拒绝不支持的工程、控制块、悬空接线、多驱动、代数环及数值溢出', () => {
    expect(() => simulateSignals(control([]))).toThrow(/请先添加信号源/);
    expect(() => simulateSignals({ ...control([clock, { id: 'R', type: 'R' }]), kind: 'circuit' })).toThrow(/新建控制图/);
    expect(() => simulateSignals(control([clock, { id: 'P', type: 'PI' }]))).toThrow(/不支持.*PI.*新建控制图/);
    const clocks = [{ clockId: 'a', period: 1 }, { clockId: 'b', period: 0.1 }];
    expect(() => simulateSignals({ ...control([clock]), clocks })).toThrow(/多时钟/);
    expect(() => simulateSignals({ ...control([clock]), clocks: [{ ...clocks[0], phase: 1 }] })).toThrow(/相位/);
    expect(() => simulateSignals(control([gain, gain]))).toThrow(/重复/);
    expect(() => simulateSignals(control([gain]))).toThrow(/G.in 未连接/);
    expect(() => simulateSignals(control([gain], [wire('T', 'G')]))).toThrow(/不存在/);
    expect(() => simulateSignals(control([clock, gain], [wire('T', 'G', 'bad')]))).toThrow(/端口无效/);
    expect(() => simulateSignals(control([clock, gain], [wire('T', 'G'), wire('T', 'G')]))).toThrow(/多个驱动/);
    expect(() => simulateSignals(control([gain], [wire('G', 'G')]))).toThrow(/代数环/);
    const doc = control([constant, { ...gain, gain: Number.MAX_VALUE }], [wire('C', 'G')]);
    expect(() => simulateSignals(doc)).toThrow(/G.*输出不是有限数值/);
  });

  it('在生成波形前限制步长、每路采样点、总样本和图规模', () => {
    const many = (n: number) => control(Array.from({ length: n }, (_, i) => ({ ...clock, id: `T${i}` })));
    for (const [stop, step] of [[0, 1], [NaN, 1], [1, 0], [1, Infinity], [1, 2]]) {
      expect(() => simulateSignals(many(1), stop, step)).toThrow(/步长/);
    }
    expect(() => simulateSignals(many(1), 1, 1e-6)).toThrow(/100001/);
    expect(() => simulateSignals(many(6), 1, 1e-5)).toThrow(/500000/);
    expect(() => simulateSignals(many(129))).toThrow(/128/);
  });
});

describe('示波器终端和本地 PWM', () => {
  const scope = { id: 'S', type: 'Scope' };
  const pwm = { id: 'P', type: 'PWM', switchFrequency: 100 };

  it('按示波器输入编号返回接线信号，不输出示波器或未测量的上游信号', () => {
    const doc = control([clock, gain, constant, scope], [wire('T', 'G'), wire('G', 'S', 'in4'), wire('C', 'S', 'in1')]);
    const data = simulateSignals(doc, 0.2, 0.1);
    expect(data.signals.map(s => s.descriptor.id)).toEqual(['C.out', 'G.out']);
    expect(data.signals[1].samples.map(p => p.value)).toEqual([0, 0.2, 0.4]);
  });

  it('空白电路可独立运行信号源与示波器；含真实电气元件或实验时禁止本地代算', () => {
    const doc = { ...control([clock, scope], [wire('T', 'S', 'in2')]), kind: 'circuit' as const };
    expect(simulateSignals(doc).signals.map(s => s.descriptor.id)).toEqual(['T.out']);
    expect(() => simulateSignals({ ...doc, experiment: {} })).toThrow(/工程实验/);
    expect(() => simulateSignals({ ...doc, components: [clock, scope, { id: 'R', type: 'R' }] })).toThrow(/电气元件/);
  });

  it('未接、端口越界、重复驱动和反向接线均报错，不回退到全通道', () => {
    const run = (...connections: ConnectionDecl[]) => simulateSignals(control([clock, scope, gain], connections));
    expect(() => run()).toThrow(/示波器.*未接/);
    expect(() => run(wire('T', 'S', 'in5'))).toThrow(/输入端口/);
    expect(() => run(wire('G', 'S', 'in2'), wire('T', 'S', 'in2'))).toThrow(/多个驱动/);
    expect(() => run(wire('S', 'G'))).toThrow(/只有输入/);
  });

  it('PWM 根据占空比输入和开关频率逐拍采样，兼容旧占空比和门极端口', () => {
    expect(signalDefaults('PWM')).toEqual({ switchFrequency: 100, gateVoltage: 15 });
    expect(isSignalSource('PWM')).toBe(false);
    const duty = { ...constant, value: 0.3 };
    const doc = control([pwm, scope, duty], [wire('C', 'P'), wire('P', 'S', 'in1')]);
    const [pulse] = simulateSignals(doc, 0.013, 0.001).signals;
    expect(pulse.descriptor).toMatchObject({ id: 'P.out', kind: 'discrete' });
    expect(pulse.descriptor).toMatchObject({ quantity: 'voltage', unit: 'V' });
    expect(pulse.samples.map(p => p.value)).toEqual([15, 15, 15, 0, 0, 0, 0, 0, 0, 0, 15, 15, 15, 0]);
    const zero = simulateSignals({ ...doc, components: [{ ...pwm, gateVoltage: 0 }, scope, duty] }, 0.013, 0.001);
    expect(zero.signals[0].samples.every(p => p.value === 0)).toBe(true);
    const gate = wire('P', 'S', 'in3');
    gate.from.portId = 'gate';
    const legacy = control([{ id: 'P', type: 'PWM' }, scope, duty], [wire('C', 'P', 'duty'), gate]);
    expect(simulateSignals(legacy, 0.013, 0.001).signals).toEqual([pulse]);
    const step = { id: 'C', type: 'Step', initialValue: -0.5, finalValue: 2, stepTime: 0.002 };
    expect(simulateSignals({ ...doc, components: [{ ...pwm, gateVoltage: 9.5 }, scope, step] }, 0.011, 0.001).signals[0].samples.map(p => p.value))
      .toEqual([...Array(10).fill(0), 9.5, 9.5]);
  });

  it('本地模型不能把 PWM 电气输出当作下一级数值信号', () => {
    for (const type of ['Gain', 'PWM', 'UnitDelay']) {
      const doc = control([pwm, constant, { id: 'N', type }], [wire('C', 'P'), wire('P', 'N')]);
      expect(() => simulateSignals(doc)).toThrow(/电气输出/);
    }
  });

  it('拒绝 PWM 缺失输入、非法频率及严重欠采样', () => {
    expect(() => simulateSignals(control([pwm]))).toThrow(/未连接/);
    for (const switchFrequency of [0, -1, Infinity, NaN]) {
      expect(() => simulateSignals(control([{ ...pwm, switchFrequency }]))).toThrow(/开关频率|有限/);
    }
    const doc = control([pwm, constant], [wire('C', 'P')]);
    expect(() => simulateSignals(doc, 1, 0.01)).toThrow(/减小步长/);
  });
});
