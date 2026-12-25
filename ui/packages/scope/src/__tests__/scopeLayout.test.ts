import { describe, expect, it } from 'vitest';
import { eventRuler, scopeLayout, AXIS, RULER } from '../scopeLayout.js';

const event = (sequence: number, time: number) => ({
  key: { sequence, time, stableId: 'pwm', priority: 0, microstep: 0, tick: sequence },
});

describe('多通道示波器可读性', () => {
  it('密集事件只占顶部标尺的有限列，选中位置不被取整', () => {
    const events = Array.from({ length: 12001 }, (_, i) => event(i, i / 12000));
    const { bins, selectedX } = eventRuler(events, 0, 1, 800, 1001);
    expect(bins.size).toBeLessThanOrEqual(161);
    expect([...bins.values()].reduce((n, b) => n + b.count, 0)).toBe(events.length);
    expect(selectedX).toBeCloseTo(1001 / 15);
  });

  it('同一时刻的多个微步共用一个标记，视窗外不显示选中线', () => {
    const events = [event(0, 0), event(1, 1), event(2, 1), event(3, 2), event(4, 3)];
    const { bins, selectedX } = eventRuler(events, 1, 2, 640, 0);
    expect([...bins.values()]).toEqual([{ x: 0, count: 2 }, { x: 640, count: 1 }]);
    expect(selectedX).toBeNull();
    expect(eventRuler(events, 1, 2, 640, 1).selectedX).toBe(0);
  });

  it.each([120, 190, 280, 390, 720])('高度 %i 时九轨允许滚到末尾且不侵占时间轴', height => {
    const { pitch, scrollHeight, plotHeight } = scopeLayout(720, height, 9);
    expect(pitch).toBeGreaterThanOrEqual(60);
    expect(pitch * 9 - scrollHeight).toBeCloseTo(plotHeight);
    expect(RULER + plotHeight + AXIS).toBe(height);
  });

  it('单看和叠加使用全高，窄画布减少时间刻度', () => {
    const single = scopeLayout(400, 350, 1);
    expect(single.scrollHeight).toBe(0);
    expect(single.pitch).toBe(single.plotHeight);
    expect(single.divisions).toBeLessThan(scopeLayout(1150, 350, 1).divisions);
    expect(single.plotWidth / single.divisions).toBeGreaterThan(96);
  });
});
