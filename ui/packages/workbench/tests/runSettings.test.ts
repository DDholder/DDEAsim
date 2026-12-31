import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { defaultRun, frequencyGrid, settingsError, SimulationSettings } from '../src/components/SimulationSettings.js';
import { circuitSettingsIssue } from '../src/components/CircuitSimulation.js';
import { applyCanvasCommand, createBlankWorkspace, prepareJobRun, undoWorkbench } from '../src/workbenchState.js';

describe('各仿真档位独立校验', () => {
  it('L1 设置不显示或校验 PWM，连续、断点与本地运行都能选择新窗口或嵌入', () => {
    const doc = createBlankWorkspace('circuit').history.present;
    const render = (local: boolean, breakpoint: string, expand = defaultRun.expand) => {
      const props = { document: doc, settings: { ...defaultRun, breakpoint, expand }, onApply: vi.fn(), onClose: vi.fn() };
      return renderToStaticMarkup(createElement(SimulationSettings, { ...props, local, selection: null }));
    };
    for (const local of [false, true]) {
      for (const breakpoint of local ? [''] : ['', '5']) {
        const html = render(local, breakpoint);
        expect(html).toContain(`data-testid="${local ? 'simulation-stop' : 'circuit-endTime'}"`);
        expect(html).not.toMatch(/simulation-switch-frequency|开关频率|断点运行在画布下方/);
        expect(html).not.toMatch(/data-testid="simulation-apply"[^>]*disabled/);
        expect(html).toContain('data-testid="simulation-display"');
        expect(html).toMatch(/value="scope" selected="">新窗口/);
        expect(render(local, breakpoint, false)).toMatch(/value="drawer" selected="">嵌入画布下方/);
      }
    }
  });

  it('空白电路可切换分析档位，器件任务不提供依赖旧记录的短窗', () => {
    const document = createBlankWorkspace('circuit').history.present;
    for (const level of ['L0', 'L1', 'L2'] as const) {
      const html = renderToStaticMarkup(createElement(SimulationSettings, {
        document, settings: { ...defaultRun, level, device: { ...defaultRun.device, kind: 'dpt' } },
        onClose: vi.fn(), onApply: vi.fn(), local: false, selection: null,
      }));
      expect(html).toContain('data-testid="simulation-level"');
      expect(html).toContain(['simulation-lower', 'circuit-endTime', 'l2-kind'][Number(level[1])]);
      expect(html).not.toContain('value="shortWindow"');
    }
  });

  it('V2 电气开关提供真实记录的提交区间和永久开环标签', () => {
    const document = createBlankWorkspace('circuit').history.present;
    document.components = [{ id: 'Q', type: 'IGBT', gate: 'g' }];
    const html = renderToStaticMarkup(createElement(SimulationSettings, {
      document, settings: { ...defaultRun, level: 'L2' }, local: false, selection: null,
      onClose: vi.fn(), onApply: vi.fn(),
    }));
    for (const text of ['开环重放（不向 L1 反馈）', 'l2-originCommit', 'l2-startCommit', 'l2-endCommit', '正向电感电流']) {
      expect(html).toContain(text);
    }
    expect(html).not.toContain('采用框选区间');
  });

  it('空白工作台没有预设拓扑，停止时间可独立编辑和撤销，冻结快照不跟随撤销变化', () => {
    const before = createBlankWorkspace('circuit');
    const doc = before.history.present;
    expect(doc.components ?? []).toHaveLength(0);
    expect(doc.ports).toEqual([]);
    expect(doc.experiment?.workload).toEqual({ kind: 'circuit-l1' });
    const endTime = 0.00100005;
    const next = { ...doc, experiment: { ...doc.experiment, endTime } };
    expect(circuitSettingsIssue(next, '')).toBeUndefined();
    const edited = applyCanvasCommand(before, {
      label: '修改时钟', category: 'model', apply: () => next, revert: () => doc,
    });
    const { frozenDocument } = prepareJobRun(edited);
    expect(undoWorkbench(edited).history.present.experiment).toEqual(doc.experiment);
    expect(frozenDocument.experiment?.endTime).toBe(endTime);
    expect(frozenDocument.experiment?.switchFrequency).toBeUndefined();
    expect(edited.history.modelRevision).toBe(before.history.modelRevision + 1);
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
