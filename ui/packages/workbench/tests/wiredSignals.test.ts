import { createEmptyDocument, type ComponentDecl, type ConnectionDecl, type PortDecl, type SchematicDocument } from '@ddea/canvas';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { compileWiredSignals, wiredSignalId } from '../src/wiredSignals.js';
import { createCatalogComponent, filterCatalog } from '../src/componentCatalog.js';
import { CircuitSimulation, circuitSettingsIssue } from '../src/components/CircuitSimulation.js';
import { defaultRun } from '../src/components/SimulationSettings.js';
import type { CircuitControl } from '../src/circuitExperiment.js';

function doc(components: ComponentDecl[] = [], connections: ConnectionDecl[] = []): SchematicDocument {
  return { ...createEmptyDocument('circuit'), components, connections,
    experiment: { wiringVersion: 2, workload: { kind: 'circuit-l1' }, endTime: 0.01, samplePeriod: 1e-4 } };
}
const pin = (instanceId: string, portId = 'out') => ({ instanceId, portId });
const line = (from: string, to: string, input = 'in', output = 'out') => ({ from: pin(from, output), to: pin(to, input) });
const branch = (id: string, type: string, p = 'bus', n = '0') => ({ id, type, p, n });
const controls = (d: SchematicDocument) => compileWiredSignals(d).experiment!.controls as CircuitControl[];

describe('第二版信号接线编译', () => {
  it('同一测量接反馈和多个示波器，移除所有示波器不改变控制任务与 PWM 激励', () => {
    const d = doc([branch('Q', 'IGBT', 'bus', 'sw'), { ...branch('P', 'PWM', 'gate', 'sw'), tickPeriod: 1e-8, lowVoltage: -3 },
      { id: 'V', type: 'MeasurementProbe' }, { id: 'ref', type: 'Constant', value: 5 },
      { id: 'error', type: 'Sum', signs: [1, -1] }, { id: 'ctrl', type: 'PI', kp: 0.2, ki: 12, samplePeriod: 2e-6 },
      { id: 'limit', type: 'Saturation', lowerLimit: 0, upperLimit: 1 }],
    [line('P', 'V', 'p'), line('P', 'V', 'n', 'ref'), line('V', 'error', 'in2'), line('ref', 'error', 'in1'),
      line('error', 'ctrl'), line('ctrl', 'limit'), line('limit', 'P')]);
    d.components![0].gate = 'gate';
    const before = structuredClone(d);
    const compiled = compileWiredSignals(d);
    expect(d).toEqual(before);
    expect(compiled.components).toEqual([before.components![0],
      { id: 'P', type: 'Voltage', p: 'gate', n: 'sw', pwmDrive: 'P', value: 15, lowVoltage: -3 }]);
    expect(compiled.experiment).toMatchObject({
      drives: [{ id: 'P', control: 'limit', frequency: 100000, tickPeriod: 1e-8 }],
      observations: { pairs: [{ p: 'gate', n: 'sw' }] },
      controls: [{ id: 'ref', unit: 'V' }, { id: 'error', weights: [1, -1], inputs: ['ref', 'V["gate","sw"]'], unit: 'V' },
        { id: 'ctrl', type: 'PI', inputs: ['error'], kp: 0.2, period: 2e-6, unit: '1' }, { id: 'limit', type: 'Limit', min: 0, max: 1 }],
    });
    d.components!.push({ id: 'S1', type: 'Scope' }, { id: 'S2', type: 'Scope' });
    d.connections!.push(line('V', 'S1', 'in1'), line('V', 'S2', 'in2'), line('P', 'S2', 'in1', 'commandDuty'));
    d.experiment!.samplePeriod = 3e-5;
    expect(controls(d)).toEqual(compiled.experiment!.controls);
    expect(['commandDuty', 'appliedDuty', 'gateState'].map(p => wiredSignalId(d, pin('P', p))))
      .toEqual(['Y["P"]', 'D["P"]', 'G["P"]']);
    expect(wiredSignalId(d, pin('Q', 'gateState'))).toBe('G["Q"]');
    expect(wiredSignalId(d, pin('P', 'out'))).toBeUndefined();
    d.connections!.splice(2, 1);
    expect(() => controls(d)).toThrow('error.in2');
  });

  it('阻值与受控电压、电流源绑定数值任务，直接支路控制保留连续方程', () => {
    const d = doc([{ id: 'load', type: 'Step', initialValue: 12, finalValue: 6, stepTime: 0.00023, extra: true },
      branch('R', 'VariableResistor'), branch('A', 'Ammeter'), branch('E', 'ControlledVoltage'),
      branch('I', 'ControlledCurrent'), { id: 'k', type: 'Gain', outputUnit: 'V', gain: -1 },
      { ...branch('F', 'CCCS'), controlMode: 'wired', value: -2 }],
    [line('load', 'R', 'resistance'), line('A', 'k'), line('k', 'E'), line('A', 'I'), line('A', 'F')]);
    const compiled = compileWiredSignals(d);
    expect(compiled.components).toMatchObject([{ id: 'R', signalControl: 'load' }, { id: 'A' },
      { id: 'E', type: 'Voltage', signalControl: 'k' }, { id: 'I', type: 'Current', signalControl: '__sample_I' },
      { id: 'F', type: 'CCCS', controlBranch: 'A', value: -2 }]);
    expect(controls(d)).toMatchObject([{ type: 'Source', unit: 'Ω',
      source: { id: 'load', type: 'Step', stepTime: 0.00023, initialValue: 12, finalValue: 6 } },
    { type: 'ZOH', inputs: ['I["A"]'], unit: 'A' }, { type: 'Gain', inputs: ['I["A"]'], unit: 'V' }]);
    expect(controls(d)[0].source).not.toHaveProperty('extra');
    delete d.components![5].outputUnit;
    expect(() => controls(d)).toThrow('单位冲突');
  });

  it('独立电压表和电流表按物理子步计量，反向功率与能量沿同一来源传递', () => {
    const d = doc([branch('R', 'R'), branch('A', 'Ammeter', 'in', 'bus'), { id: 'V', type: 'MeasurementProbe' },
      { id: 'P', type: 'PowerMeter', sign: -1 }, { id: 'E', type: 'EnergyMeter', sign: -1 },
      { id: 'eff', type: 'SystemAnalysis' }, { id: 'scope', type: 'Scope' }],
    [line('R', 'V', 'p', 'p'), line('R', 'V', 'n', 'n'), line('V', 'P', 'voltage'), line('A', 'P', 'current'),
      line('P', 'E', 'power'), line('P', 'eff', 'input'), line('P', 'eff', 'load'), line('E', 'scope', 'in1')]);
    expect(wiredSignalId(d, pin('P'))).toBe('W["A",-1,"bus","0"]');
    expect(wiredSignalId(d, pin('E'))).toBe('J["A",1,"bus","0"]');
    expect(controls(d)).toEqual([]);
    d.connections!.pop();
    d.connections!.pop();
    expect(() => controls(d)).toThrow('eff.load');
    expect(() => controls(doc([{ id: 'P', type: 'PowerMeter', targetId: 'R' }, branch('R', 'R')]))).toThrow('P.voltage');
  });

  it('斜坡、正弦、三角和仿真时间在未指定采样周期时保留连续求值', () => {
    for (const type of ['Ramp', 'SineWave', 'TriangleWave', 'Clock']) {
      const d = doc([{ id: 'S', type: 'Scope' }], [line('x', 'S', 'in1')]);
      const source = createCatalogComponent(d, type, 'x');
      d.components!.push(source);
      expect(controls(d)[0]).not.toHaveProperty('period');
      source.samplePeriod = 3e-6;
      expect(controls(d)[0]).toMatchObject({ period: 3e-6, phase: 0 });
    }
  });

  it('数值功率表按需要编译乘积与积分任务，断开后不计算派生量', () => {
    const d = doc([{ id: 'V', type: 'Constant' }, { id: 'I', type: 'Constant' }, { id: 'P', type: 'PowerMeter' },
      { id: 'S', type: 'SystemAnalysis' }, { id: 'E', type: 'EnergyMeter' }],
    [line('V', 'P', 'voltage'), line('I', 'P', 'current'), line('P', 'E', 'power'),
      line('P', 'S', 'input'), line('P', 'S', 'load')]);
    expect(controls(d)).toMatchObject([{ id: 'V', unit: 'V' }, { id: 'I', unit: 'A' },
      { id: 'P', type: 'Product', unit: 'W' }, { id: '__energy_P', type: 'Integrator', unit: 'J' }]);
    d.components!.splice(3, 1);
    d.connections!.splice(3);
    expect(controls(d)).toEqual([]);
  });

  it('对外输入和子层端口有明确方向，展开前保留 B 引用，区分同名端口', () => {
    const d = doc([{ id: 'scale', type: 'Gain', gain: 2 }, { id: 'S', type: 'Scope' }],
      [line('self', 'scale', 'in', 'input'), line('scale', 'child', 'input'), line('child', 'self', 'output', 'output'),
        line('child', 'S', 'in1', 'output')]);
    const port = (direction: 'input' | 'output'): PortDecl =>
      ({ name: '信号', direction, portId: direction, kind: 'signal', unit: 'V', dtype: 'double', width: 1, clockId: 'sample' });
    d.ports = [port('input'), port('output')];
    d.instances = [{ instanceId: 'child', interfaceVersion: '1.0', targetProjectId: 'child', relativePath: 'child.ddec', ports: d.ports }];
    const compiled = compileWiredSignals(d);
    expect(compiled.connections).toEqual([]);
    expect(compiled.experiment).toMatchObject({ controls: [{ id: 'scale', unit: 'V', inputs: ['B["self","input"]'] }],
      signalBindings: [{ instanceId: 'child', portId: 'input', source: 'Y["scale"]', unit: 'V' },
        { instanceId: 'self', portId: 'output', source: 'B["child","output"]', unit: 'V' }] });
    expect(wiredSignalId(d, pin('child', 'output'))).toBe('B["child","output"]');
    d.connections!.push(line('self', 'child', 'input', 'input'));
    expect(() => controls(d)).toThrow('多个信号驱动');
  });

  it('显式时钟控制 ADC、就绪触发 ISR，电流保护独立连接使能输入', () => {
    const d = doc();
    const make = (type: string, id: string) => createCatalogComponent(d, type, id);
    d.components = [make('ClockSource', 'clk'), make('ADC', 'adc'), make('ISR', 'irq'),
      make('Comparator', 'cmp'), make('PWM', 'pwm'), make('Constant', 'threshold'),
      make('Constant', 'cmd'), branch('A', 'Ammeter')];
    d.connections = [line('clk', 'adc', 'trig', 'trig'), line('cmd', 'adc'), line('adc', 'irq', 'trig', 'ready'),
      line('adc', 'irq'), line('irq', 'pwm'), line('threshold', 'cmp', 'in1'), line('A', 'cmp', 'in2'),
      line('cmp', 'pwm', 'enable')];
    const compiled = compileWiredSignals(d);
    expect(compiled.experiment!.drives).toMatchObject([{ id: 'pwm', control: 'irq', enable: 'cmp' }]);
    const clocks = controls(d);
    expect(clocks[0]).toMatchObject({ type: 'ADC', inputs: ['cmd'], period: 1e-5, window: 1e-7, latency: 2e-7 });
    expect(clocks[1]).toMatchObject({ type: 'ISR', inputs: ['adc'], period: 1e-5, latency: 8e-7 });
    expect(clocks[1].phase).toBeCloseTo(3e-7, 15);
    expect(clocks[2]).toMatchObject({ type: 'Comparator', inputs: ['threshold', 'I["A"]'], unit: '1' });
    d.connections.shift();
    expect(() => controls(d)).toThrow('adc.trig');
  });

  it('新版元件库和仿真设置只展示可直接接线的模型参数', () => {
    const d = doc();
    const names = filterCatalog('circuit', '', true).flatMap(g => g.items.map(i => i.type));
    expect(names).toEqual(expect.arrayContaining(['Gain', 'Sum', 'PI', 'PID', 'Comparator', 'ControlledVoltage', 'ControlledCurrent',
      'SignalInput', 'SignalOutput', 'ADC', 'ISR', 'ClockSource']));
    expect(names).not.toContain('ControlledSource');
    expect(createCatalogComponent(d, 'Comparator', 'cmp')).toMatchObject({ outputMode: 'numeric', samplePeriod: 1e-5 });
    expect(createCatalogComponent(d, 'CCVS', 'cc')).toMatchObject({ controlMode: 'wired' });
    const html = renderToStaticMarkup(createElement(CircuitSimulation, {
      draft: d, run: defaultRun, update: () => {}, set: () => {},
    }));
    expect(html).toContain('circuit-endTime');
    for (const id of ['circuit-sources', 'circuit-controls', 'circuit-drives', 'joint-create']) expect(html).not.toContain(id);
    expect(circuitSettingsIssue(d, '0')).toContain('断点');
  });

  it('电路接线模式下的求和器按输入符号自动编译多路输入与权重（含超过 4 路）', () => {
    const d = doc();
    d.components = [
      { id: 'a', type: 'Constant', value: 10, unit: 'V' },
      { id: 'b', type: 'Constant', value: 3, unit: 'V' },
      { id: 'c', type: 'Constant', value: 5, unit: 'V' },
      { id: 'd', type: 'Constant', value: 2, unit: 'V' },
      { id: 'e', type: 'Constant', value: 8, unit: 'V' },
      { id: 'f', type: 'Constant', value: 4, unit: 'V' },
      { id: 'sum6', type: 'Sum', signs: [1, -1, 1, -1, 1, -1], bias: 0, samplePeriod: 1e-5 },
      { id: 'scope', type: 'Scope' },
    ];
    d.connections = [
      line('a', 'sum6', 'in1'), line('b', 'sum6', 'in2'),
      line('c', 'sum6', 'in3'), line('d', 'sum6', 'in4'),
      line('e', 'sum6', 'in5'), line('f', 'sum6', 'in6'),
      line('sum6', 'scope', 'in1'),
    ];
    const blocks = controls(d);
    expect(blocks.find(b => b.id === 'sum6')).toMatchObject({
      type: 'Sum',
      inputs: ['a', 'b', 'c', 'd', 'e', 'f'],
      weights: [1, -1, 1, -1, 1, -1],
      unit: 'V',
    });
  });
});
