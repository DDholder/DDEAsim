import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { createUpdateComponentPropsCommand, computeModelDigest, createEmptyDocument, type ComponentDecl } from '@ddea/canvas';
import { InspectorPanel } from '../src/components/InspectorPanel.js';
import { ComponentParameters, parameterChanges, parameterDraft, parseParameters } from '../src/components/ComponentParameters.js';
import { freezeWired, newWiredCircuit, wiredDiagram } from '../src/wiredCircuit.js';
import { createDemoControlDocument } from './exampleDocuments.js';
import { instrumentCommand, instrumentDiagram } from '../src/measurements.js';
import { circuitTarget } from '../src/circuitExperiment.js';

function render(component: ComponentDecl, readOnly = false) {
  return renderToStaticMarkup(<InspectorPanel
    document={{ ...createDemoControlDocument(), components: [component] }} selectedIds={[component.id]}
    readOnly={readOnly} onExecuteCommand={vi.fn()} onOpenCBlockWizard={vi.fn()} onOpenPeerEditor={vi.fn()}
  />);
}

function edit(component: ComponentDecl, changes: Record<string, string>) {
  return parseParameters(component, { ...parameterDraft(component), ...changes });
}

function changed(component: ComponentDecl, fields: Record<string, string>) {
  const initial = parameterDraft(component);
  const result = edit(component, fields);
  if (result.error !== null) throw new Error(result.error);
  return createUpdateComponentPropsCommand(component.id, parameterChanges(initial, { ...initial, ...fields }, result.patch));
}

describe('L1 分级模型与功率用途', () => {
  it.each([
    [{ id: 'L1', type: 'L', value: 1e-4 }, { dcr: 0.05 }],
    [{ id: 'C1', type: 'C', value: 2.2e-4 }, { esr: 0.1, esl: 1e-8, leakageResistance: 1e6 }],
    [{ id: 'Q1', type: 'IGBT', thresholdVoltage: 5 }, { saturationVoltage: 1.3, onResistance: 0.02 }],
    [{ id: 'V1', type: 'Voltage', value: 24 }, { internalResistance: 0.4 }],
  ] as const)('%o 的工程参数完整保存，理想模型恢复原始摘要', (part, params) => {
    const doc = circuitTarget({ ...createEmptyDocument('circuit'), components: [part] });
    expect(render(part)).toContain('data-testid="component-model-level"');
    const fields = Object.fromEntries(Object.entries(params).map(([key, value]) => [key, String(value)]));
    const cmd = instrumentCommand(doc, changed(part, { modelLevel: 'engineering', ...fields }));
    const next = cmd.apply(doc);
    const saved = JSON.parse(JSON.stringify(next));
    const actual = instrumentDiagram(saved).components!.find(c => c.id === part.id)!;
    expect(actual).toEqual({ ...part, modelLevel: 'engineering', ...params });
    const html = render(actual);
    for (const key of Object.keys(params)) {
      expect(render(part)).not.toContain(`data-parameter="${key}"`);
      expect(html).toContain(`data-parameter="${key}"`);
      expect(edit(actual, { [key]: '-1' }).error).toBeTruthy();
      expect(edit(actual, { [key]: '1e999' }).error).toBeTruthy();
    }
    expect(computeModelDigest(saved)).not.toEqual(computeModelDigest(doc));
    const reset = instrumentCommand(saved, changed(actual, { modelLevel: 'ideal' }));
    const reverted = reset.apply(saved);
    expect(reverted.components).toStrictEqual([part]);
    expect(computeModelDigest(reverted)).toEqual(computeModelDigest(doc));
    expect(reset.revert(reverted)).toEqual(saved);
  });

  it('允许清空漏电阻，拒绝零值，且不把显示用的默认值写入旧电容', () => {
    const cap = { type: 'C', id: 'C', value: 1e-5 };
    const doc = { ...createEmptyDocument('circuit'), components: [cap] };
    const next = changed(cap, { modelLevel: 'engineering', leakageResistance: '1e6' }).apply(doc);
    const actual = next.components![0];
    expect(actual).toStrictEqual({ ...cap, modelLevel: 'engineering', leakageResistance: 1e6 });
    expect(edit(actual, { leakageResistance: '0' }).error).toContain('大于 0');
    const cleared = changed(actual, { leakageResistance: '' }).apply(next);
    expect(cleared.components![0]).not.toHaveProperty('leakageResistance');
    expect(render(actual, true)).toMatch(/<select[^>]*disabled/);
  });

  it.each(['R', 'VariableResistor'])('%s 可选择内部损耗，改回负载时恢复缺省', type => {
    const part = { type, id: 'R1' };
    const doc = { ...createEmptyDocument('circuit'), components: [part] };
    const next = changed(part, { powerRole: 'loss' }).apply(doc);
    expect(next.components![0]).toEqual({ ...part, powerRole: 'loss' });
    expect(render(part)).toContain('data-testid="resistor-power-role"');
    expect(changed(next.components![0], { powerRole: 'load' }).apply(next)).toStrictEqual(doc);
  });
});

describe('第二版接线的 L1 器件工程参数', () => {
  const mosfet = { id: 'Q', type: 'MOSFET', p: 'd', n: '0', gate: 'g' };
  function parse(part: ComponentDecl, changes: Record<string, string>) {
    const initial = parameterDraft(part, false, true);
    const draft = { ...initial, ...changes };
    const result = parseParameters(part, draft, undefined, true);
    if (result.error !== null) throw new Error(result.error);
    return parameterChanges(initial, draft, result.patch);
  }
  function html(part: ComponentDecl, wiringV2 = true, readOnly = false) {
    return renderToStaticMarkup(<ComponentParameters component={part} wiringV2={wiringV2}
      readOnly={readOnly} onExecuteCommand={vi.fn()} />);
  }

  it.each(['MOSFET', 'Mosfet', 'Switch', 'Diode', 'IGBT'])('%s 在器件绑定面板明确区分 L1 与 L2 温度', type => {
    const part: ComponentDecl = {
      id: 'Q', type, modelLevel: 'engineering', temperatureC: 45,
      temperatureCurve: [{ temperatureC: 0, onResistance: 0.01 }, { temperatureC: 90, onResistance: 0.02 }],
      l2Config: { tempC: 125 },
    };
    const doc = newWiredCircuit({ ...createEmptyDocument('circuit'), components: [part] });
    const rendered = renderToStaticMarkup(<InspectorPanel document={doc} selectedIds={['Q']}
      readOnly={false} onExecuteCommand={vi.fn()} onOpenCBlockWizard={vi.fn()} onOpenPeerEditor={vi.fn()} />);
    expect(rendered).toMatch(/data-testid="inspector-l1-model">[^<]*工程[^<]*固定 45 ℃/);
    expect(rendered).toContain('value="125"');
  });

  it.each([
    ['MOSFET', ['onResistance', 'offConductance', 'forwardVoltage', 'bodyResistance']],
    ['Mosfet', ['onResistance', 'offConductance', 'forwardVoltage', 'bodyResistance']],
    ['Switch', ['onResistance', 'offConductance']],
    ['Diode', ['forwardVoltage', 'onResistance', 'offConductance']],
  ] as const)('%s 可编辑自身字段，卡片绑定和旧接线不叠加新参数', (type, columns) => {
    const part = { id: 'D', type };
    expect(html(part)).toContain('data-testid="component-model-level"');
    expect(html(part, false)).not.toContain('data-testid="component-model-level"');
    expect(parameterDraft(part)).not.toHaveProperty('temperatureC');
    expect(parse(part, {})).toEqual({});
    const bound = { ...part, model: 'old.json' };
    expect(html(bound)).toContain('data-testid="component-card-binding"');
    expect(html(bound)).not.toContain('data-testid="component-model-level"');
    expect(() => parse(bound, { modelLevel: 'engineering' })).toThrow();
    expect(() => parse(bound, { onResistance: '0.02' })).toThrow();
    const preview = html({ ...part, modelLevel: 'engineering' });
    const fields = Object.fromEntries(columns.map((k, i) => [k, String(i + 1)]));
    expect(parse(part, { modelLevel: 'engineering', ...fields })).toEqual({
      modelLevel: 'engineering', ...Object.fromEntries(columns.map((k, i) => [k, i + 1])),
    });
    for (const key of columns) {
      expect(preview).toContain('data-parameter="' + key + '"');
      expect(() => parse(part, { modelLevel: 'engineering', [key]: '-1' })).toThrow();
      expect(() => parse(part, { modelLevel: 'engineering', [key]: '1e-320' })).toThrow();
    }
  });

  it('温度表多列粘贴、预览、保存、撤销、清空和切回理想模型', () => {
    const doc = newWiredCircuit({ ...createEmptyDocument('circuit'), components: [mosfet] });
    const patch = parse(mosfet, { modelLevel: 'engineering', temperatureC: '50', onResistance: '0.02',
      offConductance: '1e-9', temperatureCurve: '0\t0.01\t-\t0.7\r\n100\t0.03\t-\t0.5\r\n' });
    expect(patch).toStrictEqual({
      modelLevel: 'engineering', onResistance: 0.02, offConductance: 1e-9, temperatureC: 50,
      temperatureCurve: [{ temperatureC: 0, onResistance: 0.01, forwardVoltage: 0.7 },
        { temperatureC: 100, onResistance: 0.03, forwardVoltage: 0.5 }],
    });
    const command = createUpdateComponentPropsCommand(mosfet.id, patch);
    const next = command.apply(doc);
    const saved = JSON.parse(JSON.stringify(freezeWired(next)));
    const actual = wiredDiagram(saved).components!.find(c => c.id === mosfet.id)!;
    expect(actual).toMatchObject(patch);
    expect(command.revert(next)).toStrictEqual(doc);
    expect(parse(actual, { temperatureC: '50.0', temperatureCurve: '0, 1e-2, -, 0.7\n100, 3e-2, -, .5' })).toEqual({});
    expect(parse(actual, { temperatureC: '', temperatureCurve: '' })).toStrictEqual({
      temperatureC: undefined, temperatureCurve: undefined,
    });
    const rendered = html(actual, true, true);
    expect(rendered).toContain('data-testid="component-temperature-preview"');
    expect(rendered).toContain('0.6 V');
    expect(rendered).toMatch(/<textarea[^>]+disabled/);
    const reset = createUpdateComponentPropsCommand(actual.id, parse(actual, { modelLevel: 'ideal' }));
    expect(reset.apply(next).components).toStrictEqual([mosfet]);
  });

  it.each([
    ['L', 'dcr'], ['IGBT', 'saturationVoltage'], ['Diode', 'forwardVoltage'],
    ['MOSFET', 'onResistance'], ['Mosfet', 'onResistance'], ['Switch', 'onResistance'],
  ])('%s 允许负温和端点，旧入口不显示温度表', (type, key) => {
    const part: ComponentDecl = { id: 'D', type, modelLevel: 'engineering', ...(type === 'IGBT' && { model: 'old.json' }) };
    expect(html(part, false)).not.toContain('data-parameter="temperatureC"');
    expect(html(part)).toContain('data-parameter="temperatureC"');
    expect(parse(part, { temperatureC: '-273.15', temperatureCurve: '-273.15, 0\n0, 1' })).toStrictEqual({
      temperatureC: -273.15, temperatureCurve: [{ temperatureC: -273.15, [key]: 0 }, { temperatureC: 0, [key]: 1 }],
    });
  });

  it.each([
    ['', '0, 1\n50, 2'], ['20', ''], ['20', '20, 1'], ['20', '0, 1\n0, 2'], ['20', '30, 1\n0, 2'],
    ['-274', '-275, 1\n0, 2'], ['20', '-274, 1\n50, 2'], ['20', '0, 1\n15, 2'], ['20', '30, 1\n50, 2'],
    ['20', '0, 1\n50, -, 2'], ['20', '0, -\n50, -'], ['20', '0, 1\n50, -1'], ['20', '0, 1\n50, 1e999'],
    ['20', '0, 1\n50, 1e-320'], ['20', '0, 0\n100, 1e-308'], ['20', '0, 1,\n50, 2,'], ['20', '0, 1\n50, 1, 2, 3, 4, 5'],
    ['20', Array.from({ length: 65 }, (_, i) => i + ', 0').join('\n')],
  ])('拒绝不完整、越界或有歧义的温度表 %s ℃ %s', (temperatureC, temperatureCurve) => {
    expect(() => parse(mosfet, { modelLevel: 'engineering', temperatureC, temperatureCurve })).toThrow();
  });
});

describe('元件参数草稿', () => {
  it('多项输入在应用之前不修改模型，应用后可整组撤销', () => {
    const doc = createDemoControlDocument();
    const pi = doc.components![0];
    const initial = parameterDraft(pi);
    expect(edit(pi, { kp: '1e-', ki: '' }).error).toBeTruthy();
    const draft = { ...initial, kp: '2.3e-2', ki: '-.5', bias: '0.50' };
    const result = parseParameters(pi, draft);
    expect(parameterDraft(pi)).toEqual(initial);
    if (result.error !== null) throw new Error(result.error);
    const patch = parameterChanges(initial, draft, result.patch);
    expect(patch).toEqual({ kp: 0.023, ki: -0.5 });
    expect(parameterChanges(initial, initial, result.patch)).toEqual({});
    const command = createUpdateComponentPropsCommand(pi.id, patch);
    const applied = command.apply(doc);
    expect(applied.components![0]).toMatchObject({ kp: 0.023, ki: -0.5, clockId: pi.clockId });
    expect(command.revert(applied)).toEqual(doc);
  });

  it('传递函数保留有效的前导零，拒绝无效系数、非真有理式和首项为零的分母', () => {
    const block = { id: 'P', type: 'TransferFn', num: [1], den: [0.1, 1] };
    expect(edit(block, { num: '0，2, -1.5', den: '1e-3, 1' })).toEqual({
      patch: { num: [0, 2, -1.5], den: [0.001, 1] }, error: null,
    });
    for (const bad of ['', '1,,2', '2,', 'NaN,1', '1e999', '0x10', '1,2,3']) {
      expect(edit(block, { num: bad }).error).toBeTruthy();
    }
    expect(edit(block, { den: '0,1' }).error).toContain('分母');
  });

  it('电气单位、范围校验和旧定位属性不依赖英文参数名展示', () => {
    const resistor = { id: 'R1', type: 'R', value: 10 };
    const html = render(resistor);
    expect(html).toContain('data-testid="inspector-component"');
    expect(html).toContain('data-parameter="value"');
    expect(html).toContain('电阻');
    expect(html).toContain('Ω');
    expect(edit(resistor, { value: '0' }).error).toContain('大于 0');
    expect(edit({ id: 'V1', type: 'Voltage', value: 1 }, { value: '-12' }).error).toBeNull();
    expect(edit({ id: 'B', type: 'BuckAveragePlant', duty: 0.5 }, { duty: '1' }).error).toContain('占空比');
    expect(edit({ id: 'S', type: 'Saturation', lowerLimit: -1, upperLimit: 1 }, { lowerLimit: '2' }).error).toContain('下限');
  });

  it('本地 PWM 的开关频率只写入自身，不受原生 Buck 的时钟限制', () => {
    const pwm = { id: 'pwm', type: 'PWM' };
    const doc = { ...createDemoControlDocument(), components: [pwm] };
    expect(parameterDraft(pwm)).toEqual({ switchFrequency: '100', gateVoltage: '15' });
    expect(edit(pwm, { gateVoltage: '-1' }).error).toContain('高电平');
    expect(edit({ id: 'Q', type: 'IGBT' }, { thresholdVoltage: '0' }).error).toContain('阈值');
    const html = render(pwm);
    expect(html).toContain('data-parameter="switchFrequency"');
    expect(html).toContain('开关频率');
    expect(html).not.toContain('data-testid="signal-preview"');
    for (const text of ['0', '-2', '1e999', '']) expect(edit(pwm, { switchFrequency: text }).error).toContain('开关频率');
    const result = edit(pwm, { switchFrequency: '25.5' });
    if (result.error !== null) throw new Error(result.error);
    const cmd = createUpdateComponentPropsCommand(pwm.id, result.patch);
    const applied = cmd.apply(doc);
    expect(applied.components).toEqual([{ ...pwm, switchFrequency: 25.5, gateVoltage: 15 }]);
    expect(applied.experiment).toEqual(doc.experiment);
    expect(cmd.revert(applied)).toEqual(doc);
  });

  it('普通 PWM 使用同一参数面板，允许不对齐旧硬件时基的频率', () => {
    const pwm = { id: 'P2', type: 'PWM', switchFrequency: 120000, gateVoltage: 12 };
    const html = render(pwm);
    expect(html).toContain('data-parameter="switchFrequency"');
    expect(html).toContain('data-parameter="gateVoltage"');
    expect(html).not.toContain('simulation-end-time');
    for (const frequency of [25.5, 120000, 600000]) {
      expect(edit(pwm, { switchFrequency: String(frequency) }).error).toBeNull();
    }
  });

  it('求和器可调整输入符号自动识别多路端口（不限于 4 个），并兼容符号简写与逐端口权重', () => {
    const sum = { id: 'S', type: 'Sum', bias: 0, signs: [1, -1] };
    expect(edit(sum, { signs: '-1, 1' })).toMatchObject({ patch: { signs: [-1, 1] } });
    expect(edit(sum, { signs: '1, -1, 1, -1' })).toMatchObject({ patch: { signs: [1, -1, 1, -1] } });
    expect(edit(sum, { signs: '1, -1, 1, -1, 1, -1' })).toMatchObject({ patch: { signs: [1, -1, 1, -1, 1, -1] } });
    expect(edit(sum, { signs: '+-+-+-' })).toMatchObject({ patch: { signs: [1, -1, 1, -1, 1, -1] } });
    expect(edit(sum, { signs: '1, 2' }).error).toContain('至少两个');
    expect(edit(sum, { signs: '1' }).error).toContain('至少两个');
    expect(parameterDraft({ id: 'S6', type: 'Sum', bias: 0, signs: [1, -1, 1, -1, 1, -1] })).toEqual({
      bias: '0', signs: '1, -1, 1, -1, 1, -1',
    });
    const weighted = { ...sum, weights: { in1: 0.5 } };
    expect(parameterDraft(weighted)).toEqual({ bias: '0', weights: '0.5, -1' });
    expect(edit(weighted, { weights: '2, -0.5, 1, -1, 0.25, -0.25' })).toMatchObject({
      patch: { weights: { in1: 2, in2: -0.5, in3: 1, in4: -1, in5: 0.25, in6: -0.25 } },
    });
  });

  it('只读模式保留预览，禁用所有参数与提交按钮，保留 C-Block 入口', () => {
    const html = render({ id: 'S', type: 'SineWave' }, true);
    expect(html).toContain('data-testid="signal-preview"');
    expect(html.match(/<input[^>]*disabled/g)).toHaveLength(4);
    for (const action of ['apply', 'reset']) {
      expect(html).toMatch(new RegExp(`data-testid="parameters-${action}"[^>]*disabled`));
    }
    expect(render({ id: 'B', type: 'CBlock' })).toContain('data-testid="open-cblock-wizard-btn"');
  });
});

describe('信号源预览', () => {
  it.each(['Constant', 'Step', 'Ramp', 'SineWave', 'PulseGenerator', 'TriangleWave', 'Sawtooth', 'Clock'])(
    '%s 使用信号模块的默认值渲染有效的 SVG', type => {
      const html = render({ id: 'src', type });
      expect(html).toContain('data-testid="signal-preview"');
      expect(html).toContain('class="parameter-trace"');
      expect(html).not.toMatch(/NaN|Infinity|parameters-error/);
      if (type === 'Clock') expect(html).not.toContain('data-parameter=');
    },
  );

  it('波形随参数变化，无效频率或脉宽不显示误导曲线', () => {
    const wave = { id: 'src', type: 'SineWave', frequency: 10, phase: 0 };
    const trace = (phase: number) => render({ ...wave, phase }).match(/class="parameter-trace" d="([^"]+)"/)?.[1];
    expect(trace(Math.PI / 2)).not.toEqual(trace(0));
    expect(render(wave)).toContain('Hz');
    expect(render(wave)).toContain('rad');
    expect(edit(wave, { frequency: '0' }).error).toContain('频率');
    const invalid = render({ id: 'pulse', type: 'PulseGenerator', pulseWidth: 101 });
    expect(invalid).toContain('data-testid="parameters-error"');
    expect(invalid).not.toContain('data-testid="signal-preview"');
    expect(render({ ...wave, frequency: Number.MIN_VALUE })).toContain('超出波形预览范围');
  });

  it('延迟后的极窄脉冲也有完整的上升沿和下降沿', () => {
    const html = render({ id: 'P', type: 'PulseGenerator', phaseDelay: 1, period: 0.02, pulseWidth: 0.1 });
    const path = html.match(/class="parameter-trace" d="([^"]+)"/)?.[1];
    expect(path).toMatch(/V14\.00H[\d.]+V114\.00H[\d.]+V14\.00H[\d.]+V114\.00/);
  });
});
