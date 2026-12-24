import type {
  DiscreteEventRecord,
  SignalSeries,
  WaveformDataset,
  WaveformSample,
} from '@ddea/scope';

export type BuiltinFixtureId = 'b0_buck' | 'v01_rc' | 'v01_rl';

function buildVariableTimestepGrid(duration: number, intervals: number): number[] {
  const weights: number[] = [];
  let sum = 0;
  for (let k = 0; k < intervals; k += 1) {
    const w = 1 + 0.45 * Math.sin((2 * Math.PI * k) / 37);
    weights.push(w);
    sum += w;
  }
  const times: number[] = [0];
  let acc = 0;
  for (let k = 0; k < intervals - 1; k += 1) {
    acc += (weights[k] / sum) * duration;
    times.push(acc);
  }
  times.push(duration);
  return times;
}

export function createV01RcFixture(): WaveformDataset {
  const tau = 0.001; // R = 1000 ohm, C = 1 uF
  const v0 = 1.0;
  const times = buildVariableTimestepGrid(tau, 280);
  const samples: WaveformSample[] = times.map((t) => ({
    time: t,
    side: 'continuous',
    value: v0 * Math.exp(-t / tau),
  }));

  return {
    schemaVersion: '1.0',
    fixtureId: 'v01_rc_analytical',
    sourcePath: 'builtin://v01_rc',
    timescale: {
      timeUnit: 's',
      tickSeconds: 1e-8,
      epochSeconds: 0,
    },
    signals: [
      {
        descriptor: {
          id: 'v_c',
          name: 'Capacitor Voltage v_c(t)',
          quantity: 'voltage',
          unit: 'V',
          kind: 'analog',
        },
        samples,
        color: '#38bdf8',
        visible: true,
      },
    ],
    events: [],
    analyticalReference: {
      curveType: 'rc_discharge',
      windowStart: 0,
      windowEnd: tau,
      expectedMean: {
        v_c: 1 - Math.exp(-1),
      },
      expectedRms: {
        v_c: Math.sqrt((1 - Math.exp(-2)) / 2),
      },
      params: { v0, r: 1000, c: 1e-6, tau },
    },
  };
}

export function createV01RlFixture(): WaveformDataset {
  const tau = 0.001; // R = 10 ohm, L = 10 mH
  const vs = 10.0;
  const r = 10.0;
  const iInf = vs / r;
  const times = buildVariableTimestepGrid(tau, 280);
  const samples: WaveformSample[] = times.map((t) => ({
    time: t,
    side: 'continuous',
    value: iInf * (1 - Math.exp(-t / tau)),
  }));

  return {
    schemaVersion: '1.0',
    fixtureId: 'v01_rl_analytical',
    sourcePath: 'builtin://v01_rl',
    timescale: {
      timeUnit: 's',
      tickSeconds: 1e-8,
      epochSeconds: 0,
    },
    signals: [
      {
        descriptor: {
          id: 'i_l',
          name: 'Inductor Current i_l(t)',
          quantity: 'current',
          unit: 'A',
          kind: 'analog',
        },
        samples,
        color: '#4ade80',
        visible: true,
      },
    ],
    events: [],
    analyticalReference: {
      curveType: 'rl_step',
      windowStart: 0,
      windowEnd: tau,
      expectedMean: {
        i_l: Math.exp(-1),
      },
      expectedRms: {
        i_l: Math.sqrt(2 * Math.exp(-1) - 0.5 - 0.5 * Math.exp(-2)),
      },
      params: { vs, r, l: 0.01, tau },
    },
  };
}

export function createB0BuckFixture(): WaveformDataset {
  const tickSeconds = 1e-8;
  const vin = 24.0;
  const l = 100e-6;
  const c = 220e-6;
  const fSw = 100e3;
  const tSw = 1 / fSw; // 10 us = 1000 ticks
  const cycles = 5;

  const vSwSamples: WaveformSample[] = [];
  const iLSamples: WaveformSample[] = [];
  const vOutSamples: WaveformSample[] = [];
  const dutySamples: WaveformSample[] = [];
  const events: DiscreteEventRecord[] = [];

  let iL = 1.0;
  let vOut = 12.0;
  let duty = 0.5;
  let sequence = 1;
  let rLoad = 12.0;

  const pushContinuous = (t: number, vSw: number): void => {
    vSwSamples.push({ time: t, side: 'continuous', value: vSw });
    iLSamples.push({ time: t, side: 'continuous', value: iL });
    vOutSamples.push({ time: t, side: 'continuous', value: vOut });
  };

  // Initial point t = 0
  vSwSamples.push({ time: 0, side: 'continuous', value: vin });
  iLSamples.push({ time: 0, side: 'continuous', value: iL });
  vOutSamples.push({ time: 0, side: 'continuous', value: vOut });
  dutySamples.push({ time: 0, side: 'continuous', value: duty });

  const subSteps = 12;

  for (let cyc = 0; cyc < cycles; cyc += 1) {
    const tCycleStart = cyc * tSw;
    const tSample = tCycleStart + 0.1 * tSw;
    const tLatch = tCycleStart + 0.2 * tSw;
    const tOnEnd = tCycleStart + duty * tSw;
    const tCycleEnd = (cyc + 1) * tSw;

    // Load event at cycle start (after cycle 0, turn-on jump on v_sw)
    if (cyc > 0) {
      events.push({
        key: {
          time: tCycleStart,
          tick: Math.round(tCycleStart / tickSeconds),
          microstep: 0,
          priority: 1,
          stableId: 'buck/pwm/load',
          sequence: sequence++,
        },
        source: 'pwm',
        registers: {
          active: Math.round(duty * 1000),
          shadow: Math.round(duty * 1000),
          period: 1000,
          duty,
        },
      });
    }

    // Sample & PI ready & write/latch events
    const nextDuty = cyc >= 2 ? 0.54 : 0.5;
    if (cyc === 2) {
      rLoad = 6.0; // load step at cycle 2
    }

    const integrateSpan = (tA: number, tB: number, vSwConst: number, endsWithJump: boolean): void => {
      const dtTotal = tB - tA;
      const dt = dtTotal / subSteps;
      for (let s = 1; s <= subSteps; s += 1) {
        const t = tA + s * dt;
        const di = ((vSwConst - vOut) / l) * dt;
        const dv = ((iL - vOut / rLoad) / c) * dt;
        iL += di;
        vOut += dv;
        if (s < subSteps || !endsWithJump) {
          pushContinuous(t, vSwConst);
        }
      }
    };

    // Integrate tCycleStart -> tSample -> tLatch -> tOnEnd (on-state, v_sw = vin)
    integrateSpan(tCycleStart, tSample, vin, false);
    events.push({
      key: {
        time: tSample,
        tick: Math.round(tSample / tickSeconds),
        microstep: 0,
        priority: 2,
        stableId: 'buck/adc/sample',
        sequence: sequence++,
      },
      source: 'adc',
      registers: { vout_code: Math.round((vOut / 24) * 4096) },
    });

    integrateSpan(tSample, tLatch, vin, false);
    events.push({
      key: {
        time: tLatch,
        tick: Math.round(tLatch / tickSeconds),
        microstep: 0,
        priority: 3,
        stableId: 'buck/pi/ready',
        sequence: sequence++,
      },
      source: 'isr',
      registers: {
        active: Math.round(duty * 1000),
        shadow: Math.round(nextDuty * 1000),
        period: 1000,
        duty: nextDuty,
      },
    });

    if (nextDuty !== duty) {
      dutySamples.push({ time: tLatch, side: 'left', value: duty });
      dutySamples.push({ time: tLatch, side: 'right', value: nextDuty });
      events.push({
        key: {
          time: tLatch,
          tick: Math.round(tLatch / tickSeconds),
          microstep: 1,
          priority: 3,
          stableId: 'buck/pwm/write',
          sequence: sequence++,
        },
        source: 'pwm',
        registers: {
          active: Math.round(duty * 1000),
          shadow: Math.round(nextDuty * 1000),
          period: 1000,
          duty: nextDuty,
        },
      });
      duty = nextDuty;
    } else {
      events.push({
        key: {
          time: tLatch,
          tick: Math.round(tLatch / tickSeconds),
          microstep: 1,
          priority: 4,
          stableId: 'buck/pwm/latch',
          sequence: sequence++,
        },
        source: 'pwm',
        registers: {
          active: Math.round(duty * 1000),
          shadow: Math.round(duty * 1000),
          period: 1000,
          duty,
        },
      });
    }

    // Recompute tOnEnd with updated duty if latched? Keep current active duty for this period:
    integrateSpan(tLatch, tOnEnd, vin, true);

    // Switching turn-off discontinuity at tOnEnd: v_sw jumps vin -> 0
    vSwSamples.push({ time: tOnEnd, side: 'left', value: vin });
    vSwSamples.push({ time: tOnEnd, side: 'right', value: 0 });
    iLSamples.push({ time: tOnEnd, side: 'continuous', value: iL });
    vOutSamples.push({ time: tOnEnd, side: 'continuous', value: vOut });

    events.push({
      key: {
        time: tOnEnd,
        tick: Math.round(tOnEnd / tickSeconds),
        microstep: 0,
        priority: 1,
        stableId: 'buck/pwm/compare',
        sequence: sequence++,
      },
      source: 'switch',
      registers: {
        active: Math.round(duty * 1000),
        shadow: Math.round(duty * 1000),
        period: 1000,
        duty,
      },
    });

    // Off-state interval tOnEnd -> tCycleEnd (v_sw = 0)
    const endsAtTurnOnJump = cyc < cycles - 1;
    integrateSpan(tOnEnd, tCycleEnd, 0, endsAtTurnOnJump);

    if (endsAtTurnOnJump) {
      vSwSamples.push({ time: tCycleEnd, side: 'left', value: 0 });
      vSwSamples.push({ time: tCycleEnd, side: 'right', value: vin });
      iLSamples.push({ time: tCycleEnd, side: 'continuous', value: iL });
      vOutSamples.push({ time: tCycleEnd, side: 'continuous', value: vOut });
    }
  }

  dutySamples.push({ time: cycles * tSw, side: 'continuous', value: duty });

  const signals: SignalSeries[] = [
    {
      descriptor: {
        id: 'v_sw',
        name: 'Switch Node v_sw',
        quantity: 'voltage',
        unit: 'V',
        kind: 'analog',
      },
      samples: vSwSamples,
      color: '#38bdf8',
      visible: true,
    },
    {
      descriptor: {
        id: 'i_l',
        name: 'Inductor Current i_l',
        quantity: 'current',
        unit: 'A',
        kind: 'analog',
      },
      samples: iLSamples,
      color: '#4ade80',
      visible: true,
    },
    {
      descriptor: {
        id: 'v_out',
        name: 'Output Voltage v_out',
        quantity: 'voltage',
        unit: 'V',
        kind: 'analog',
      },
      samples: vOutSamples,
      color: '#facc15',
      visible: true,
    },
    {
      descriptor: {
        id: 'duty',
        name: 'PWM Duty Command',
        quantity: 'register',
        unit: '1',
        kind: 'register',
      },
      samples: dutySamples,
      color: '#f472b6',
      visible: true,
    },
  ];

  return {
    schemaVersion: '1.0',
    fixtureId: 'b0_buck_reference',
    sourcePath: 'builtin://b0_buck',
    timescale: {
      timeUnit: 's',
      tickSeconds,
      epochSeconds: 0,
    },
    signals,
    events,
  };
}

export function getBuiltinFixture(id: BuiltinFixtureId): WaveformDataset {
  switch (id) {
    case 'v01_rc':
      return createV01RcFixture();
    case 'v01_rl':
      return createV01RlFixture();
    case 'b0_buck':
    default:
      return createB0BuckFixture();
  }
}
