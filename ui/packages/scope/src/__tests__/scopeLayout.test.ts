import { describe, expect, it } from 'vitest';
import {
  eventRuler,
  panTarget,
  panVertical,
  scopeLayout,
  wheelTarget,
  zoomVertical,
  AXIS,
  RULER,
} from '../scopeLayout.js';

const event = (sequence: number, time: number) => ({
  key: { sequence, time, stableId: 'pwm', priority: 0, microstep: 0, tick: sequence },
});

describe('多通道示波器可读性', () => {
  it('滚轮按坐标轴分区，滚动后的纵轴定向到当前轨道', () => {
    const layout = scopeLayout(1024, 440, 12);
    const { left, pitch } = layout;
    const hit = wheelTarget(layout, left - 2, RULER + 20, pitch * 4);
    expect(hit).toMatchObject({ horizontal: false, vertical: true, lane: 4 });
    expect(hit.laneY).toBeCloseTo(20);
    expect(wheelTarget(layout, left + 10, 440 - AXIS + 1, 0))
      .toMatchObject({ horizontal: true, vertical: false });
    expect(wheelTarget(layout, left + 30, RULER + 40, 0))
      .toMatchObject({ horizontal: true, vertical: true, lane: 0 });
  });

  it('纵轴按指针幅值缩放，可逆且拒绝退化量程', () => {
    const start = { minY: -4, maxY: 4 };
    const result = zoomVertical(start, 31, 112, 0.5);
    expect(result).toEqual({ minY: -1, maxY: 3 });
    expect(zoomVertical(result, 31, 112, 2)).toEqual(start);
    expect(zoomVertical(start, 31, 112, 0)).toEqual(start);
  });

  it('纵轴平移与上下留白一致，向下拖使曲线下移且往返可逆', () => {
    const start = { minY: 0, maxY: 10 };
    // height = 112 -> 有效绘图高 100px，向下拖 20px 时量程整体 +2，曲线下移 20px
    const down = panVertical(start, 20, 112);
    expect(down).toEqual({ minY: 2, maxY: 12 });
    const back = panVertical(down, -20, 112);
    expect(back).toEqual(start);
    expect(panVertical(start, 0, 112)).toBe(start);
    expect(panVertical(start, Number.NaN, 112)).toBe(start);
  });

  it('拖拽平移按区域区分纵轴、横轴与绘图区，并计入滚动后的轨道号', () => {
    const layout = scopeLayout(1024, 440, 12);
    const { left, pitch } = layout;
    // 左侧纵轴刻度区：仅纵向平移，且命中滚入视口的第 4 轨
    expect(panTarget(layout, left - 12, RULER + 20, pitch * 4)).toEqual({
      horizontal: false,
      vertical: true,
      lane: 4,
    });
    // 底部时间轴区：仅横向平移
    expect(panTarget(layout, left + 40, 440 - AXIS + 4, 0)).toMatchObject({
      horizontal: true,
      vertical: false,
    });
    // 波形绘图区：横纵双向平移
    expect(panTarget(layout, left + 40, RULER + 30, 0)).toEqual({
      horizontal: true,
      vertical: true,
      lane: 0,
    });
    // 顶部事件标尺区：不触发波形平移
    expect(panTarget(layout, left + 40, RULER - 8, 0)).toMatchObject({
      horizontal: false,
      vertical: false,
    });
  });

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
