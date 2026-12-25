import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { defaultRun, frequencyGrid, settingsError, SimulationSettings, timingError } from '../src/components/SimulationSettings.js';
import { applyBuckTiming, createDemoWorkspace, prepareJobRun, undoWorkbench } from '../src/workbenchState.js';

describe('各仿真档位独立校验', () => {
  it('L1 设置不显示或校验 PWM，连续、断点与本地运行都能选择新窗口或嵌入', () => {
    const doc = createDemoWorkspace('circuit').history.present;
    const render = (local: boolean, breakpoint: string, expand = defaultRun.expand) => renderToStaticMarkup(createElement(SimulationSettings, {
      document: { ...doc, experiment: { ...doc.experiment, switchFrequency: 120000 } },
      local, settings: { ...defaultRun, breakpoint, expand }, selection: null, onApply: vi.fn(), onClose: vi.fn(),
    }));
    for (const local of [false, true]) {
      for (const breakpoint of local ? [''] : ['', '5']) {
        const html = render(local, breakpoint);
        expect(html).toContain(`data-testid="simulation-${local ? 'stop' : 'end-time'}"`);
        expect(html).not.toMatch(/simulation-switch-frequency|开关频率|PWM|断点运行在画布下方/);
        expect(html).not.toMatch(/data-testid="simulation-apply"[^>]*disabled/);
        expect(html).toContain('data-testid="simulation-display"');
        expect(html).toMatch(/value="scope" selected="">新窗口/);
        expect(render(local, breakpoint, false)).toMatch(/value="drawer" selected="">嵌入画布下方/);
      }
    }
  });

  it('单独修改停止时间或 PWM 时保留另一项，分别可撤销，运行中不能修改', () => {
    const before = createDemoWorkspace('circuit');
    const pwm = applyBuckTiming(before, { switchFrequency: 50000 });
    const stopped = applyBuckTiming(pwm, { endTime: 0.001 });
    const changed = applyBuckTiming(stopped, { switchFrequency: 200000 });
    expect(stopped.history.present.experiment).toMatchObject({ endTime: 0.001, switchFrequency: 50000 });
    expect(undoWorkbench(changed).history.present.experiment).toEqual(stopped.history.present.experiment);
    expect(undoWorkbench(stopped).history.present.experiment).toEqual(pwm.history.present.experiment);
    expect(applyBuckTiming(stopped, { endTime: 0.001 })).toBe(stopped);
    expect(applyBuckTiming(stopped, { switchFrequency: 120000 })).toBe(stopped);
    expect(applyBuckTiming(stopped, { endTime: NaN })).toBe(stopped);
    const { state, frozenDocument } = prepareJobRun(changed);
    expect(frozenDocument.experiment).toMatchObject({ endTime: 0.001, switchFrequency: 200000 });
    expect(applyBuckTiming(state, { switchFrequency: 100000 })).toBe(state);
  });

  it('Buck 的停止时间和频率进入运行快照，撤销不会改动已冻结的实验', () => {
    const before = createDemoWorkspace('circuit');
    const timing = { endTime: 0.000045, switchFrequency: 50000 };
    const edited = applyBuckTiming(before, timing);
    expect(applyBuckTiming(edited, timing)).toBe(edited);
    const { frozenDocument } = prepareJobRun(edited);
    expect(undoWorkbench(edited).history.present.experiment).toEqual(before.history.present.experiment);
    expect(frozenDocument.experiment).toMatchObject({ ...timing, workload: { kind: 'buck-g1' } });
    expect(edited.history.modelRevision).toBe(before.history.modelRevision + 1);
  });

  it('Buck 允许非整周期停止，不静默舍入无法表示的开关周期或停止时刻', () => {
    const valid = { endTime: 0.000045, switchFrequency: 50000 };
    expect(timingError(valid)).toBeUndefined();
    for (const endTime of [0.2, 1]) expect(timingError({ ...valid, endTime })).toBeUndefined();
    for (const endTime of [NaN, 0, 1.5e-7, 1.0000001]) expect(timingError({ ...valid, endTime })).toContain('停止时间');
    for (const switchFrequency of [0, 120000, 600000]) expect(timingError({ ...valid, switchFrequency })).toContain('开关');
  });

  it('按给定角频率生成对数频点，并拦截倒序及非整数点数', () => {
    const valid = { ...defaultRun, level: 'L0' as const, lower: '10', upper: '1000', points: '3' };
    expect(settingsError(valid, false, 1)).toBeUndefined();
    expect(frequencyGrid(valid).map(Math.round)).toEqual([10, 100, 1000]);
    expect(settingsError({ ...valid, lower: '1000' }, false, 1)).toContain('角频率');
    expect(settingsError({ ...valid, points: '12.1' }, false, 1)).toContain('频点数');
  });

  it('原生工程只接受正整数断点，空白表示连续运行', () => {
    for (const breakpoint of ['0', '-1', '3.5', 'Infinity']) {
      expect(settingsError({ ...defaultRun, breakpoint }, false, 0)).toContain('断点');
    }
    expect(settingsError(defaultRun, false, 0)).toBeUndefined();
  });

  it('本地设置验证步长和含首拍的总采样点数', () => {
    expect(settingsError({ ...defaultRun, step: '2' }, true, 1)).toContain('步长');
    const long = { ...defaultRun, step: '1e-5' };
    expect(settingsError(long, true, 4)).toBeUndefined();
    expect(settingsError(long, true, 5)).toContain('采样点');
    expect(settingsError({ ...long, step: '' }, true, 1)).toContain('步长');
  });

  it('L2 校验短窗而不误用其他模式的断点或步长', () => {
    const s = { ...defaultRun, level: 'L2' as const, step: '', breakpoint: '-2' };
    expect(settingsError(s, false, 1)).toBeUndefined();
    expect(settingsError({ ...s, device: { ...s.device, startUs: '0.03' } }, false, 1)).toContain('0.1 µs');
  });
});
