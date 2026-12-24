import { validateCircuitDomain } from './circuitValidation.js';
import { validateControlDomain } from './controlValidation.js';
import { isUnitDelayLike, resolveComponentPorts } from './library.js';
import type {
  CanvasDiagnostic,
  ComponentDecl,
  SchematicDocument,
  SchematicValidationResult,
  TuningAlgebraicNodeSpec,
  TuningAnalyzeRequest,
  TuningCompileResult,
  TuningControllerSpec,
} from './types.js';

export function validateSchematic(doc: SchematicDocument): SchematicValidationResult {
  if (doc.kind === 'circuit') {
    const circuit = validateCircuitDomain(doc);
    return {
      kind: 'circuit',
      valid: circuit.valid,
      diagnostics: circuit.diagnostics,
      circuit,
    };
  }
  const control = validateControlDomain(doc);
  return {
    kind: 'control',
    valid: control.valid,
    diagnostics: control.diagnostics,
    control,
  };
}

export interface TuningCompileOptions {
  method?: 'zoh' | 'tustin';
  sampleTimeS?: number;
  prewarpRadS?: number;
  freqMinRadS?: number;
  freqMaxRadS?: number;
  points?: number;
  windowS?: number;
}

function getFiniteNumber(val: unknown): number | null {
  return typeof val === 'number' && Number.isFinite(val) ? val : null;
}

function toAlgebraicKind(comp: ComponentDecl): TuningAlgebraicNodeSpec['kind'] {
  const t = comp.type.toLowerCase();
  if (t === 'unitdelay' || t === 'unit_delay') return 'unit_delay';
  if (t === 'hold' || t === 'zoh') return 'hold';
  if (t === 'isr') return 'isr';
  if (t === 'sum') return 'sum';
  if (t === 'gain') return 'gain';
  if (t === 'pi') return 'pi';
  if (t === 'pid') return 'pid';
  if (t === 'transferfn' || t === 'transfer_fn') return 'transfer_fn';
  if (t === 'saturation' || t === 'comparator' || t === 'switch' || t === 'diode') return 'nonlinear';
  return 'gain';
}

/**
 * Compiles a selected control subgraph (or the entire control document when `selectedIds` is omitted)
 * into a `TuningAnalyzeRequest` compatible with `crates/app/src/tuning.rs`, deriving `directInputs`
 * for instantaneous dependency / algebraic loop checking (with `UnitDelay`/`Hold` breaking cycles).
 */
export function compileControlSubgraphToTuningRequest(
  doc: SchematicDocument,
  selectedIds?: readonly string[],
  options: TuningCompileOptions = {},
): TuningCompileResult {
  const diagnostics: CanvasDiagnostic[] = [];
  const allComponents = doc.components ?? [];
  const selectedSet =
    selectedIds && selectedIds.length > 0
      ? new Set(selectedIds)
      : new Set(allComponents.map((c) => c.id));

  const subComponents = allComponents.filter((c) => selectedSet.has(c.id));
  const defaultClock = doc.clocks && doc.clocks.length > 0 ? doc.clocks[0] : undefined;
  const sampleTimeS = options.sampleTimeS ?? defaultClock?.period ?? 0.00001;

  if (!Number.isFinite(sampleTimeS) || sampleTimeS <= 0) {
    diagnostics.push({
      severity: 'error',
      code: 'tuning.invalid_ts',
      pointer: '/clocks',
      message: `Sample time Ts must be positive and finite (got ${sampleTimeS}).`,
    });
  }

  if (options.method === 'tustin' && options.prewarpRadS !== undefined) {
    const nyquist = Math.PI / sampleTimeS;
    if (
      !Number.isFinite(options.prewarpRadS) ||
      options.prewarpRadS <= 0 ||
      options.prewarpRadS >= nyquist
    ) {
      diagnostics.push({
        severity: 'error',
        code: 'tuning.invalid_prewarp',
        pointer: '/tuning/prewarpRadS',
        message: `Pre-warp frequency wp=${options.prewarpRadS} must satisfy 0 < wp < pi/Ts (${nyquist.toFixed(2)} rad/s).`,
      });
    }
  }

  // Extract plant
  let plantKind: TuningAnalyzeRequest['plantKind'] = 'first_order';
  let firstOrder: TuningAnalyzeRequest['firstOrder'] | undefined;
  let buckPlant: TuningAnalyzeRequest['buckPlant'] | undefined;
  let transferFn: TuningAnalyzeRequest['transferFn'] | undefined;

  const plantComp = subComponents.find((c) => {
    const t = c.type.toLowerCase();
    return (
      t === 'buckaverageplant' ||
      t === 'transferfn' ||
      t === 'transfer_fn' ||
      t === 'firstorderplant'
    );
  });

  if (plantComp) {
    const t = plantComp.type.toLowerCase();
    if (t === 'buckaverageplant') {
      plantKind = 'buck_average';
      const vin = getFiniteNumber(plantComp.vin) ?? 24;
      const l = getFiniteNumber(plantComp.l) ?? 0.0001;
      const c = getFiniteNumber(plantComp.c) ?? 0.00022;
      const rLoad = getFiniteNumber(plantComp.rLoad) ?? 12;
      const duty = getFiniteNumber(plantComp.duty) ?? 0.5;
      if (vin <= 0 || l <= 0 || c <= 0 || rLoad <= 0) {
        diagnostics.push({
          severity: 'error',
          code: 'tuning.non_finite',
          pointer: `/components/${plantComp.id}`,
          message: `BuckAveragePlant "${plantComp.id}" requires positive finite vin, l, c, rLoad.`,
          componentIds: [plantComp.id],
        });
      }
      buckPlant = { vin, l, c, rLoad, duty, ccm: true };
    } else if (t === 'firstorderplant') {
      plantKind = 'first_order';
      const gain = getFiniteNumber(plantComp.gain) ?? 1;
      const tau = getFiniteNumber(plantComp.tau) ?? 0.001;
      if (tau <= 0) {
        diagnostics.push({
          severity: 'error',
          code: 'tuning.invalid_tau',
          pointer: `/components/${plantComp.id}`,
          message: `First-order plant "${plantComp.id}" requires tau > 0 (got ${tau}).`,
          componentIds: [plantComp.id],
        });
      }
      firstOrder = { gain, tau };
    } else {
      const num = Array.isArray(plantComp.num) ? plantComp.num.map(Number) : [1];
      const den = Array.isArray(plantComp.den) ? plantComp.den.map(Number) : [0.001, 1];
      const allFinite = num.every(Number.isFinite) && den.every(Number.isFinite);
      if (!allFinite) {
        diagnostics.push({
          severity: 'error',
          code: 'tuning.non_finite',
          pointer: `/components/${plantComp.id}`,
          message: `TransferFn "${plantComp.id}" contains non-finite coefficients.`,
          componentIds: [plantComp.id],
        });
      } else if (den.length === 0 || den.every((v) => v === 0) || den[0] === 0) {
        diagnostics.push({
          severity: 'error',
          code: 'tuning.invalid_transfer',
          pointer: `/components/${plantComp.id}`,
          message: `TransferFn "${plantComp.id}" has an invalid or zero-leading denominator.`,
          componentIds: [plantComp.id],
        });
      } else if (den.length === 2 && num.length === 1 && den[1] > 0) {
        const tau = den[0] / den[1];
        const gain = num[0] / den[1];
        if (tau <= 0) {
          diagnostics.push({
            severity: 'error',
            code: 'tuning.invalid_tau',
            pointer: `/components/${plantComp.id}`,
            message: `TransferFn "${plantComp.id}" time constant tau must be > 0.`,
            componentIds: [plantComp.id],
          });
        }
        plantKind = 'first_order';
        firstOrder = { gain, tau };
      } else {
        plantKind = 'transfer_fn';
        transferFn = { num, den };
      }
    }
  } else {
    // Default V07 baseline first-order plant when compiling controller-only selection
    plantKind = 'first_order';
    firstOrder = { gain: 1, tau: 0.001 };
  }

  // Extract controller
  let controller: TuningControllerSpec | undefined;
  const ctrlComp = subComponents.find((c) => {
    const t = c.type.toLowerCase();
    return t === 'pi' || t === 'pid' || t === 'gain';
  });
  if (ctrlComp) {
    const t = ctrlComp.type.toLowerCase();
    if (t === 'pi') {
      controller = {
        type: 'PI',
        kp: getFiniteNumber(ctrlComp.kp) ?? 0.01,
        ki: getFiniteNumber(ctrlComp.ki) ?? 10,
      };
    } else if (t === 'pid') {
      controller = {
        type: 'PID',
        kp: getFiniteNumber(ctrlComp.kp) ?? 0.01,
        ki: getFiniteNumber(ctrlComp.ki) ?? 10,
        kd: getFiniteNumber(ctrlComp.kd) ?? 0,
        nFilter: getFiniteNumber(ctrlComp.nFilter) ?? 100,
      };
    } else {
      controller = {
        type: 'Gain',
        gain: getFiniteNumber(ctrlComp.gain) ?? 1,
      };
    }
  }

  // Compile algebraicNodes with auto-derived directInputs
  const defaultClockId = defaultClock?.clockId ?? 'sample';
  const incomingByNode = new Map<string, { sourceId: string; toPortId: string }[]>();
  for (const conn of doc.connections ?? []) {
    const fromOwner = conn.from.componentId ? conn.from.componentId : conn.from.instanceId;
    const toOwner = conn.to.componentId ? conn.to.componentId : conn.to.instanceId;
    if (!selectedSet.has(fromOwner) || !selectedSet.has(toOwner)) continue;
    const arr = incomingByNode.get(toOwner) ?? [];
    arr.push({ sourceId: fromOwner, toPortId: conn.to.portId });
    incomingByNode.set(toOwner, arr);
  }

  const algebraicNodes: TuningAlgebraicNodeSpec[] = subComponents.map((comp) => {
    const breaksLoop = isUnitDelayLike(comp);
    const resolvedPorts = resolveComponentPorts(comp, defaultClockId);
    const directPortSet = new Set<string>();
    if (!breaksLoop) {
      for (const rp of resolvedPorts) {
        if (rp.port.direction === 'output' && Array.isArray(rp.port.directInputs)) {
          for (const inId of rp.port.directInputs) {
            directPortSet.add(inId);
          }
        }
      }
    }
    const incoming = incomingByNode.get(comp.id) ?? [];
    const directInputs = breaksLoop
      ? []
      : Array.from(
          new Set(
            incoming
              .filter((edge) => directPortSet.size === 0 || directPortSet.has(edge.toPortId))
              .map((edge) => edge.sourceId),
          ),
        );

    const kind = toAlgebraicKind(comp);
    const resolvedGain =
      typeof comp.gain === 'number'
        ? comp.gain
        : (kind === 'pi' || kind === 'pid') && typeof comp.kp === 'number'
          ? comp.kp
          : undefined;

    return {
      id: comp.id,
      kind,
      ...(resolvedGain !== undefined ? { gain: resolvedGain } : {}),
      ...(typeof comp.bias === 'number' ? { bias: comp.bias } : {}),
      directInputs,
      inputs: incoming.map((edge) => {
        const weights = comp.weights as Record<string, number> | undefined;
        const w = weights && typeof weights[edge.toPortId] === 'number' ? weights[edge.toPortId] : 1;
        return { sourceId: edge.sourceId, weight: w };
      }),
    };
  });

  const clocks = (doc.clocks ?? []).map((clk) => ({
    clockId: clk.clockId,
    periodS: clk.period,
    ...(options.windowS !== undefined ? { windowS: options.windowS } : {}),
  }));

  const hasError = diagnostics.some((d) => d.severity === 'error');
  if (hasError) {
    return {
      request: null,
      diagnostics,
      selectedNodeIds: subComponents.map((c) => c.id),
    };
  }

  return {
    request: {
      plantKind,
      ...(firstOrder ? { firstOrder } : {}),
      ...(buckPlant ? { buckPlant } : {}),
      ...(transferFn ? { transferFn } : {}),
      ...(controller ? { controller } : {}),
      method: options.method ?? 'zoh',
      sampleTimeS,
      ...(options.prewarpRadS !== undefined ? { prewarpRadS: options.prewarpRadS } : {}),
      freqMinRadS: options.freqMinRadS ?? 1,
      freqMaxRadS: options.freqMaxRadS ?? 1e6,
      points: options.points ?? 200,
      ...(clocks.length > 0 ? { clocks } : {}),
      algebraicNodes,
    },
    diagnostics,
    selectedNodeIds: subComponents.map((c) => c.id),
  };
}
