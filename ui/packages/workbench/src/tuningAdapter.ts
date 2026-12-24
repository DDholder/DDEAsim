import {
  compileControlSubgraphToTuningRequest,
  type CanvasDiagnostic,
  type SchematicDocument,
  type TuningCompileOptions,
} from '@ddea/canvas';
import type {
  BodeCurveResult,
  BodePoint,
  BuckOperatingPoint,
  ComplexPole,
  HostAlgebraicEquationSpec,
  HostDiscretizationMethod,
  HostPlantModelSpec,
  HostTimingConfig,
  HostTuningAnalyzeRequest,
  MultirateResult,
  StabilityMargins,
  TuningAnalyzeResult,
} from './bridge.js';

export interface HostTuningCompileOptions extends TuningCompileOptions {
  switchingHz?: number;
  timing?: HostTimingConfig;
  windowS?: number;
}

export interface HostTuningCompileOutput {
  request: HostTuningAnalyzeRequest | null;
  diagnostics: CanvasDiagnostic[];
  selectedNodeIds: string[];
}

function buildLogGrid(minRadS: number, maxRadS: number, count: number): number[] {
  const n = Math.max(8, Math.min(400, Math.floor(count)));
  const lo = Math.log10(Math.max(1e-3, minRadS));
  const hi = Math.log10(Math.max(minRadS * 10, maxRadS));
  const out: number[] = [];
  for (let i = 0; i < n; i += 1) {
    out.push(10 ** (lo + ((hi - lo) * i) / (n - 1)));
  }
  return out;
}

/**
 * Compiles a selected `DDEAControl` subgraph via `@ddea/canvas` `compileControlSubgraphToTuningRequest`
 * and translates the result 1:1 into `crates/app/src/tuning.rs`'s `TuningAnalyzeRequest` serde shape.
 */
export function toHostTuningRequest(
  doc: SchematicDocument,
  selectedIds?: readonly string[],
  options: HostTuningCompileOptions = {},
): HostTuningCompileOutput {
  const compiled = compileControlSubgraphToTuningRequest(doc, selectedIds, options);
  if (!compiled.request) {
    return {
      request: null,
      diagnostics: compiled.diagnostics,
      selectedNodeIds: compiled.selectedNodeIds,
    };
  }

  const req = compiled.request;
  let plant: HostPlantModelSpec | undefined;
  if (req.plantKind === 'first_order' && req.firstOrder) {
    plant = {
      kind: 'firstOrder',
      gain: req.firstOrder.gain,
      tau: req.firstOrder.tau,
    };
  } else if (req.plantKind === 'buck_average' && req.buckPlant) {
    const buckComp = (doc.components ?? []).find(
      (c) =>
        c.type.toLowerCase() === 'buckaverageplant' &&
        (compiled.selectedNodeIds.length === 0 || compiled.selectedNodeIds.includes(c.id)),
    );
    const swHz =
      options.switchingHz ??
      (typeof buckComp?.switchingHz === 'number' && Number.isFinite(buckComp.switchingHz)
        ? buckComp.switchingHz
        : 100_000);
    plant = {
      kind: 'buckAverage',
      vin: req.buckPlant.vin,
      l: req.buckPlant.l,
      c: req.buckPlant.c,
      rLoad: req.buckPlant.rLoad,
      switchingHz: swHz,
      duty: req.buckPlant.duty ?? 0.5,
    };
  } else if (req.plantKind === 'transfer_fn' && req.transferFn) {
    plant = {
      kind: 'transferFn',
      numerator: req.transferFn.num,
      denominator: req.transferFn.den,
    };
  }

  let controller: HostPlantModelSpec | undefined;
  if (req.controller) {
    if (req.controller.type === 'PI') {
      controller = {
        kind: 'pi',
        kp: req.controller.kp ?? 0.01,
        ki: req.controller.ki ?? 10,
      };
    } else if (req.controller.type === 'PID') {
      controller = {
        kind: 'pid',
        kp: req.controller.kp ?? 0.01,
        ki: req.controller.ki ?? 10,
        kd: req.controller.kd ?? 0,
        filterRadS: req.controller.nFilter ?? 1000,
      };
    } else if (req.controller.type === 'Gain') {
      controller = {
        kind: 'transferFn',
        numerator: [req.controller.gain ?? 1],
        denominator: [1],
      };
    } else if (req.controller.type === 'TransferFn') {
      controller = {
        kind: 'transferFn',
        numerator: req.controller.num ?? [1],
        denominator: req.controller.den ?? [1],
      };
    }
  }

  const method: HostDiscretizationMethod =
    req.method === 'tustin'
      ? {
          kind: 'tustin',
          ...(req.prewarpRadS !== undefined ? { prewarpRadS: req.prewarpRadS } : {}),
        }
      : { kind: 'zoh' };

  const omegaRadS = buildLogGrid(
    req.freqMinRadS ?? 1,
    req.freqMaxRadS ?? 1e6,
    req.points ?? 121,
  );

  const multirate =
    req.clocks && req.clocks.length > 0
      ? {
          windowS: options.windowS ?? 0.001,
          rates: req.clocks.map((clk) => ({
            id: clk.clockId,
            periodS: clk.periodS,
            phaseS: 0,
          })),
        }
      : undefined;

  const compById = new Map((doc.components ?? []).map((c) => [c.id, c]));
  const algebraicLoop: HostAlgebraicEquationSpec[] = (req.algebraicNodes ?? []).map((node) => {
    if (node.kind === 'isr' || node.kind === 'nonlinear') {
      return {
        id: node.id,
        kind: node.kind,
        bias: node.bias ?? 0,
        directInputs: node.directInputs,
      };
    }
    const comp = compById.get(node.id);
    const nodeKp = (node as { kp?: unknown }).kp;
    const rawGain =
      typeof node.gain === 'number' && Number.isFinite(node.gain)
        ? node.gain
        : typeof nodeKp === 'number' && Number.isFinite(nodeKp)
          ? nodeKp
          : (node.kind === 'pi' || node.kind === 'pid') &&
              typeof comp?.kp === 'number' &&
              Number.isFinite(comp.kp)
            ? comp.kp
            : undefined;
    const nodeGain = rawGain ?? 1;

    const terms: Record<string, number> = {};
    const diSet = new Set(node.directInputs);
    for (const edge of node.inputs ?? []) {
      if (diSet.has(edge.sourceId)) {
        terms[edge.sourceId] = (terms[edge.sourceId] ?? 0) + nodeGain * (edge.weight ?? 1);
      }
    }
    return {
      id: node.id,
      kind: 'affine',
      bias: node.bias ?? 0,
      terms,
      directInputs: [],
    };
  });

  return {
    request: {
      ...(plant ? { plant } : {}),
      ...(controller ? { controller } : {}),
      ts: req.sampleTimeS,
      method,
      omegaRadS,
      ...(options.timing ? { timing: options.timing } : {}),
      ...(multirate ? { multirate } : {}),
      ...(algebraicLoop.length > 0 ? { algebraicLoop } : {}),
    },
    diagnostics: compiled.diagnostics,
    selectedNodeIds: compiled.selectedNodeIds,
  };
}

interface Cpx {
  re: number;
  im: number;
}

function cAdd(a: Cpx, b: Cpx): Cpx {
  return { re: a.re + b.re, im: a.im + b.im };
}

function cMul(a: Cpx, b: Cpx): Cpx {
  return { re: a.re * b.re - a.im * b.im, im: a.re * b.im + a.im * b.re };
}

function cDiv(a: Cpx, b: Cpx): Cpx {
  const denom = b.re * b.re + b.im * b.im;
  if (denom === 0) return { re: Number.NaN, im: Number.NaN };
  return {
    re: (a.re * b.re + a.im * b.im) / denom,
    im: (a.im * b.re - a.re * b.im) / denom,
  };
}

function evalPoly(coeffs: number[], s: Cpx): Cpx {
  let acc: Cpx = { re: 0, im: 0 };
  for (const c of coeffs) {
    acc = cAdd(cMul(acc, s), { re: c, im: 0 });
  }
  return acc;
}

function evalSpecAtS(spec: HostPlantModelSpec, s: Cpx): Cpx {
  switch (spec.kind) {
    case 'firstOrder':
      return cDiv({ re: spec.gain, im: 0 }, { re: spec.tau * s.re + 1, im: spec.tau * s.im });
    case 'buckAverage': {
      const s2 = cMul(s, s);
      const denom = cAdd(
        cAdd(
          { re: spec.l * spec.c * s2.re, im: spec.l * spec.c * s2.im },
          { re: (spec.l / spec.rLoad) * s.re, im: (spec.l / spec.rLoad) * s.im },
        ),
        { re: 1, im: 0 },
      );
      return cDiv({ re: spec.vin, im: 0 }, denom);
    }
    case 'transferFn':
      return cDiv(evalPoly(spec.numerator, s), evalPoly(spec.denominator, s));
    case 'pi':
      return cAdd({ re: spec.kp, im: 0 }, cDiv({ re: spec.ki, im: 0 }, s));
    case 'pid': {
      const iTerm = cDiv({ re: spec.ki, im: 0 }, s);
      const dTerm = cDiv(
        { re: spec.kd * spec.filterRadS * s.re, im: spec.kd * spec.filterRadS * s.im },
        { re: s.re + spec.filterRadS, im: s.im },
      );
      return cAdd({ re: spec.kp, im: 0 }, cAdd(iTerm, dTerm));
    }
    case 'stateSpace':
      return { re: spec.d, im: 0 };
  }
}

function computeMarginsLocal(points: BodePoint[]): StabilityMargins {
  const margins: StabilityMargins = {
    gainCrossoverRadS: null,
    phaseMarginDeg: null,
    phaseCrossoverRadS: null,
    gainMarginDb: null,
  };
  const valid = points.filter((p) => p.valid && p.omegaRadS > 0);
  for (let i = 1; i < valid.length; i += 1) {
    const a = valid[i - 1];
    const b = valid[i];
    if (
      margins.gainCrossoverRadS === null &&
      ((a.gainDb >= 0 && b.gainDb <= 0) || (a.gainDb <= 0 && b.gainDb >= 0)) &&
      a.gainDb !== b.gainDb
    ) {
      const frac = (0 - a.gainDb) / (b.gainDb - a.gainDb);
      const logW = Math.log(a.omegaRadS) + frac * (Math.log(b.omegaRadS) - Math.log(a.omegaRadS));
      const phase = a.phaseDeg + frac * (b.phaseDeg - a.phaseDeg);
      margins.gainCrossoverRadS = Math.exp(logW);
      margins.phaseMarginDeg = 180 + phase;
    }
    if (
      margins.phaseCrossoverRadS === null &&
      ((a.phaseDeg >= -180 && b.phaseDeg <= -180) || (a.phaseDeg <= -180 && b.phaseDeg >= -180)) &&
      a.phaseDeg !== b.phaseDeg
    ) {
      const frac = (-180 - a.phaseDeg) / (b.phaseDeg - a.phaseDeg);
      const logW = Math.log(a.omegaRadS) + frac * (Math.log(b.omegaRadS) - Math.log(a.omegaRadS));
      const gain = a.gainDb + frac * (b.gainDb - a.gainDb);
      margins.phaseCrossoverRadS = Math.exp(logW);
      margins.gainMarginDb = -gain;
    }
  }
  return margins;
}

/**
 * Browser-only fallback analyzer when running Vite standalone without `desktop_host.exe`.
 * When `desktop_host.exe` is attached, `tuning.analyze` runs on Rust `crates/app/src/tuning.rs`.
 */
export function computeLocalTuningFallback(req: HostTuningAnalyzeRequest): TuningAnalyzeResult {
  const grid =
    req.omegaRadS && req.omegaRadS.length > 0 ? req.omegaRadS : buildLogGrid(1, 1e6, 121);
  const ts = req.ts ?? null;
  const nyquist = ts && ts > 0 ? Math.PI / ts : null;

  let buckOperatingPoint: BuckOperatingPoint | null = null;
  if (req.plant?.kind === 'buckAverage') {
    const p = req.plant;
    const voltageV = p.duty * p.vin;
    const currentA = voltageV / p.rLoad;
    const ripple = (p.duty * p.vin * (1 - p.duty)) / (p.l * p.switchingHz);
    const valleyCurrentA = currentA - 0.5 * ripple;
    buckOperatingPoint = {
      ccm: valleyCurrentA > 0,
      duty: p.duty,
      vin: p.vin,
      rLoad: p.rLoad,
      l: p.l,
      c: p.c,
      switchingHz: p.switchingHz,
      voltageV,
      currentA,
      valleyCurrentA,
    };
  }

  const evalLoopAtS = (s: Cpx): Cpx => {
    const pVal = req.plant ? evalSpecAtS(req.plant, s) : { re: 1, im: 0 };
    const cVal = req.controller ? evalSpecAtS(req.controller, s) : { re: 1, im: 0 };
    return cMul(pVal, cVal);
  };

  const buildCurve = (isDiscrete: boolean): BodeCurveResult => {
    const points: BodePoint[] = [];
    let prevPhase: number | null = null;
    for (const w of grid) {
      if (isDiscrete && nyquist !== null && w >= nyquist) {
        points.push({
          omegaRadS: w,
          gainDb: 0,
          phaseDeg: 0,
          valid: false,
          reason: 'above_nyquist',
        });
        continue;
      }
      let sEval: Cpx = { re: 0, im: w };
      if (isDiscrete && ts) {
        if (req.method?.kind === 'tustin') {
          let k = 2 / ts;
          if (req.method.prewarpRadS && req.method.prewarpRadS > 0 && req.method.prewarpRadS < nyquist!) {
            k = req.method.prewarpRadS / Math.tan((req.method.prewarpRadS * ts) / 2);
          }
          const z = { re: Math.cos(w * ts), im: Math.sin(w * ts) };
          const num = { re: z.re - 1, im: z.im };
          const den = { re: z.re + 1, im: z.im };
          const frac = cDiv(num, den);
          sEval = { re: k * frac.re, im: k * frac.im };
        } else {
          // ZOH phase delay approximation for browser preview
          sEval = { re: 0, im: w };
        }
      }
      const resp = evalLoopAtS(sEval);
      const mag = Math.hypot(resp.re, resp.im);
      if (!Number.isFinite(mag) || mag === 0) {
        points.push({
          omegaRadS: w,
          gainDb: 0,
          phaseDeg: 0,
          valid: false,
          reason: 'zero_magnitude',
        });
        continue;
      }
      let phase = Math.atan2(resp.im, resp.re);
      if (isDiscrete && ts && req.method?.kind !== 'tustin') {
        phase -= 0.5 * w * ts;
      }
      if (prevPhase !== null) {
        phase += 2 * Math.PI * Math.round((prevPhase - phase) / (2 * Math.PI));
      }
      prevPhase = phase;
      points.push({
        omegaRadS: w,
        gainDb: 20 * Math.log10(mag),
        phaseDeg: (phase * 180) / Math.PI,
        valid: true,
      });
    }
    return {
      points,
      ts: isDiscrete ? ts : null,
      method: isDiscrete ? req.method ?? { kind: 'zoh' } : null,
      nyquistRadS: isDiscrete ? nyquist : null,
      margins: computeMarginsLocal(points),
    };
  };

  const continuous = buildCurve(false);
  const discrete = ts ? buildCurve(true) : null;
  const discretePoles: ComplexPole[] = [];
  if (ts && req.plant?.kind === 'firstOrder') {
    discretePoles.push({ re: Math.exp(-ts / req.plant.tau), im: 0 });
  }

  let multirate: MultirateResult | null = null;
  if (req.multirate) {
    const win = req.multirate.windowS;
    multirate = {
      windowS: win,
      rates: req.multirate.rates.map((r) => ({
        id: r.id,
        periodS: r.periodS,
        frequencyHz: 1 / r.periodS,
        triggerCount: Math.ceil(win / r.periodS),
      })),
    };
  }

  return {
    ok: true,
    buckOperatingPoint,
    continuous,
    discrete,
    discretePoles,
    margins: {
      continuous: continuous.margins,
      discrete: discrete ? discrete.margins : null,
    },
    multirate,
    algebraicLoop: {
      solved: true,
      hasCycle: false,
      cyclePaths: [],
      values: {},
    },
    diagnostics: [],
  };
}
