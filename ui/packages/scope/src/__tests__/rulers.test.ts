import { describe, expect, it } from 'vitest';
import {
  computeRulerDelta,
  createDefaultRulers,
  createNextRuler,
  formatChannelDelta,
  layoutVerticalLabels,
  probeSignalAtTime,
  resolveRulerPair,
  updateRulerPairSelection,
  type EnvelopeSignalTrace,
  type SignalSeries,
} from '../index.js';

function makeAnalogSignal(id: string, unit: string, points: [number, number][]): SignalSeries {
  return {
    descriptor: { id, name: id, quantity: 'voltage', unit, kind: 'analog' },
    samples: points.map(([time, value]) => ({ time, side: 'continuous' as const, value })),
  };
}

describe('测量标尺模型、通道求值与时间差计算', () => {
  it('新增标尺在可视最大空隙放置，并在删除后复用最小空闲编号', () => {
    const defaults = createDefaultRulers(0, 1e-3);
    expect(defaults.map((r) => [r.id, r.label, r.time])).toEqual([
      ['c1', 'C1', 2.5e-4],
      ['c2', 'C2', 7.5e-4],
    ]);

    const c3 = createNextRuler(defaults, 0, 1e-3);
    expect(c3.id).toBe('c3');
    expect(c3.label).toBe('C3');
    expect(c3.time).toBeCloseTo(5e-4, 12);

    const withoutC2 = [defaults[0], c3];
    const recreated = createNextRuler(withoutC2, 0, 1e-3);
    expect(recreated.id).toBe('c2');
    expect(recreated.label).toBe('C2');
    expect(recreated.time).toBeCloseTo(7.5e-4, 12);
  });

  it('可任意选择两条标尺计算时间差与等效频率，选同标尺时自动互换', () => {
    const r1 = createDefaultRulers(0, 1e-3);
    const r3 = createNextRuler(r1, 0, 1e-3, 6e-4);
    const rulers = [...r1, r3];

    const pair13 = updateRulerPairSelection(rulers, ['c1', 'c2'], 'to', 'c3');
    expect(pair13).toEqual(['c1', 'c3']);

    const delta13 = computeRulerDelta(rulers, pair13);
    expect(delta13).not.toBeNull();
    expect(delta13!.from.id).toBe('c1');
    expect(delta13!.to.id).toBe('c3');
    expect(delta13!.deltaT).toBeCloseTo(3.5e-4, 12);
    expect(delta13!.frequencyHz).toBeCloseTo(1 / 3.5e-4, 6);

    // 将起始标尺选成当前终止标尺时自动互换，产生反向 Δt
    const swapped = updateRulerPairSelection(rulers, pair13, 'from', 'c3');
    expect(swapped).toEqual(['c3', 'c1']);
    const delta31 = computeRulerDelta(rulers, swapped);
    expect(delta31!.deltaT).toBeCloseTo(-3.5e-4, 12);

    // 删除其中一条后自动回退到剩余有效配对；仅剩 1 条时返回 null
    expect(resolveRulerPair([rulers[0], rulers[1]], ['c1', 'c3'])).toEqual(['c1', 'c2']);
    expect(resolveRulerPair([rulers[0]], ['c1', 'c2'])).toBeNull();
  });

  it('统一求值支持原始样本插值、跳变点、包络区间及双标尺通道幅值差', () => {
    const vOut = makeAnalogSignal('v_out', 'V', [
      [0, 0],
      [1e-3, 20],
    ]);
    const rA = probeSignalAtTime(vOut, undefined, 2.5e-4);
    const rB = probeSignalAtTime(vOut, undefined, 7.5e-4);
    expect(rA.inRange).toBe(true);
    expect(rA.plotValue).toBeCloseTo(5, 10);
    expect(rA.text).toBe('5.000 V');
    expect(rB.plotValue).toBeCloseTo(15, 10);
    expect(formatChannelDelta(rA, rB, 'V')).toBe('+10.00 V');
    expect(formatChannelDelta(rB, rA, 'V')).toBe('-10.00 V');

    // 跳变点同时展示 t⁻ 与 t⁺
    const gate: SignalSeries = {
      descriptor: { id: 'pwm', name: 'PWM', quantity: 'logic', unit: 'V', kind: 'discrete' },
      samples: [
        { time: 0, side: 'continuous', value: 0 },
        { time: 5e-4, side: 'left', value: 0 },
        { time: 5e-4, side: 'right', value: 15 },
        { time: 1e-3, side: 'continuous', value: 15 },
      ],
    };
    const jumpReading = probeSignalAtTime(gate, undefined, 5e-4);
    expect(jumpReading.atDiscontinuity).toBe(true);
    expect(jumpReading.text).toContain('t⁻=0 V');
    expect(jumpReading.text).toContain('t⁺=15.00 V');

    // 共享缓冲包络数据求值
    const envSignal: SignalSeries = {
      descriptor: { id: 'i_L', name: '电感电流', quantity: 'current', unit: 'A', kind: 'analog' },
      samples: [],
    };
    const envTrace: EnvelopeSignalTrace = {
      descriptor: envSignal.descriptor,
      bucketCount: 1,
      bucketFloats: new Float64Array([0, 1e-3, 1.5, 2.5, 1.5, 2.5]),
      jumpCount: 0,
      jumpFloats: new Float64Array(0),
    };
    const envReading = probeSignalAtTime(envSignal, envTrace, 5e-4);
    expect(envReading.inRange).toBe(true);
    expect(envReading.plotValue).toBeCloseTo(2.0, 10);
    expect(envReading.text).toBe('[1.500 A, 2.500 A]');
  });

  it('叠加模式下垂直标签避让排版不重叠且不超出绘图边界', () => {
    const ys = layoutVerticalLabels(
      [
        { y: 100, height: 16 },
        { y: 102, height: 16 },
        { y: 104, height: 16 },
      ],
      40,
      200,
      2,
    );
    expect(ys).toHaveLength(3);
    expect(ys[0]).toBeGreaterThanOrEqual(40);
    expect(ys[1] - ys[0]).toBeGreaterThanOrEqual(18);
    expect(ys[2] - ys[1]).toBeGreaterThanOrEqual(18);
    expect(ys[2] + 16).toBeLessThanOrEqual(200);
  });
});
