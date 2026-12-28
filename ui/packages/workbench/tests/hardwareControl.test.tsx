/// <reference types="vite/client" />
import type { SchematicDocument } from '@ddea/canvas';
import type { DiscreteEventRecord } from '@ddea/scope';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import m2 from '../../../../tests/control/unified/joint/m2.ddec?raw';
import m3 from '../../../../tests/control/unified/joint/m3.ddec?raw';
import { JointBindings } from '../src/components/JointBindings.js';
import { HardwareTimeline } from '../src/components/HardwareTimeline.js';
import { couplingIssue, couplingOf } from '../src/coupling.js';
import { adcInputs, gateNames, hardwareIssue, switchDrive, type HardwareDriver } from '../src/hardwareDrive.js';
import { hasHardwareSamples, sampleIndex, sampleTrace } from '../src/hardwareTrace.js';

function fixture() {
  const doc: SchematicDocument = JSON.parse(m3);
  const { drivers, measurements } = couplingOf(doc)!;
  return { doc, measurements, d: drivers[0] as HardwareDriver };
}

describe('M3 外设设置', () => {
  it('从原接线选择唯一模拟测量，显式切换 M2 → M3 → M2 只改驱动字段', () => {
    const model: SchematicDocument = JSON.parse(m2);
    const old = couplingOf(model)!;
    const { doc, d, measurements } = fixture();
    const inputs = adcInputs(model, old.measurements, old.drivers[0]);
    expect(inputs.map(v => v.portId)).toEqual(['measurement']);
    expect(switchDrive(old.drivers[0], 'hardware', inputs)).toEqual(d);
    expect(switchDrive(d, 'synchronous', inputs)).toEqual(old.drivers[0]);
    expect(couplingIssue(doc)).toBeUndefined();
    expect(hardwareIssue(doc, { ...d, adc: { ...d.adc, portId: 'reference' } }, measurements)).toContain('ADC');
    const html = renderToStaticMarkup(<JointBindings draft={doc} set={vi.fn()} />);
    for (const key of ['adc-port', 'side', 'window', 'conversion', 'bits', 'rounding', 'delay', 'busy', 'load',
      'alignment', 'dead', 'period', 'low', 'add-write', 'protection-kind']) {
      expect(html).toContain(`data-testid="hardware-${key}-0"`);
    }
    expect(html).toContain('初始周期 100 个计数');
    expect(html).toContain('0.3 µs');
  });

  it('时基、装载、中心对齐、比较值、计数、量程和变频写入均拒绝越界，不替换为理想 PWM', () => {
    const { doc, d, measurements } = fixture();
    for (const patch of [
      { tickSeconds: 3e-7 }, { tickSeconds: 1e-7 + 1e-18 }, { loadPoint: 'peak' }, { deadTicks: -1 }, { initialDuty: 0.9999 },
      { alignment: 'center', tickSeconds: 4e-7 },
      { adc: { ...d.adc, upper: d.adc.lower } }, { adc: { ...d.adc, bits: 33 } },
      { isr: { ...d.isr, writeDelayTicks: 1.5 } },
      { periodWrites: [{ tick: 1, periodTicks: 10, compareTicks: 10 }] },
      { periodWrites: [{ tick: 3, periodTicks: 10, compareTicks: 1 }, { tick: 2, periodTicks: 10, compareTicks: 2 }] },
    ] as Partial<HardwareDriver>[]) expect(hardwareIssue(doc, { ...d, ...patch }, measurements)).toBeTruthy();
    expect(hardwareIssue(doc, { ...d, alignment: 'center', initialDuty: 1, loadPoint: 'zeroAndPeak',
      periodWrites: [{ tick: 18, periodTicks: 36, compareTicks: 18 }] }, measurements)).toBeUndefined();
    expect(d.mode).toBe('hardware');
  });

  it('低管标识独立，电流保护限定电感电阻，阈值与释放方向相符', () => {
    const { doc, d } = fixture();
    d.lowDrive = d.id;
    expect(couplingIssue(doc)).toContain('低管');
    d.lowDrive = 'low';
    expect(gateNames(d)).toEqual([d.id, 'low']);
    d.protection = { kind: 'current', component: 'L1', sign: -1, direction: 'falling', threshold: -1, release: -1.1, latched: true };
    expect(couplingIssue(doc)).toContain('释放');
    d.protection.release = -0.9;
    expect(couplingIssue(doc)).toBeUndefined();
    d.protection.component = 'C1';
    expect(couplingIssue(doc)).toContain('电阻');
  });
});

function event(source: string, tick: number, fields: Record<string, unknown> = {}): DiscreteEventRecord {
  const peripheral = /^(adc|pwm|isr)\./.test(source) || source === 'control.sample';
  return {
    key: { sequence: tick, tick: tick * 1e5, time: tick / 1e7, microstep: 0, priority: 0, stableId: source }, source,
    stateChanges: { left: 0, right: 1, ...(peripheral && { drive: 'pwm', hardwareTick: tick, tick: tick * 1e5 }), ...fields },
  };
}

function chain(write: number) {
  return [
    event('pwm.load', 0, { right: 50, period: 100, version: 0, enable: 1, lowDrive: 'low' }),
    event('adc.trigger', 0),
    event('adc.latch', 1, { sourceTick: 0, left: 12, right: 13, sample: 12 }),
    event('adc.ready', 3, { sourceTick: 0, sample: 12, right: 12.003, code: 2048, saturated: false }),
    event('isr.start', 3, { sourceTick: 0, dtTicks: 100, readyTick: 3, writeTick: write, deadlineTick: 100, missedDeadline: write >= 100 }),
    event('control.sample', 3, { sourceTick: 0, path: ['ctrl'], inputs: { measurement: 12.003 }, outputs: { duty: 0.5 } }),
    event('controller.out', 3, { path: ['ctrl'], clockId: 'sample', tick: 300000, sequence: 0, right: 0.5 }),
    event('controller.out', 3, { path: ['other'], clockId: 'sample', tick: 300000, sequence: 0, right: 0.7 }),
    event('pwm.load', 100, { period: 100, right: 50, version: 0, enable: 1, lowDrive: 'low' }),
    event('isr.write', write, { sourceTick: 0, shadow: 50, shadowPeriod: 100, right: 0.5, enable: 1 }),
    event('gate.pwm', 102), event('pwm.compare', 150, { right: 50, down: false }),
    event('protection.pwm', 150.5, { threshold: 0.48, value: 0.48, unit: 'A', timeTolerance: 1e-10 }),
    event('gate.pwm', 150.5, { left: 1, right: 0 }),
    event('pwm.load', 200, { period: 100, version: 0, enable: 1, lowDrive: 'low' }),
    event('gate.low', 202),
  ].sort((a, b) => a.key.time - b.key.time).map((e, sequence) => ({ ...e, key: { ...e.key, sequence } }));
}

function first(events: DiscreteEventRecord[]) {
  return sampleTrace(events, 'pwm', sampleIndex(events).groups.get('pwm')![0]);
}

describe('逐拍查看硬件记录', () => {
  it.each([[99, 100], [100, 200], [101, 200]])('写回 %i 只关联后续首次有效装载 %i', (write, load) => {
    const events = chain(write), trace = first(events);
    expect(events[trace.load].stateChanges?.hardwareTick).toBe(load);
    expect(trace.rows.filter(r => r.event.source === 'controller.out')).toHaveLength(1);
    expect(hasHardwareSamples(events)).toBe(true);
    expect(trace.complement).toBe(load === 200 ? 1 : undefined);
  });

  it('保留锁存两侧、量化码、截止时刻、影子值和未被量化的保护时间', () => {
    const events = chain(11);
    const html = renderToStaticMarkup(<HardwareTimeline events={events} onLocate={vi.fn()} />);
    for (const text of ['量化码 2048', 't⁻ 12，t⁺ 13', '预计写回 11', '截止 100', '本拍命令装载', '影子比较值 50',
      '活动比较值', '时间误差界', '15.05', '实际主门极']) expect(html).toContain(text);
    expect(html).not.toContain('undefined');
    expect(first(events).gate).toBe(0);
  });

  it('分别识别写回覆盖、截尾、ADC 忙、ISR 合并与挂起失效', () => {
    const records = chain(11).filter(e => e.key.time < 1e-5);
    expect(first(records).state).toContain('尚无后续装载');
    const covered = first([...records, event('pwm.write', 98), event('pwm.load', 100)]);
    expect(covered.load).toBe(-1);
    expect(covered.state).toContain('被覆盖');
    expect(first([event('adc.drop', 0)]).state).toContain('未采样');
    expect(first([event('adc.trigger', 0), event('isr.drop', 3, { sourceTick: 0 })]).state).toContain('已丢弃');
    const pending = [event('adc.trigger', 0), event('isr.pending', 3, { sourceTick: 0 }),
      event('adc.trigger', 100), event('isr.coalesce', 103, { sourceTick: 100 })];
    expect(first(pending).state).toContain('替代');
  });

  it('跨实例同名控制块按路径和实际触发定位，采样拍序号与控制任务序号独立', () => {
    const eventB = event('controller.out', 103, { path: ['b'], tick: 10300000, clockId: 'sample', sequence: 0 });
    const events = [event('adc.trigger', 0), event('adc.drop', 0, { drive: 'b' }), event('adc.trigger', 100, { drive: 'b' }),
      event('control.sample', 103, { path: ['a'], sourceTick: 0 }),
      event('control.sample', 103, { drive: 'b', path: ['b'], sourceTick: 100 }), eventB];
    const selected = sampleIndex(events, eventB);
    expect(selected).toMatchObject({ drive: 'b', ordinal: 1 });
    expect(selected.groups.size).toBe(2);
    expect(sampleTrace(events, 'b', selected.groups.get('b')![1]).rows.map(r => r.index)).toEqual([2, 4, 5]);
  });

  it('从低管事件反查有效命令，不把同计数写入误认为已经生效', () => {
    const events = [event('adc.trigger', 0), event('isr.write', 11, { sourceTick: 0 }),
      event('pwm.load', 100, { lowDrive: 'lo' }), event('adc.trigger', 100),
      event('isr.write', 100, { sourceTick: 100 }), event('gate.lo', 102),
      event('pwm.load', 200, { lowDrive: 'lo' }), event('adc.trigger', 200), event('gate.lo', 202)];
    expect(sampleIndex(events, events[5]).ordinal).toBe(0);
    expect(sampleIndex(events, events[6]).ordinal).toBe(1);
    expect(sampleIndex(events, events[8]).ordinal).toBe(1);
  });
});
