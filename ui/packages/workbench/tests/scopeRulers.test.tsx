import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { OscilloscopeCanvas, type SignalSeries } from '@ddea/scope';
import {
  addRulerToState,
  cycleActiveRulerInState,
  getRulerDeltaInfo,
  initRulerState,
  moveRulerInState,
  removeRulerFromState,
  setDeltaPairSlotInState,
  swapDeltaPairInState,
  toggleRulerValuesInState,
} from '../src/scopeRulers.js';
import { ScopeReadingsTable, ScopeRulerStrip } from '../src/components/ScopeRulerBar.js';

const sampleSignals: SignalSeries[] = [
  {
    descriptor: { id: 'v_out', name: '输出电压', quantity: 'voltage', unit: 'V', kind: 'analog' },
    color: '#38bdf8',
    samples: [
      { time: 0, side: 'continuous', value: 0 },
      { time: 1e-3, side: 'continuous', value: 24 },
    ],
  },
  {
    descriptor: { id: 'i_L', name: '电感电流', quantity: 'current', unit: 'A', kind: 'analog' },
    color: '#4ade80',
    samples: [
      { time: 0, side: 'continuous', value: 1 },
      { time: 1e-3, side: 'continuous', value: 5 },
    ],
  },
];

describe('示波器测量标尺状态与通道读数界面', () => {
  it('支持添加、移动、切换、删除标尺并选择任意两条计算时间差', () => {
    let state = initRulerState(0, 1e-3);
    expect(state.rulers.map((r) => r.label)).toEqual(['C1', 'C2']);
    expect(getRulerDeltaInfo(state)?.deltaT).toBeCloseTo(5e-4, 12);

    // 添加第 3 条标尺 C3（默认落在 C1 与 C2 中点 500 µs）
    state = addRulerToState(state, 0, 1e-3);
    expect(state.rulers.map((r) => r.label)).toEqual(['C1', 'C2', 'C3']);
    expect(state.activeRulerId).toBe('c3');
    expect(state.rulers[2].time).toBeCloseTo(5e-4, 12);

    // 选择 C1 与 C3 计算时间差
    state = setDeltaPairSlotInState(state, 'to', 'c3');
    const d13 = getRulerDeltaInfo(state)!;
    expect(d13.from.label).toBe('C1');
    expect(d13.to.label).toBe('C3');
    expect(d13.deltaT).toBeCloseTo(2.5e-4, 12);
    expect(d13.frequencyHz).toBeCloseTo(4000, 6);

    // 互换两条标尺后得到反向时间差
    state = swapDeltaPairInState(state);
    expect(getRulerDeltaInfo(state)!.deltaT).toBeCloseTo(-2.5e-4, 12);

    // 移动 C3 后时间差实时更新
    state = moveRulerInState(state, 'c3', 8.5e-4);
    expect(getRulerDeltaInfo(state)!.deltaT).toBeCloseTo(-6e-4, 12);

    // 循环切换激活标尺与曲线读数开关
    state = cycleActiveRulerInState(state, 0, 1e-3);
    expect(state.activeRulerId).toBe('c1');
    state = toggleRulerValuesInState(state);
    expect(state.showRulerValues).toBe(false);

    // 删除全部标尺后再在画布点击定位可自动重建 C1
    state = removeRulerFromState(removeRulerFromState(removeRulerFromState(state, 'c1'), 'c2'), 'c3');
    expect(state.rulers).toHaveLength(0);
    expect(getRulerDeltaInfo(state)).toBeNull();
    state = moveRulerInState(state, 'c1', 4e-4);
    expect(state.rulers).toHaveLength(1);
    expect(state.rulers[0].time).toBeCloseTo(4e-4, 12);
  });

  it('渲染标尺栏、每条通道在各标尺处的数值以及所选两标尺的时间差与通道幅值差', () => {
    let state = initRulerState(0, 1e-3);
    state = addRulerToState(state, 0, 1e-3, 5e-4);
    state = setDeltaPairSlotInState(state, 'to', 'c3');
    const deltaInfo = getRulerDeltaInfo(state);

    const stripHtml = renderToStaticMarkup(
      React.createElement(ScopeRulerStrip, {
        rulers: state.rulers,
        activeRulerId: state.activeRulerId,
        deltaPair: state.deltaPair,
        deltaInfo,
        viewSpan: 1e-3,
        showRulerValues: state.showRulerValues,
        onAddRuler: vi.fn(),
        onRemoveRuler: vi.fn(),
        onSelectRuler: vi.fn(),
        onChangeDeltaSlot: vi.fn(),
        onSwapDeltaPair: vi.fn(),
        onToggleRulerValues: vi.fn(),
      }),
    );

    expect(stripHtml).toContain('data-testid="scope-add-ruler"');
    expect(stripHtml).toContain('data-testid="scope-delta-from"');
    expect(stripHtml).toContain('data-testid="scope-delta-to"');
    expect(stripHtml).toContain('C1');
    expect(stripHtml).toContain('C2');
    expect(stripHtml).toContain('C3');
    expect(stripHtml).toContain('250.0 µs');
    expect(stripHtml).toContain('4.000 kHz');

    const tableHtml = renderToStaticMarkup(
      React.createElement(ScopeReadingsTable, {
        signals: sampleSignals,
        rulers: state.rulers,
        activeRulerId: state.activeRulerId,
        deltaInfo,
        viewSpan: 1e-3,
        onSelectRuler: vi.fn(),
        onRemoveRuler: vi.fn(),
      }),
    );

    // v_out 在 C1(250µs)=6V, C2(750µs)=18V, C3(500µs)=12V, Δ(C3-C1)=+6V
    expect(tableHtml).toContain('v_out');
    expect(tableHtml).toContain('6.000 V');
    expect(tableHtml).toContain('18.00 V');
    expect(tableHtml).toContain('12.00 V');
    expect(tableHtml).toContain('+6.000 V');
    // i_L 在 C1=2A, C2=4A, C3=3A, Δ(C3-C1)=+1A
    expect(tableHtml).toContain('i_L');
    expect(tableHtml).toContain('2.000 A');
    expect(tableHtml).toContain('4.000 A');
    expect(tableHtml).toContain('3.000 A');
    expect(tableHtml).toContain('+1.000 A');

    const canvasHtml = renderToStaticMarkup(
      React.createElement(OscilloscopeCanvas, {
        fixtureId: 'ruler-test',
        signals: sampleSignals,
        events: [],
        viewStart: 0,
        viewEnd: 1e-3,
        cursor1: state.rulers[0].time,
        cursor2: state.rulers[1].time,
        activeCursor: 1,
        rulers: state.rulers,
        activeRulerId: state.activeRulerId,
        deltaPair: state.deltaPair,
        showRulerValues: true,
        onViewChange: vi.fn(),
        onCursorChange: vi.fn(),
      }),
    );
    expect(canvasHtml).toContain('data-ruler-count="3"');
    expect(canvasHtml).toContain('拖动可横纵平移');
  });
});
