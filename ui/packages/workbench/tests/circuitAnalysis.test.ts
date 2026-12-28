/// <reference types="vite/client" />
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { createEmptyDocument, type SchematicDocument } from '@ddea/canvas';
import source from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import { circuitAnalysis } from '../src/circuitAnalysis.js';
import { TuningBodePanel } from '../src/components/TuningBodePanel.js';

function fixture(): SchematicDocument {
  return JSON.parse(source);
}

describe('从当前电路生成 Buck L0 分析', () => {
  it('新版按实际 PWM 端子与装载拍数求工作点，拒绝错误参考端、阈值与动态控制', () => {
    const doc: SchematicDocument = {
      ...createEmptyDocument('circuit'),
      experiment: { wiringVersion: 2, workload: { kind: 'circuit-l1' }, endTime: 1e-3 },
      components: [
        { type: 'Voltage', id: 'V', p: 'in', n: '0', value: 24 },
        { type: 'IGBT', id: 'Q', p: 'in', n: 'sw', gate: 'g', thresholdVoltage: 5 },
        { type: 'Diode', id: 'D', p: '0', n: 'sw' },
        { type: 'L', id: 'L', p: 'sw', n: 'out', value: 1e-3 },
        { type: 'C', id: 'C', p: 'out', n: '0', value: 2.2e-4 },
        { type: 'R', id: 'load', p: 'out', n: '0', value: 12 },
        { type: 'PWM', id: 'P', p: 'g', n: 'sw', switchFrequency: 100000, gateVoltage: 15, tickPeriod: 1e-7 },
        { type: 'Constant', id: 'duty', value: 0.333 },
      ],
      connections: [{ from: { instanceId: 'duty', portId: 'out' }, to: { instanceId: 'P', portId: 'in' } }],
    };
    expect(circuitAnalysis(doc)).toMatchObject({ request: { plant: { switchingHz: 100000, duty: 0.33 }, ts: 1e-5 } });
    const pwm = doc.components![6];
    pwm.n = 'out';
    expect(circuitAnalysis(doc).error).toContain('直连');
    pwm.n = 'sw';
    pwm.gateVoltage = 5;
    expect(circuitAnalysis(doc).error).toContain('阈值');
    pwm.gateVoltage = 15;
    doc.components![7] = { type: 'Step', id: 'duty', stepTime: 1e-5, initialValue: 0.3, finalValue: 0.4 };
    expect(circuitAnalysis(doc).error).toContain('固定占空比');
  });
  it('从默认组合工程生成阶跃前的功率级请求，不套用人工设计或外部 PI 参数', () => {
    const doc = fixture();
    expect(circuitAnalysis(doc)).toEqual({ request: {
      plant: { kind: 'buckAverage', vin: 24, l: 0.0001, c: 0.00022, rLoad: 12, switchingHz: 100000, duty: 0.5 },
      ts: 0.00001, method: { kind: 'zoh' },
    } });
    expect(doc).toEqual(fixture());
  });

  it('L0 不静默忽略 L1 工程元件的寄生参数', () => {
    const doc = fixture();
    Object.assign(doc.components!.find(p => p.type === 'L')!, { modelLevel: 'engineering', dcr: 0.05 });
    expect(circuitAnalysis(doc).error).toContain('工程参数');
  });

  it('按端子和驱动时钟读取修改后的值，与元件标识、排列和首个时钟无关', () => {
    const doc = fixture();
    const parts = doc.components!.reverse();
    Object.assign(parts.find(p => p.type === 'Voltage')!, { id: 'V2', value: 36 });
    parts.find(p => p.type === 'L')!.value = 0.00015;
    Object.assign(parts.find(p => p.type === 'C')!, { value: 0.00033, initialVoltage: 9 });
    parts.find(p => p.type === 'R')!.value = 8;
    doc.experiment!.switchFrequency = 200000;
    doc.clocks![0].period = 0.00002;
    doc.clocks!.unshift({ clockId: 'other', period: 0.001 });
    expect(circuitAnalysis(doc).request).toMatchObject({
      plant: { vin: 36, l: 0.00015, c: 0.00033, rLoad: 8, switchingHz: 200000, duty: 0.25 },
      ts: 0.000005,
    });
  });

  it('波特图首次渲染显示实际请求快照，保留手动来源且不显示预设控件', () => {
    const document = fixture();
    document.components!.find(p => p.type === 'R')!.value = 9;
    const { request } = circuitAnalysis(document);
    document.components!.find(p => p.type === 'R')!.value = 7;
    const html = renderToStaticMarkup(createElement(TuningBodePanel, {
      document, selectedIds: [], result: null, circuitRequest: request, onAnalyze: () => {},
    }));
    expect(html).toContain('value="circuit" selected');
    expect(html).toContain('data-testid="tuning-circuit-summary"');
    expect(html).toContain('负载 9 Ω');
    expect(html).toContain('100000 Hz');
    expect(html).toContain('value="buck_l0"');
    expect(html).not.toContain('data-testid="tuning-kp"');
    expect(html).not.toContain('data-testid="tuning-buck-point"');
  });

  it.each<[string, (doc: SchematicDocument) => void]>([
    ['根工程', doc => { doc.kind = 'control'; }],
    ['接线', doc => { doc.components!.find(p => p.type === 'Diode')!.n = 'out'; }],
    ['重复', doc => { doc.components![0].id = doc.components![1].id; }],
    ['额外元件', doc => { doc.components!.push({ id: 'R2', type: 'R', p: 'in', n: '0', value: 10 }); }],
    ['独立节点', doc => { doc.connections!.push({ from: { instanceId: 'L1', portId: 'p' }, to: { instanceId: 'L1', portId: 'n' } }); }],
    ['电感', doc => { doc.components!.find(p => p.type === 'L')!.value = 0; }],
    ['负载', doc => { doc.components!.find(p => p.type === 'R')!.value = Infinity; }],
    ['初始电压', doc => { delete doc.components!.find(p => p.type === 'C')!.initialVoltage; }],
    ['开关频率', doc => { delete doc.experiment!.switchFrequency; }],
    ['阈值', doc => { doc.experiment!.gateVoltage = 5; }],
    ['占空比', doc => { doc.components!.find(p => p.type === 'Switch')!.drive = 'other'; }],
    ['采样周期', doc => { doc.clocks = []; }],
    ['唯一时钟', doc => { doc.clocks!.push({ clockId: 'sample', period: 0.00002 }); }],
    ['数值范围', doc => { doc.components!.find(p => p.type === 'L')!.value = Number.MIN_VALUE; }],
    ['DCM', doc => { doc.components!.find(p => p.type === 'R')!.value = 40; }],
  ])('拒绝不支持的电路或工作点并明确提示：%s', (reason, edit) => {
    const doc = fixture();
    edit(doc);
    expect(circuitAnalysis(doc)).toEqual({ error: expect.stringContaining(reason) });
  });
});
