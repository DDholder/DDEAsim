import { describe, expect, it } from 'vitest';
import {
  OPEN_LOOP_REPLAY_LABEL,
  computeTimeWindowFromDrag,
  type SignalSeries,
} from '../index.js';

describe('scope box-select window & open-loop overlay contracts', () => {
  it('computes clamped time windows from forward and reverse drags and ignores micro-clicks', () => {
    const forward = computeTimeWindowFromDrag(200, 450, 1000, 0, 1e-3);
    expect(forward).not.toBeNull();
    expect(forward!.startTime).toBeCloseTo(2e-4, 12);
    expect(forward!.endTime).toBeCloseTo(4.5e-4, 12);

    // Reverse drag (right to left) normalizes startTime < endTime
    const reverse = computeTimeWindowFromDrag(750, 250, 1000, 1e-4, 1.1e-3);
    expect(reverse).not.toBeNull();
    expect(reverse!.startTime).toBeCloseTo(3.5e-4, 12);
    expect(reverse!.endTime).toBeCloseTo(8.5e-4, 12);

    // Clamps outside plot bounds
    const clamped = computeTimeWindowFromDrag(-50, 1200, 1000, 0, 1e-3);
    expect(clamped).toEqual({ startTime: 0, endTime: 1e-3 });

    // Micro-click below minDragPx returns null (does not trigger accidental selection)
    expect(computeTimeWindowFromDrag(100, 103, 1000, 0, 1e-3)).toBeNull();
    expect(computeTimeWindowFromDrag(100, 200, 0, 0, 1e-3)).toBeNull();
    expect(computeTimeWindowFromDrag(100, 200, 1000, 1e-3, 1e-3)).toBeNull();
  });

  it('exposes the canonical non-removable open-loop replay label and overlay series structure', () => {
    expect(OPEN_LOOP_REPLAY_LABEL).toBe('开环重放（不向 L1 反馈）');
    const overlay: SignalSeries = {
      descriptor: {
        id: 'vds_l2',
        name: 'Vds (L2 Open-Loop)',
        quantity: 'voltage',
        unit: 'V',
        kind: 'analog',
      },
      samples: [
        { time: 1e-5, side: 'continuous', value: 0 },
        { time: 1.05e-5, side: 'continuous', value: 31.4 },
      ],
      visible: true,
    };
    expect(overlay.samples).toHaveLength(2);
  });
});
