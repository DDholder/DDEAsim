import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { createUpdateComponentPropsCommand, type ComponentDecl } from '@ddea/canvas';
import { InspectorPanel } from '../src/components/InspectorPanel.js';
import { BuckPwmParameters, parameterChanges, parameterDraft, parseParameters } from '../src/components/ComponentParameters.js';
import { checkBuckFrequency, createDemoControlDocument } from '../src/workbenchState.js';

function render(component: ComponentDecl, readOnly = false) {
  return renderToStaticMarkup(<InspectorPanel
    document={{ ...createDemoControlDocument(), components: [component] }} selectedIds={[component.id]}
    readOnly={readOnly} onExecuteCommand={vi.fn()} onOpenCBlockWizard={vi.fn()} onOpenPeerEditor={vi.fn()}
  />);
}

function edit(component: ComponentDecl, changes: Record<string, string>) {
  return parseParameters(component, { ...parameterDraft(component), ...changes });
}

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

  it('内置 PWM 独立显示周期，越界不允许提交，最近频率保留完整精度', () => {
    const dialog = (frequency: number) => renderToStaticMarkup(
      <BuckPwmParameters frequency={frequency} onApply={vi.fn()} onClose={vi.fn()} />,
    );
    const valid = dialog(50000);
    expect(valid).toContain('data-testid="studio-dialog"');
    expect(valid).toMatch(/data-testid="simulation-switch-frequency"[^>]*value="50000"/);
    expect(valid).toContain('20.0 µs');
    expect(valid).toContain('data-testid="pwm-reset"');
    expect(valid).not.toContain('simulation-end-time');
    expect(valid).not.toMatch(/data-testid="pwm-apply"[^>]*disabled/);
    for (const hz of [10000, 500000]) expect(checkBuckFrequency(hz)).toBeUndefined();
    for (const hz of [9999, 500001]) {
      const invalid = dialog(hz);
      expect(invalid).toMatch(/data-testid="pwm-apply"[^>]*disabled/);
      expect(invalid).not.toContain('data-testid="pwm-nearest"');
    }
    expect(dialog(120000)).toContain('data-testid="pwm-nearest"');
    const nearest = checkBuckFrequency(120000)?.nearest;
    expect(nearest).toEqual(1e7 / 83);
    expect(checkBuckFrequency(nearest!)).toBeUndefined();
    // 按频率差而不是周期差选择，避免跨过两个可用频率的中点。
    expect(checkBuckFrequency(487900)?.nearest).toBe(1e7 / 21);
  });

  it('求和器可调整输入符号，并兼容已有的逐端口权重', () => {
    const sum = { id: 'S', type: 'Sum', bias: 0, signs: [1, -1] };
    expect(edit(sum, { signs: '-1, 1' })).toMatchObject({ patch: { signs: [-1, 1] } });
    expect(edit(sum, { signs: '1, 2' }).error).toContain('两个输入');
    const weighted = { ...sum, weights: { in1: 0.5 } };
    expect(parameterDraft(weighted)).toEqual({ bias: '0', weights: '0.5, -1' });
    expect(edit(weighted, { weights: '2, -0.5' })).toMatchObject({ patch: { weights: { in1: 2, in2: -0.5 } } });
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
