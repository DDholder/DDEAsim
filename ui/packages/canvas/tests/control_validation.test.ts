import { describe, expect, it } from 'vitest';
import {
  compileControlSubgraphToTuningRequest,
  createEmptyDocument,
  deriveClockBadges,
  formatClockFrequency,
  validateControlDomain,
  type SchematicDocument,
} from '../src/index.js';

describe('controlValidation & tuningCompiler: directed signals, multi-rate & algebraic loops', () => {
  it('enforces single-driver, dtype/width/unit/clock compatibility, and multi-rate clock badges', () => {
    const doc: SchematicDocument = {
      ...createEmptyDocument('control', 'multirate-check'),
      clocks: [
        { clockId: 'fast', period: 0.00001 }, // 100 kHz
        { clockId: 'slow', period: 0.0002 }, // 5 kHz
      ],
      components: [
        { id: 'PI_fast', type: 'PI', clockId: 'fast', kp: 0.01, ki: 10 },
        { id: 'G_fast', type: 'Gain', clockId: 'fast', gain: 1 },
        { id: 'G_slow', type: 'Gain', clockId: 'slow', gain: 2 },
        { id: 'Sum1', type: 'Sum', clockId: 'fast' },
      ],
      connections: [
        // Clock mismatch: fast -> slow
        { id: 'e_clk', from: { instanceId: 'PI_fast', portId: 'out' }, to: { instanceId: 'G_slow', portId: 'in' } },
        // Multiple drivers on Sum1.in1
        { id: 'e_d1', from: { instanceId: 'PI_fast', portId: 'out' }, to: { instanceId: 'Sum1', portId: 'in1' } },
        { id: 'e_d2', from: { instanceId: 'G_fast', portId: 'out' }, to: { instanceId: 'Sum1', portId: 'in1' } },
      ],
    };

    expect(formatClockFrequency(0.00001)).toBe('100 kHz');
    expect(formatClockFrequency(0.0002)).toBe('5 kHz');
    const badges = deriveClockBadges(doc);
    expect(badges.fast.label).toBe('100 kHz');
    expect(badges.slow.label).toBe('5 kHz');

    const res = validateControlDomain(doc);
    expect(res.valid).toBe(false);
    expect(res.diagnostics.some((d) => d.code === 'connection.clock')).toBe(true);
    expect(res.diagnostics.some((d) => d.code === 'connection.drivers')).toBe(true);
    expect(res.nodeClockBadges.PI_fast[0].label).toBe('100 kHz');
    expect(res.nodeClockBadges.G_slow[0].label).toBe('5 kHz');
  });

  it('allows explicit Hold/ZOH block to bridge mismatched clock domains cleanly', () => {
    const doc: SchematicDocument = {
      ...createEmptyDocument('control', 'rate-transition'),
      clocks: [
        { clockId: 'fast', period: 0.00001 },
        { clockId: 'slow', period: 0.0002 },
      ],
      components: [
        { id: 'PI_fast', type: 'PI', clockId: 'fast' },
        { id: 'ZOH1', type: 'Hold', inputClockId: 'fast', outputClockId: 'slow' },
        { id: 'G_slow', type: 'Gain', clockId: 'slow', gain: 1 },
      ],
      connections: [
        { id: 'w1', from: { instanceId: 'PI_fast', portId: 'out' }, to: { instanceId: 'ZOH1', portId: 'in' } },
        { id: 'w2', from: { instanceId: 'ZOH1', portId: 'out' }, to: { instanceId: 'G_slow', portId: 'in' } },
      ],
    };

    const res = validateControlDomain(doc);
    expect(res.valid).toBe(true);
    expect(res.diagnostics).toHaveLength(0);
  });

  it('detects & solves linear algebraic loops, detects singular/ISR loops, and breaks loops with UnitDelay', () => {
    // 1. Solvable linear loop: y1 = 1 + 0.5*y2, y2 = 0.2*y1 -> y1 = 10/9, y2 = 2/9
    const linearLoopDoc: SchematicDocument = {
      ...createEmptyDocument('control', 'alg-linear'),
      components: [
        { id: 'B1', type: 'Sum', bias: 1, weights: { in2: 0.5 } },
        { id: 'B2', type: 'Gain', gain: 0.2 },
      ],
      connections: [
        { id: 'w1', from: { instanceId: 'B1', portId: 'out' }, to: { instanceId: 'B2', portId: 'in' } },
        { id: 'w2', from: { instanceId: 'B2', portId: 'out' }, to: { instanceId: 'B1', portId: 'in2' } },
      ],
    };
    const linearRes = validateControlDomain(linearLoopDoc);
    expect(linearRes.algebraicLoops).toHaveLength(1);
    expect(linearRes.loopNodeIds.sort()).toEqual(['B1', 'B2']);
    expect(linearRes.loopEdgeIds.sort()).toEqual(['w1', 'w2']);
    expect(linearRes.algebraicLoops[0].singular).toBe(false);
    expect(linearRes.algebraicLoops[0].solution?.B1).toBeCloseTo(10 / 9, 10);
    expect(linearRes.algebraicLoops[0].solution?.B2).toBeCloseTo(2 / 9, 10);

    // 2. UnitDelay inserted into feedback breaks the instantaneous algebraic loop
    const delayedDoc: SchematicDocument = {
      ...createEmptyDocument('control', 'alg-broken'),
      components: [
        { id: 'B1', type: 'Sum', bias: 1, weights: { in2: 0.5 } },
        { id: 'B2', type: 'Gain', gain: 0.2 },
        { id: 'Z1', type: 'UnitDelay' },
      ],
      connections: [
        { id: 'w1', from: { instanceId: 'B1', portId: 'out' }, to: { instanceId: 'B2', portId: 'in' } },
        { id: 'w2', from: { instanceId: 'B2', portId: 'out' }, to: { instanceId: 'Z1', portId: 'in' } },
        { id: 'w3', from: { instanceId: 'Z1', portId: 'out' }, to: { instanceId: 'B1', portId: 'in2' } },
      ],
    };
    const delayedRes = validateControlDomain(delayedDoc);
    expect(delayedRes.valid).toBe(true);
    expect(delayedRes.algebraicLoops).toHaveLength(0);
    expect(delayedRes.loopEdgeIds).toHaveLength(0);

    // 3. Singular loop (gain product = 1) -> control.algebraic_singular
    const singularDoc: SchematicDocument = {
      ...createEmptyDocument('control', 'alg-singular'),
      components: [
        { id: 'G1', type: 'Gain', gain: 2 },
        { id: 'G2', type: 'Gain', gain: 0.5 },
      ],
      connections: [
        { id: 'w1', from: { instanceId: 'G1', portId: 'out' }, to: { instanceId: 'G2', portId: 'in' } },
        { id: 'w2', from: { instanceId: 'G2', portId: 'out' }, to: { instanceId: 'G1', portId: 'in' } },
      ],
    };
    const singRes = validateControlDomain(singularDoc);
    expect(singRes.valid).toBe(false);
    expect(singRes.diagnostics.some((d) => d.code === 'control.algebraic_singular')).toBe(true);

    // 4. ISR inside cycle -> control.algebraic_isr with full cyclePath
    const isrLoopDoc: SchematicDocument = {
      ...createEmptyDocument('control', 'alg-isr'),
      components: [
        { id: 'ISR1', type: 'ISR' },
        { id: 'G1', type: 'Gain', gain: 0.5 },
      ],
      connections: [
        { id: 'w1', from: { instanceId: 'ISR1', portId: 'out' }, to: { instanceId: 'G1', portId: 'in' } },
        { id: 'w2', from: { instanceId: 'G1', portId: 'out' }, to: { instanceId: 'ISR1', portId: 'in' } },
      ],
    };
    const isrRes = validateControlDomain(isrLoopDoc);
    expect(isrRes.valid).toBe(false);
    const isrDiag = isrRes.diagnostics.find((d) => d.code === 'control.algebraic_isr');
    expect(isrDiag).toBeDefined();
    expect(isrDiag?.cyclePath).toEqual(['G1', 'ISR1', 'G1']);
  });

  it('compiles selected control subgraph into TuningAnalyzeRequest and flags degenerate inputs', () => {
    const doc: SchematicDocument = {
      ...createEmptyDocument('control', 'v07-compile'),
      clocks: [{ clockId: 'sample', period: 0.0001 }],
      components: [
        { id: 'PI1', type: 'PI', kp: 0.02, ki: 15 },
        { id: 'Plant1', type: 'TransferFn', num: [1], den: [0.001, 1] },
        { id: 'Delay1', type: 'UnitDelay' },
      ],
      connections: [
        { from: { instanceId: 'PI1', portId: 'out' }, to: { instanceId: 'Plant1', portId: 'in' } },
        { from: { instanceId: 'Plant1', portId: 'out' }, to: { instanceId: 'Delay1', portId: 'in' } },
        { from: { instanceId: 'Delay1', portId: 'out' }, to: { instanceId: 'PI1', portId: 'in' } },
      ],
    };

    const compiled = compileControlSubgraphToTuningRequest(doc, ['PI1', 'Plant1', 'Delay1'], {
      method: 'zoh',
      windowS: 0.001,
    });
    expect(compiled.diagnostics).toHaveLength(0);
    expect(compiled.request).not.toBeNull();
    expect(compiled.request?.plantKind).toBe('first_order');
    expect(compiled.request?.firstOrder).toEqual({ gain: 1, tau: 0.001 });
    expect(compiled.request?.controller).toEqual({ type: 'PI', kp: 0.02, ki: 15 });
    expect(compiled.request?.sampleTimeS).toBe(0.0001);

    const delayNode = compiled.request?.algebraicNodes?.find((n) => n.id === 'Delay1');
    expect(delayNode?.directInputs).toEqual([]);
    const piNode = compiled.request?.algebraicNodes?.find((n) => n.id === 'PI1');
    expect(piNode?.directInputs).toEqual(['Delay1']);
    expect(piNode?.gain).toBe(0.02);

    // Degenerate pre-warp frequency >= pi/Ts -> tuning.invalid_prewarp
    const badPrewarp = compileControlSubgraphToTuningRequest(doc, undefined, {
      method: 'tustin',
      sampleTimeS: 0.001,
      prewarpRadS: 5000, // > pi / 0.001 = 3141.59
    });
    expect(badPrewarp.request).toBeNull();
    expect(badPrewarp.diagnostics.some((d) => d.code === 'tuning.invalid_prewarp')).toBe(true);
  });

  it('propagates PI and PID kp (including kp: 0) into TuningAlgebraicNodeSpec.gain', () => {
    const doc: SchematicDocument = {
      ...createEmptyDocument('control', 'pi-kp-gain'),
      components: [
        { id: 'PI_nonzero', type: 'PI', kp: 0.25, ki: 5 },
        { id: 'PI_zero', type: 'PI', kp: 0, ki: 10 },
        { id: 'PID_nonzero', type: 'PID', kp: 0.75, ki: 2, kd: 0.01 },
      ],
      connections: [],
    };

    const compiled = compileControlSubgraphToTuningRequest(doc);
    expect(compiled.diagnostics).toHaveLength(0);
    const nodes = compiled.request?.algebraicNodes ?? [];
    expect(nodes.find((n) => n.id === 'PI_nonzero')?.gain).toBe(0.25);
    expect(nodes.find((n) => n.id === 'PI_zero')?.gain).toBe(0);
    expect(nodes.find((n) => n.id === 'PID_nonzero')?.gain).toBe(0.75);
  });
});
