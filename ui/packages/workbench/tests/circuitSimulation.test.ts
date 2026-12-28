import { describe, expect, it } from 'vitest';
import { ensureDocumentView, type SchematicDocument } from '@ddea/canvas';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { circuitSettingsIssue } from '../src/components/CircuitSimulation.js';
import { SimulationSettings, defaultRun } from '../src/components/SimulationSettings.js';
import { createDemoCircuitDocument } from './exampleDocuments.js';
import { resolveCircuitDocument } from '../src/measurements.js';

function doc(patch: Record<string, unknown>): SchematicDocument {
  return { kind: 'circuit', schemaVersion: '1.0', interfaceVersion: '1.0', projectId: 'settings', ports: [],
    experiment: { workload: { kind: 'circuit-l1' }, endTime: 1e-3, samplePeriod: 1e-5, ...patch } };
}
describe('通用 L1 参数', () => {
  it('只有专用整机分析元件启用统计，工程模型和用途标记不会开启', () => {
    const document = ensureDocumentView(doc({}));
    document.components = [{ id: 'C', type: 'C', modelLevel: 'engineering', esr: 0.02 }];
    const render = () => renderToStaticMarkup(createElement(SimulationSettings, {
      local: false, selection: null, document, settings: defaultRun, onClose() {}, onApply() {},
    }));
    expect(render()).toContain('请在画布上放置整机分析元件');
    document.view!.instruments = { components: [{ id: 'report', type: 'SystemAnalysis' }], connections: [] };
    expect(render()).toContain('已放置整机分析元件');
    expect(render()).not.toContain('自动开启统计');
  });
  it('通用电路将既有调制器计入驱动数量，显示实际连接状态', () => {
    const document = resolveCircuitDocument(createDemoCircuitDocument());
    const render = () => renderToStaticMarkup(createElement(SimulationSettings, {
      local: false, selection: null,
      document, settings: defaultRun, onClose() {}, onApply() {},
    }));
    expect(render()).toContain('PWM 驱动（1）');
    expect(render()).toContain('Q1 门极 · PWM_1');
    expect(render()).not.toContain('feedback-p');
    expect(render()).not.toContain('已接到 duty');
    document.view!.voltageLinks = [];
    expect(render()).toContain('Q1 门极 · 未连接');
  });
  it('允许不同速率的采样控制，并拒绝缺失的控制通道', () => {
    const controls = [{ id: 'a', type: 'Gain', gain: 0.1, inputs: ['V["bus","0"]'], period: 1e-6, phase: 0 },
      { id: 'b', type: 'ZOH', inputs: ['a'], period: 2e-6, phase: 1e-6 }];
    const drives = [{ id: 'carrier', control: 'b', frequency: 20000, phase: 0.5, deadTime: 1e-7 }];
    expect(circuitSettingsIssue(doc({ controls, drives }), '5')).toBeUndefined();
    expect(circuitSettingsIssue(doc({ drives }), '')).toContain('控制块');
    expect(circuitSettingsIssue(doc({ controls: [controls[1], controls[1]] }), '')).toContain('重复');
    expect(circuitSettingsIssue(doc({ drives: [{ ...drives[0], phase: 1 }] }), '')).toContain('相位');
  });
  it('不允许非正步长、越界阶跃或无效断点', () => {
    expect(circuitSettingsIssue(doc({ maxStep: 0 }), '')).toContain('步长');
    expect(circuitSettingsIssue(doc({ sources: [{ component: 's', time: 1, value: 1 }] }), '')).toContain('阶跃');
    expect(circuitSettingsIssue(doc({}), '0')).toContain('断点');
  });
});
