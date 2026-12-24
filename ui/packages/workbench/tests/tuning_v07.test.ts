import { describe, expect, it } from 'vitest';
import cliDesign from '../../../../tests/control/c3/buck.json';
import { buckDesign, computeLocalTuningFallback, matchingL1Pi, toHostTuningRequest } from '../src/tuningAdapter.js';
import { createDemoControlDocument } from '../src/workbenchState.js';

describe('V07 desktop C3 tuning', () => {
  it('sends exactly the CLI design and never substitutes a browser estimate', () => {
    expect(buckDesign()).toEqual(cliDesign);
    const unavailable = computeLocalTuningFallback({ buckDesign: buckDesign() });
    expect(unavailable.ok).toBe(false);
    expect(unavailable.discrete).toBeNull();
    expect(unavailable.diagnostics[0].code).toBe('tuning.host_required');
  });

  it('applies only a successful current PI result, not PID, stale or rejected data', () => {
    const opts = { kp: 0.02, ki: 10, method: 'zoh' as const, windowS: 0.001 };
    const design = buckDesign(opts);
    const l1Pi = { kp: 0.0199, ki: 10, bias: 0.5 };
    const reply = {
      ...computeLocalTuningFallback({ buckDesign: design }), ok: true, diagnostics: [], l1Pi,
      buckAnalysis: { design: Object.fromEntries(Object.entries(design).reverse()) },
    };
    expect(matchingL1Pi(design, reply)).toEqual(l1Pi);
    expect(matchingL1Pi(buckDesign({ ...opts, kp: 0.03 }), reply)).toBeNull();
    expect(matchingL1Pi(buckDesign({ ...opts, windowS: 0.002 }), reply)).toBeNull();
    expect(matchingL1Pi(design, { ...reply, ok: false })).toBeNull();
    expect(matchingL1Pi(buckDesign(), { ...reply, buckAnalysis: { design: cliDesign } })).toBeNull();
  });

  it('uses D, not the DC gain, for PID and proper plant feedback edges', () => {
    const doc = createDemoControlDocument();
    doc.components = [
      { id: 'P', type: 'TransferFn', num: [2, 1], den: [4, 1] },
      { id: 'C', type: 'PID', kp: 0.25, kd: 0.01, nFilter: 250 },
    ];
    doc.connections = ['P', 'C'].map((id) => ({
      from: { instanceId: id, portId: 'out' },
      to: { instanceId: id === 'P' ? 'C' : 'P', portId: 'in' },
    }));
    const equations = () => toHostTuningRequest(doc).request?.algebraicLoop;
    expect(equations()?.map((eq) => eq.terms)).toEqual([{ C: 0.5 }, { P: 2.75 }]);
    doc.components[0].num = [1];
    // Canvas recognizes this strictly proper plant and removes the edge
    // entirely. An explicit zero PI gain is preserved for C3 to eliminate.
    expect(equations()?.[0].terms).toEqual({});
  });
});
