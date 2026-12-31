import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { createEmptyDocument, type SchematicDocument } from '@ddea/canvas';
import type { CircuitCompileReport, CircuitModelAudit } from '../src/bridge.js';
import { CircuitReview, matchingDevices } from '../src/circuitReview.js';

const doc: SchematicDocument = {
  ...createEmptyDocument('circuit'),
  components: [{ id: 'Q1', type: 'IGBT' }],
  experiment: { workload: { kind: 'circuit-l1' } },
  instances: [{ instanceId: 'A', targetProjectId: 'board', relativePath: 'a.ddec', interfaceVersion: '1' }],
};
const audit: CircuitModelAudit = {
  devices: [
    { id: 'Q1', type: 'IGBT', parameters: [
      { name: '饱和压降', value: 0, unit: 'V', source: '理想模型' },
    ], limitations: ['未计开关损耗'] },
    { id: 'A/B/D1', type: 'Diode', parameters: [
      { name: '正向压降', value: 0.732, unit: 'V', source: '模型卡' },
    ], limitations: [] },
    { id: 'Z/Q1', type: 'Mosfet', parameters: [], limitations: [] },
  ],
  limitations: ['未校准温漂'],
};
const report: CircuitCompileReport = {
  requestId: 'r1', frozenRevision: 2, ok: true, planDigest: 'p2', samples: 3, diagnostics: [], modelAudit: audit,
};

function render(receipt?: CircuitCompileReport) {
  return renderToStaticMarkup(<CircuitReview doc={doc} validation={{ kind: 'circuit', valid: true, diagnostics: [] }}
    report={receipt} onFocus={() => {}} />);
}

describe('L1 模型生效清单', () => {
  it('展示真实生效值、来源和未计项，仅定位根元件或可见的首层实例', () => {
    const html = render(report);
    expect(html).toContain('data-testid="model-audit"');
    expect(html).toContain('data-testid="model-audit-row" data-component-id="A/B/D1"');
    expect(html).toContain('0 V');
    expect(html).toContain('0.732 V');
    expect(html).toContain('模型卡');
    expect(html).toContain('未校准温漂');
    expect(html).toContain('未计开关损耗');
    expect(html).toContain('data-testid="model-audit-locate" data-component-id="Q1"');
    expect(html).toContain('data-testid="model-audit-locate" data-component-id="A"');
    expect(html.match(/data-testid="model-audit-locate"/g)).toHaveLength(2);
  });

  it('无当前成功回执时不推算元件参数', () => {
    for (const receipt of [undefined, { ...report, modelAudit: undefined }, { ...report, ok: false }]) {
      expect(render(receipt)).not.toContain('data-testid="model-audit"');
    }
  });

  it('长清单按需显示，搜索覆盖未展开元件、别名、参数、来源和限制', () => {
    const devices = Array.from({ length: 1000 }, (_, i) => ({ ...audit.devices[0], id: 'Q' + i }));
    const long = { ...audit, devices };
    const html = render({ ...report, modelAudit: long });
    expect(html.match(/data-testid="model-audit-row"/g)).toHaveLength(20);
    expect(html).toContain('data-testid="model-audit-more"');
    expect(matchingDevices(long, ' q999 ')).toEqual([devices[999]]);
    for (const term of ['二极管', '正向压降', '模型卡']) {
      expect(matchingDevices(audit, term)).toEqual([audit.devices[1]]);
    }
    expect(matchingDevices(audit, '未计开关')).toEqual([audit.devices[0]]);
    expect(matchingDevices(audit, '无此器件')).toEqual([]);
  });
});
