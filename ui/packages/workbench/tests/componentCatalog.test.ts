import { createEmptyDocument, getComponentTypeDescriptor } from '@ddea/canvas';
import { describe, expect, it } from 'vitest';
import { canPlaceComponent, componentLabel, createCatalogComponent, filterCatalog } from '../src/componentCatalog.js';
import { signalDefaults } from '../src/signals.js';

describe('元件目录和放置参数', () => {
  it.each(['circuit', 'control'] as const)('逐项验证 %s 的端口来源、默认值和放置限制', kind => {
    const doc = createEmptyDocument(kind, 'catalog');
    const before = structuredClone(doc);
    const entries = filterCatalog(kind).flatMap(group => group.items);
    expect(entries).toHaveLength(kind === 'circuit' ? 30 : 25);
    if (kind === 'circuit') {
      expect(entries.map(entry => entry.type)).toEqual(expect.arrayContaining(['Ammeter', 'MeasurementProbe']));
    }
    for (const { type, descriptor, capabilities } of entries) {
      expect(descriptor).toBe(getComponentTypeDescriptor(type));
      expect(canPlaceComponent(kind, type)).toBe(true);
      expect(canPlaceComponent(kind, type, true)).toBe(false);
      expect(canPlaceComponent(kind === 'control' ? 'circuit' : 'control', type)).toBe(capabilities.placement === 'shared');
      const part = createCatalogComponent(doc, type, 'x');
      expect(part).toStrictEqual(createCatalogComponent(doc, type, 'x'));
      expect(part).toMatchObject({ id: 'x', type, ...signalDefaults(type) });
    }
    expect(doc).toEqual(before);
  });

  it('拒绝跨域和未知类型，别名只改变显示，不重写类型', () => {
    const doc = createEmptyDocument('circuit', 'catalog');
    expect(componentLabel('Mosfet')).toBe('MOSFET');
    expect(componentLabel('ZOH')).toBe('零阶保持');
    expect(componentLabel('Custom')).toBe('Custom');
    expect(createCatalogComponent(doc, 'MOSFET', 'Q1')).toEqual({ id: 'Q1', type: 'MOSFET' });
    for (const type of ['Mosfet', 'PI', 'Custom', 'constructor', '__proto__']) {
      expect(canPlaceComponent(doc.kind, type)).toBe(false);
      expect(() => createCatalogComponent(doc, type, 'X')).toThrow('当前工程不能放置元件');
    }
  });

  it('探针只读观察，混合端口和触发端口保持独立语义', () => {
    const items = [...filterCatalog('circuit'), ...filterCatalog('control')].flatMap(group => group.items);
    const probe = items.find(item => item.type === 'MeasurementProbe')!;
    expect(probe.capabilities).toEqual({
      placement: 'circuit', connection: 'bridge', persistence: 'instrumentOrModel',
      execution: 'observer', measurement: 'differential',
    });
    expect(probe.descriptor.ports.map(p => [p.portId, p.kind, p.unit])).toEqual([
      ['p', 'physical', 'V'], ['n', 'physical', 'V'], ['out', 'signal', 'V'],
    ]);
    for (const type of ['PWM', 'VariableResistor']) {
      expect(items.find(item => item.type === type)?.capabilities.connection).toBe('bridge');
    }
    expect(items.find(item => item.type === 'ClockSource')?.capabilities.measurement).toBe('none');
  });

  it('保留电气参数和工程特有的开关频率', () => {
    const doc = createEmptyDocument('circuit', 'catalog');
    const part = (type: string) => createCatalogComponent(doc, type, type + '_1');
    expect(part('R').value).toBe(10);
    expect(part('L')).toMatchObject({ value: 1e-4, initialCurrent: 0 });
    expect(part('C')).toMatchObject({ value: 2.2e-4, initialVoltage: 0 });
    expect(part('IGBT').thresholdVoltage).toBe(5);
    expect(part('Voltage').value).toBe(24);
    expect(part('Current').value).toBe(1);
    for (const type of ['VCVS', 'VCCS', 'ControlledSource']) expect(part(type).gain).toBe(1);
    expect(part('PWM')).toMatchObject({ switchFrequency: 100, gateVoltage: 15 });
    doc.experiment = { workload: { kind: 'circuit-l1' }, switchFrequency: 20000 };
    expect(part('PWM')).toMatchObject({ switchFrequency: 100000, gateVoltage: 15 });
  });

  it('控制器继承首个时钟，传递函数、求和器和 C-Block 不共享可变参数', () => {
    const doc = createEmptyDocument('control', 'catalog');
    const part = (type: string) => createCatalogComponent(doc, type, 'Part_1');
    doc.clocks = [];
    expect(part('PI')).toMatchObject({ kp: 0.01, ki: 10, clockId: 'sample' });
    doc.clocks = [{ clockId: 'fast', period: 1e-6 }];
    expect(part('PID')).toMatchObject({ kp: 0.01, ki: 10, kd: 0, filterRadS: 1000, clockId: 'fast' });
    expect(part('Sum').signs).not.toBe(part('Sum').signs);
    expect(part('TransferFn').den).not.toBe(part('TransferFn').den);
    const first = part('CBlock');
    first.cblock!.inputs![0].id = 'modified';
    expect(part('CBlock')).toMatchObject({
      blockName: 'part_1', cblock: { blockName: 'part_1', inputs: [{ id: 'u', dtype: 'double', width: 1 }] },
    });
  });
});
