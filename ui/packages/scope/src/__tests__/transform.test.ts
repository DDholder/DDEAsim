import { describe, expect, it } from 'vitest';
import {
  DEFAULT_MIN_VIEW_SPAN,
  clampViewRange,
  computeWindowMetrics,
  findSnapTarget,
  panViewByPixels,
  pixelToTime,
  sampleAtTime,
  snapCursorTime,
  timeToPixel,
  zoomViewAtCursor,
} from '../transform.js';
import type { DiscreteEventRecord, WaveformSample } from '../types.js';

describe('transform: zoom, pan, cursor probing, snapping & raw metrics', () => {
  it('clamps view range, zooms around cursor, and pans within bounds', () => {
    const bounds = { minTime: 0, maxTime: 1e-3 };

    // Inverted range and sub-minSpan enforcement
    const swapped = clampViewRange(5e-4, 2e-4, bounds);
    expect(swapped.viewStart).toBe(2e-4);
    expect(swapped.viewEnd).toBe(5e-4);

    const tiny = clampViewRange(5e-4, 5e-4, bounds);
    expect(tiny.viewEnd - tiny.viewStart).toBeCloseTo(DEFAULT_MIN_VIEW_SPAN, 20);

    // Zoom in around cursorTime preserves cursor pixel fraction
    const cursorT = 3e-4;
    const zoomed = zoomViewAtCursor(0, 1e-3, cursorT, 0.5, bounds);
    expect(zoomed.viewEnd - zoomed.viewStart).toBeCloseTo(5e-4, 12);
    const oldPx = timeToPixel(cursorT, 0, 1e-3, 1000);
    const newPx = timeToPixel(cursorT, zoomed.viewStart, zoomed.viewEnd, 1000);
    expect(newPx).toBeCloseTo(oldPx, 9);
    expect(pixelToTime(newPx, zoomed.viewStart, zoomed.viewEnd, 1000)).toBeCloseTo(cursorT, 12);

    // Zoom out past bounds clamps to full bounds
    const full = zoomViewAtCursor(2e-4, 5e-4, 3.5e-4, 10, bounds);
    expect(full.viewStart).toBe(0);
    expect(full.viewEnd).toBe(1e-3);

    // Pan left/right shifts accurately and clamps to bounds without shrinking span
    const pannedInterior = panViewByPixels(2e-4, 5e-4, 500, 1000, bounds);
    expect(pannedInterior.viewStart).toBeCloseTo(0.5e-4, 12);
    expect(pannedInterior.viewEnd).toBeCloseTo(3.5e-4, 12);

    const pannedLeft = panViewByPixels(2e-4, 5e-4, 800, 1000, bounds);
    expect(pannedLeft.viewStart).toBe(0);
    expect(pannedLeft.viewEnd).toBeCloseTo(3e-4, 12);

    const pannedRight = panViewByPixels(7e-4, 1e-3, -500, 1000, bounds);
    expect(pannedRight.viewStart).toBeCloseTo(7e-4, 12);
    expect(pannedRight.viewEnd).toBe(1e-3);
  });

  it('sampleAtTime refuses out-of-range extrapolation and surfaces t-/t+ at discontinuities', () => {
    const analog: WaveformSample[] = [
      { time: 0.0, side: 'continuous', value: 0.0 },
      { time: 1.0e-5, side: 'left', value: 10.0 },
      { time: 1.0e-5, side: 'right', value: 24.0 },
      { time: 2.0e-5, side: 'continuous', value: 20.0 },
    ];

    expect(sampleAtTime(analog, -1e-7, 'analog')).toEqual({
      inRange: false,
      time: -1e-7,
      value: null,
      atDiscontinuity: false,
    });
    expect(sampleAtTime(analog, 2.1e-5, 'analog')).toEqual({
      inRange: false,
      time: 2.1e-5,
      value: null,
      atDiscontinuity: false,
    });

    // At discontinuity timestamp: surfaces both leftValue and rightValue
    const atJump = sampleAtTime(analog, 1.0e-5, 'analog');
    expect(atJump.inRange).toBe(true);
    expect(atJump.atDiscontinuity).toBe(true);
    expect(atJump.leftValue).toBe(10.0);
    expect(atJump.rightValue).toBe(24.0);
    expect(atJump.value).toBe(24.0);

    // Interior interpolation: linear for analog, step-hold for discrete/register
    const midAnalog = sampleAtTime(analog, 1.5e-5, 'analog');
    expect(midAnalog.inRange).toBe(true);
    expect(midAnalog.atDiscontinuity).toBe(false);
    expect(midAnalog.value).toBeCloseTo(22.0, 12);

    const midDiscrete = sampleAtTime(analog, 1.5e-5, 'discrete');
    expect(midDiscrete.inRange).toBe(true);
    expect(midDiscrete.value).toBe(24.0);
  });

  it('snapCursorTime prioritizes discontinuities within tolerance and leaves distant points unchanged', () => {
    const samples: WaveformSample[] = [
      { time: 0.0, side: 'continuous', value: 0.0 },
      { time: 4.8e-6, side: 'continuous', value: 10.0 },
      { time: 5.0e-6, side: 'left', value: 10.0 },
      { time: 5.0e-6, side: 'right', value: 0.0 },
      { time: 1.0e-5, side: 'continuous', value: 0.0 },
    ];
    const events: DiscreteEventRecord[] = [
      {
        key: {
          time: 5.0e-6,
          tick: 500,
          microstep: 0,
          priority: 1,
          stableId: 'buck/pwm/compare',
          sequence: 0,
        },
      },
    ];

    // Near both 4.8e-6 sample and 5.0e-6 discontinuity -> prefers discontinuity 5.0e-6
    const snap = findSnapTarget(samples, events, 4.92e-6, 0.3e-6);
    expect(snap.snapped).toBe(true);
    expect(snap.isDiscontinuity).toBe(true);
    expect(snap.time).toBe(5.0e-6);
    expect(snapCursorTime(samples, events, 4.92e-6, 0.3e-6)).toBe(5.0e-6);

    // Also supports C++ snake_case key.time_s event objects
    const snakeSnap = findSnapTarget([], [{ key: { time_s: 7.5e-6 } }], 7.45e-6, 0.1e-6);
    expect(snakeSnap).toEqual({ time: 7.5e-6, snapped: true, isDiscontinuity: true });

    // Outside tolerance -> leaves raw cursor time unchanged
    const noSnap = findSnapTarget(samples, events, 8.0e-6, 0.2e-6);
    expect(noSnap).toEqual({ time: 8.0e-6, snapped: false, isDiscontinuity: false });
  });

  it('computeWindowMetrics matches variable-timestep trapezoidal RC discharge & ZOH jump-boundary slicing', () => {
    // 1. Variable-timestep RC discharge v(t) = exp(-t / tau), tau = 1e-3 s over [0, 1e-3]
    const tau = 1e-3;
    const rcSamples: WaveformSample[] = [];
    let t = 0;
    let step = 0;
    while (t < tau) {
      rcSamples.push({ time: t, side: 'continuous', value: Math.exp(-t / tau) });
      const dt = 2e-6 + (step % 5) * 1.5e-6; // non-uniform grid <= 8 us
      t = Math.min(tau, t + dt);
      step += 1;
    }
    rcSamples.push({ time: tau, side: 'continuous', value: Math.exp(-1) });

    const rcMetrics = computeWindowMetrics(rcSamples, 0, tau, 'analog');
    const analyticalMean = 1 - Math.exp(-1);
    const analyticalRms = Math.sqrt((1 - Math.exp(-2)) / 2);
    expect(rcMetrics.sampleCount).toBe(rcSamples.length);
    expect(Math.abs(rcMetrics.mean - analyticalMean)).toBeLessThanOrEqual(
      1e-6 + 1e-5 * Math.abs(analyticalMean),
    );
    expect(Math.abs(rcMetrics.rms - analyticalRms)).toBeLessThanOrEqual(
      1e-6 + 1e-5 * Math.abs(analyticalRms),
    );

    // 2. Jump-boundary slicing: [0..1] = 10, jump at 1.0 to 2, [1..3] = 2
    const jumpSamples: WaveformSample[] = [
      { time: 0.0, side: 'continuous', value: 10.0 },
      { time: 1.0, side: 'left', value: 10.0 },
      { time: 1.0, side: 'right', value: 2.0 },
      { time: 3.0, side: 'continuous', value: 2.0 },
    ];

    const rightOnly = computeWindowMetrics(jumpSamples, 1.0, 3.0, 'analog');
    expect(rightOnly.sampleCount).toBe(2);
    expect(rightOnly.min).toBe(2.0);
    expect(rightOnly.max).toBe(2.0);
    expect(rightOnly.mean).toBeCloseTo(2.0, 12);

    const leftOnly = computeWindowMetrics(jumpSamples, 0.0, 1.0, 'analog');
    expect(leftOnly.sampleCount).toBe(2);
    expect(leftOnly.min).toBe(10.0);
    expect(leftOnly.max).toBe(10.0);
    expect(leftOnly.mean).toBeCloseTo(10.0, 12);

    const fullJump = computeWindowMetrics(jumpSamples, 0.0, 3.0, 'analog');
    expect(fullJump.sampleCount).toBe(4);
    expect(fullJump.min).toBe(2.0);
    expect(fullJump.max).toBe(10.0);
    expect(fullJump.mean).toBeCloseTo(14 / 3, 12);
    expect(fullJump.rms).toBeCloseTo(6.0, 12);

    // 3. ZOH for discrete/register signal over variable timesteps
    const regSamples: WaveformSample[] = [
      { time: 0.0, side: 'continuous', value: 1.0 },
      { time: 1.0, side: 'continuous', value: 3.0 },
      { time: 4.0, side: 'continuous', value: 5.0 },
    ];
    const zoh = computeWindowMetrics(regSamples, 0.0, 4.0, 'register');
    expect(zoh.mean).toBeCloseTo(2.5, 12);
    expect(zoh.rms).toBeCloseTo(Math.sqrt(7), 12);

    // 4. Invalid / out-of-range windows throw explicitly
    expect(() => computeWindowMetrics(jumpSamples, 2.0, 1.0, 'analog')).toThrow(/window\.invalid/);
    expect(() => computeWindowMetrics(jumpSamples, -0.1, 1.0, 'analog')).toThrow(
      /window\.out_of_range/,
    );
  });
});
