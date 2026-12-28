import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { SweepComparison, SweepCurveInput, SweepOperatingCondition, SweepOverlayResult } from '../src/bridge.js';
import { SweepOverlayPanel } from '../src/components/SweepOverlayPanel.js';

const op: SweepOperatingCondition = {
  note: '24 V / 12 V / 12 Ω；返回比 −C/X；两档注入峰值 0.002 / 0.001',
  evidence: { format: 'ddea.l1-sweep/1', manifestJson: '{}' },
};
const l1: SweepCurveInput = {
  label: '运行记录甲', curveId: 'l1:A', sourceKind: 'L1_injection', frequencyUnit: 'Hz', phaseUnit: 'deg',
  operatingCondition: op, points: [],
};
const external: SweepCurveInput = {
  ...l1, label: '合成记录乙', curveId: 'ext:B', sourceKind: 'software', frequencyUnit: 'rad/s', phaseUnit: 'rad',
  operatingCondition: { note: '合成校准条目；不确定度 ±0.25 dB、±1.5°',
    evidence: { format: 'ddea.external-sweep/1', synthetic: true } },
};
const missing: SweepComparison = {
  runId: 'A', externalId: null, status: 'missing', compared: 0, differences: [],
  message: '未导入带校准声明的外部记录，样机待验。',
};

function render(curves: SweepCurveInput[], comparisons: SweepComparison[]) {
  const overlay: SweepOverlayResult = {
    ok: true, diagnostics: [], comparisons,
    curves: curves.map(c => ({
      ...c, points: [{ omegaRadS: Math.PI * 1000, freqHz: 500, magDb: 0, phaseDeg: -170, valid: true }],
      missingBands: [], invalidPoints: [], crossovers: [],
    })),
  };
  return renderToStaticMarkup(<SweepOverlayPanel curves={curves} overlayResult={overlay} importDiagnostics={[]}
    tuningResult={null} onImportCurve={vi.fn()} onImportL0FromTuning={vi.fn()} onRemoveCurve={vi.fn()}
    onAnalyzeOverlay={vi.fn()} onExportReport={vi.fn()} />);
}

describe('扫频清单与外部记录来源', () => {
  it('缺少外部数据时保留工况、幅度和样机待验，旧标签单独标注', () => {
    const html = render([l1, { ...l1, curveId: 'declared', operatingCondition: {} }], [missing]);
    for (const marker of ['L1 电路注入', '外部声明，未核对清单', '样机待验', 'data-status="missing"',
      '24 V / 12 V / 12 Ω', '返回比 −C/X', '0.002 / 0.001', 'ddea.external-sweep/1']) expect(html).toContain(marker);
    expect(html).not.toContain('data-testid="sweep-differences"');
  });

  it('合成仪器记录单独标识，差值缺口不能显示成零', () => {
    const pair: SweepComparison = { ...missing, status: 'synthetic', externalId: 'B', compared: 1,
      message: '仅核验软件，样机待验。', differences: [
        { omegaRadS: 1000 * Math.PI, gainDb: 1.25, phaseDeg: -3 },
        { omegaRadS: 2000 * Math.PI, gainDb: null, phaseDeg: null },
      ] };
    const html = render([l1, external], [pair]);
    expect(html).toContain('data-status="synthetic"');
    expect(html).toContain('合成外部夹具');
    expect(html).toContain('仅核验软件，样机待验');
    expect(html).toContain('±0.25 dB、±1.5°');
    expect(html).toContain('可比 1 / 2 点');
    expect(html).toContain('<td>500.000</td><td>1.25000</td><td>-3.00000</td>');
    expect(html).toContain('<td>1000.00</td><td>—</td><td>—</td>');
    expect(html).not.toMatch(/NaN|Infinity/);
  });
});
