import { describe, expect, it } from 'vitest';
import { buildTraceVertices } from '../stepRender.js';
import type { WaveformSample } from '../types.js';

function deepFreezeSamples(samples: WaveformSample[]): readonly WaveformSample[] {
  for (const s of samples) {
    Object.freeze(s);
  }
  return Object.freeze(samples);
}

describe('buildTraceVertices', () => {
  it('emits adjacent (t, x(t-)) -> (t, x(t+)) step vertices without time-deduplication or smoothing', () => {
    const samples: WaveformSample[] = [
      { time: 0.0, side: 'continuous', value: 24.0 },
      { time: 2.5e-6, side: 'continuous', value: 24.0 },
      { time: 5.0e-6, side: 'left', value: 24.0 },
      { time: 5.0e-6, side: 'right', value: 0.0 },
      { time: 7.5e-6, side: 'continuous', value: 0.0 },
      { time: 1.0e-5, side: 'left', value: 0.0 },
      { time: 1.0e-5, side: 'right', value: 24.0 },
      { time: 1.25e-5, side: 'continuous', value: 24.0 },
    ];
    const frozen = deepFreezeSamples(samples);

    const res = buildTraceVertices(frozen, 0.0, 1.25e-5, 800, 'analog');
    expect(res.decimated).toBe(false);
    expect(res.rawVisibleCount).toBe(samples.length);
    expect(res.vertices).toHaveLength(samples.length);

    // Adjacent vertices at t = 5e-6 retain identical time/px with left then right values.
    expect(res.vertices[2]).toMatchObject({ time: 5.0e-6, side: 'left', value: 24.0 });
    expect(res.vertices[3]).toMatchObject({ time: 5.0e-6, side: 'right', value: 0.0 });
    expect(res.vertices[2].px).toBe(res.vertices[3].px);

    // Adjacent vertices at t = 1.0e-5 retain left=0 then right=24.
    expect(res.vertices[5]).toMatchObject({ time: 1.0e-5, side: 'left', value: 0.0 });
    expect(res.vertices[6]).toMatchObject({ time: 1.0e-5, side: 'right', value: 24.0 });
    expect(res.vertices[5].px).toBe(res.vertices[6].px);

    expect(res.jumpMarkers).toHaveLength(2);
    expect(res.jumpMarkers[0]).toMatchObject({ time: 5.0e-6, leftValue: 24.0, rightValue: 0.0 });
    expect(res.jumpMarkers[1]).toMatchObject({ time: 1.0e-5, leftValue: 0.0, rightValue: 24.0 });
  });

  it('clamps viewport boundaries to at most 1 anchor without splitting (Left, Right) pairs', () => {
    const samples: WaveformSample[] = [
      { time: 0.0, side: 'continuous', value: 24.0 },
      { time: 5.0e-6, side: 'left', value: 24.0 },
      { time: 5.0e-6, side: 'right', value: 0.0 },
      { time: 7.5e-6, side: 'continuous', value: 0.5 },
      { time: 1.0e-5, side: 'left', value: 0.5 },
      { time: 1.0e-5, side: 'right', value: 24.0 },
      { time: 1.5e-5, side: 'continuous', value: 24.0 },
    ];

    // Case A: viewStart sits strictly after the 5e-6 jump, viewEnd strictly before 1e-5 jump.
    // Must include exactly 1 left anchor (5e-6, right=0.0, NOT left=24.0) and 1 right anchor (1e-5, left=0.5, NOT right=24.0).
    const interior = buildTraceVertices(samples, 6.0e-6, 9.0e-6, 400, 'analog');
    expect(interior.vertices.map((v) => [v.time, v.side, v.value])).toEqual([
      [5.0e-6, 'right', 0.0],
      [7.5e-6, 'continuous', 0.5],
      [1.0e-5, 'left', 0.5],
    ]);
    expect(interior.jumpMarkers).toHaveLength(0);

    // Case B: viewStart == 5e-6 and viewEnd == 1e-5 exactly -> picks Right at start, Left at end.
    const exactBoundary = buildTraceVertices(samples, 5.0e-6, 1.0e-5, 400, 'analog');
    expect(exactBoundary.vertices.map((v) => [v.time, v.side, v.value])).toEqual([
      [5.0e-6, 'right', 0.0],
      [7.5e-6, 'continuous', 0.5],
      [1.0e-5, 'left', 0.5],
    ]);

    // Case C: series completely outside viewport returns empty trace.
    const outsideLeft = buildTraceVertices(samples, 2.0e-5, 3.0e-5, 400, 'analog');
    expect(outsideLeft.vertices).toEqual([]);
    expect(outsideLeft.rawVisibleCount).toBe(0);
  });

  it('performs jump-preserving Min-Max column decimation without mutating raw samples', () => {
    const samples: WaveformSample[] = [];
    const totalSteps = 6000;
    const dt = 1e-6;
    for (let i = 0; i <= totalSteps; i += 1) {
      const t = i * dt;
      if (i === 2500) {
        samples.push({ time: t, side: 'left', value: 12.0 });
        samples.push({ time: t, side: 'right', value: -12.0 });
        continue;
      }
      if (i === 4200) {
        samples.push({ time: t, side: 'left', value: -12.0 });
        samples.push({ time: t, side: 'right', value: 15.0 });
        continue;
      }
      // Inject narrow high-amplitude extrema inside dense columns
      let val = Math.sin(i * 0.05);
      if (i === 1234) val = 42.5;
      if (i === 1235) val = -37.5;
      samples.push({ time: t, side: 'continuous', value: val });
    }

    const snapshotCopy = samples.map((s) => ({ ...s }));
    const frozen = deepFreezeSamples(samples);

    const res = buildTraceVertices(frozen, 0, totalSteps * dt, 300, 'register');
    expect(res.decimated).toBe(true);
    expect(res.rawVisibleCount).toBe(samples.length);
    expect(res.vertices.length).toBeLessThan(samples.length);
    expect(res.kind).toBe('register');

    // Extrema preserved
    const values = res.vertices.map((v) => v.value);
    expect(Math.max(...values)).toBe(42.5);
    expect(Math.min(...values)).toBe(-37.5);

    // Causal monotonic timestamp order preserved
    for (let i = 1; i < res.vertices.length; i += 1) {
      expect(res.vertices[i].time).toBeGreaterThanOrEqual(res.vertices[i - 1].time);
    }

    // Both (Left, Right) jump pairs preserved adjacently and recorded in jumpMarkers
    expect(res.jumpMarkers).toHaveLength(2);
    expect(res.jumpMarkers[0]).toMatchObject({ time: 2500 * dt, leftValue: 12.0, rightValue: -12.0 });
    expect(res.jumpMarkers[1]).toMatchObject({ time: 4200 * dt, leftValue: -12.0, rightValue: 15.0 });

    const idxJump1 = res.vertices.findIndex((v) => v.time === 2500 * dt && v.side === 'left');
    expect(idxJump1).toBeGreaterThanOrEqual(0);
    expect(res.vertices[idxJump1].value).toBe(12.0);
    expect(res.vertices[idxJump1 + 1]).toMatchObject({
      time: 2500 * dt,
      side: 'right',
      value: -12.0,
    });

    // Original samples completely unmutated
    expect(samples).toEqual(snapshotCopy);
  });
});
