import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { SweepCurveInput, SweepOverlayResult } from '../src/bridge.js';
import { SweepOverlayPanel } from '../src/components/SweepOverlayPanel.js';

// 模拟宿主序列化后的无效点，缺测读数为 null，不是 0 dB 或 0°。
function render(invalidReason: string): string {
  const curve: SweepCurveInput = {
    curveId: 'c4:software:test',
    label: '固定对象软件注入（非 L1）',
    sourceKind: 'software',
    frequencyUnit: 'rad/s',
    phaseUnit: 'deg',
    loopSign: 1,
    operatingCondition: {
      injectionPoint: 'loop.input',
      returnPoint: 'loop.return',
      note: '零偏置；环路增益 L；样机待验；两档注入峰值 0.02 / 0.01',
      c4: { original: { source_id: 'software injection, RK4' }, hardwareStatus: 'pending' },
    },
    points: [],
  };
  const overlay: SweepOverlayResult = JSON.parse(JSON.stringify({
    ok: true,
    diagnostics: [],
    curves: [{
      ...curve,
      points: [
        { omegaRadS: 100, freqHz: 100 / (2 * Math.PI), magDb: 6, phaseDeg: -170, valid: true, bandIndex: 0 },
        { omegaRadS: 400, freqHz: 400 / (2 * Math.PI), magDb: -6, phaseDeg: 170, valid: true, bandIndex: 1 },
      ],
      invalidPoints: [{
        omegaRadS: 200, freqHz: 200 / (2 * Math.PI), magDb: null, phaseDeg: null, valid: false, invalidReason,
      }],
      missingBands: [{ startRadS: 100, endRadS: 400, reason: invalidReason }],
      crossovers: [],
    }],
  }));
  return renderToStaticMarkup(
    <SweepOverlayPanel
      curves={[curve]}
      overlayResult={overlay}
      importDiagnostics={[]}
      tuningResult={null}
      onImportCurve={vi.fn()}
      onImportL0FromTuning={vi.fn()}
      onRemoveCurve={vi.fn()}
      onAnalyzeOverlay={vi.fn()}
      onExportReport={vi.fn()}
    />,
  );
}

describe('G3 扫频溯源与缺口', () => {
  it('不把固定对象注入标作 L1，显示双幅值、工况和样机待验', () => {
    const html = render('missing gain or phase');
    expect(html).toContain('data-testid="sweep-c4-help"');
    expect(html).toContain('data-source-kind="software"');
    expect(html).toContain('软件频响');
    expect(html).toContain('样机待验');
    expect(html).toContain('两档注入峰值 0.02 / 0.01');
    expect(html).toContain('注入点 loop.input；返回点 loop.return');
    expect(html).not.toContain('[object Object]');
    expect(html).toContain('缺少增益或相位');
    expect(html).not.toContain('NaN');
  });

  it('限幅、非线性、跨模式不连线也不生成交越', () => {
    const html = render('[Limited, Nonlinear, ModeChanged]');
    expect(html).toContain('data-testid="sweep-invalid-point"');
    expect(html).toContain('data-testid="sweep-missing-band"');
    expect(html).toContain('限幅、两档响应非线性、模式切换');
    expect(html).not.toContain('data-testid="sweep-crossovers-table"');
    expect(html.match(/<path d="M[\d.,]+ M[\d.,]+"/g)).toHaveLength(2);
  });
});
