import {
  getComponentTypeDescriptor,
  resolveComponentPorts,
  resolveInstancePorts,
} from './library.js';
import { getConnectionId } from './model.js';
import type {
  AlgebraicLoopInfo,
  CanvasDiagnostic,
  ClockBadgeInfo,
  ComponentDecl,
  ConnectionEndpoint,
  ControlValidationResult,
  PortDecl,
  SchematicDocument,
} from './types.js';

const CLOCK_PALETTE = [
  '#38bdf8',
  '#4ade80',
  '#facc15',
  '#f472b6',
  '#a78bfa',
  '#fb923c',
  '#2dd4bf',
];

export function formatClockFrequency(periodS: number): string {
  if (!Number.isFinite(periodS) || periodS <= 0) return 'INVALID';
  const freq = 1 / periodS;
  const trim = (n: number): string => {
    const rounded = Math.round(n * 1000) / 1000;
    return Number.isInteger(rounded) ? String(rounded) : rounded.toPrecision(3).replace(/\.?0+$/, '');
  };
  if (freq >= 1e6) return `${trim(freq / 1e6)} MHz`;
  if (freq >= 1e3) return `${trim(freq / 1e3)} kHz`;
  if (freq >= 1) return `${trim(freq)} Hz`;
  return `${trim(freq * 1e3)} mHz`;
}

export function deriveClockBadges(doc: SchematicDocument): Record<string, ClockBadgeInfo> {
  const badges: Record<string, ClockBadgeInfo> = {
    continuous: {
      clockId: 'continuous',
      periodS: null,
      freqHz: null,
      label: 'CONT',
      color: '#94a3b8',
      isContinuous: true,
    },
  };
  const clocks = doc.clocks ?? [];
  clocks.forEach((clk, idx) => {
    const valid = Number.isFinite(clk.period) && clk.period > 0;
    badges[clk.clockId] = {
      clockId: clk.clockId,
      periodS: valid ? clk.period : null,
      freqHz: valid ? 1 / clk.period : null,
      label: valid ? formatClockFrequency(clk.period) : `${clk.clockId} (?)`,
      color: CLOCK_PALETTE[idx % CLOCK_PALETTE.length],
      isContinuous: false,
    };
  });
  return badges;
}

function getEndpointOwner(ep: ConnectionEndpoint): string {
  return ep.componentId ? ep.componentId : ep.instanceId;
}

function portVertexKey(ownerId: string, portId: string): string {
  return `${ownerId}::${portId}`;
}

function resolvePortForControl(
  ep: ConnectionEndpoint,
  componentPortsMap: Map<string, Map<string, PortDecl>>,
  instancePortsMap: Map<string, Map<string, PortDecl>>,
  projectPortsMap: Map<string, PortDecl>,
): PortDecl | undefined {
  const owner = getEndpointOwner(ep);
  if (owner === 'self') return projectPortsMap.get(ep.portId);
  return componentPortsMap.get(owner)?.get(ep.portId) ?? instancePortsMap.get(owner)?.get(ep.portId);
}

function solveLinearSystem(matrix: number[][], rhs: number[]): number[] | null {
  const n = rhs.length;
  const a = matrix.map((row, i) => [...row, rhs[i]]);

  for (let col = 0; col < n; col += 1) {
    let pivotRow = col;
    let maxVal = Math.abs(a[col][col]);
    for (let r = col + 1; r < n; r += 1) {
      const v = Math.abs(a[r][col]);
      if (v > maxVal) {
        maxVal = v;
        pivotRow = r;
      }
    }
    if (maxVal < 1e-12) return null;
    if (pivotRow !== col) {
      const tmp = a[col];
      a[col] = a[pivotRow];
      a[pivotRow] = tmp;
    }
    const pivot = a[col][col];
    for (let c = col; c <= n; c += 1) {
      a[col][c] /= pivot;
    }
    for (let r = 0; r < n; r += 1) {
      if (r === col) continue;
      const factor = a[r][col];
      if (Math.abs(factor) < 1e-15) continue;
      for (let c = col; c <= n; c += 1) {
        a[r][c] -= factor * a[col][c];
      }
    }
  }
  return a.map((row) => row[n]);
}

function computeDeterminant(matrix: number[][]): number {
  const n = matrix.length;
  const a = matrix.map((row) => [...row]);
  let det = 1;
  for (let col = 0; col < n; col += 1) {
    let pivotRow = col;
    let maxVal = Math.abs(a[col][col]);
    for (let r = col + 1; r < n; r += 1) {
      const v = Math.abs(a[r][col]);
      if (v > maxVal) {
        maxVal = v;
        pivotRow = r;
      }
    }
    if (maxVal < 1e-15) return 0;
    if (pivotRow !== col) {
      const tmp = a[col];
      a[col] = a[pivotRow];
      a[pivotRow] = tmp;
      det = -det;
    }
    det *= a[col][col];
    for (let r = col + 1; r < n; r += 1) {
      const factor = a[r][col] / a[col][col];
      for (let c = col; c < n; c += 1) {
        a[r][c] -= factor * a[col][c];
      }
    }
  }
  return det;
}

export function validateControlDomain(doc: SchematicDocument): ControlValidationResult {
  const diagnostics: CanvasDiagnostic[] = [];
  const errorNodeSet = new Set<string>();
  const errorConnectionSet = new Set<string>();

  const clockBadges = deriveClockBadges(doc);
  const defaultClockId = doc.clocks && doc.clocks.length > 0 ? doc.clocks[0].clockId : 'sample';

  // Validate clocks
  const seenClockIds = new Set<string>(['continuous']);
  for (const clk of doc.clocks ?? []) {
    if (!clk.clockId || seenClockIds.has(clk.clockId)) {
      diagnostics.push({
        severity: 'error',
        code: 'clock.duplicate',
        pointer: '/clocks',
        message: `Duplicate or empty clockId "${clk.clockId}".`,
      });
    } else {
      seenClockIds.add(clk.clockId);
    }
    if (!Number.isFinite(clk.period) || clk.period <= 0) {
      diagnostics.push({
        severity: 'error',
        code: 'clock.period',
        pointer: '/clocks',
        message: `Clock "${clk.clockId}" must have a positive finite period in seconds.`,
      });
    }
  }

  const projectPortsMap = new Map<string, PortDecl>();
  for (const p of doc.ports ?? []) {
    projectPortsMap.set(p.portId, p);
  }

  const componentMap = new Map<string, ComponentDecl>();
  const componentPortsMap = new Map<string, Map<string, PortDecl>>();
  const nodeClockBadges: Record<string, ClockBadgeInfo[]> = {};

  const recordClockBadgeForNode = (nodeId: string, clockId: string) => {
    const badge = clockBadges[clockId];
    if (!badge) return;
    const list = nodeClockBadges[nodeId] ?? [];
    if (!list.some((b) => b.clockId === clockId)) {
      list.push(badge);
      nodeClockBadges[nodeId] = list;
    }
  };

  for (const comp of doc.components ?? []) {
    componentMap.set(comp.id, comp);
    const pMap = new Map<string, PortDecl>();
    const resolved = resolveComponentPorts(comp, defaultClockId);

    // Optional per-side clock override for explicit rate-transition blocks (Hold / ZOH / ADC / PWM)
    const inputClockOverride = typeof comp.inputClockId === 'string' ? comp.inputClockId : undefined;
    const outputClockOverride = typeof comp.outputClockId === 'string' ? comp.outputClockId : undefined;

    for (const rp of resolved) {
      let port = rp.port;
      if (port.direction === 'input' && inputClockOverride) {
        port = { ...port, clockId: inputClockOverride };
      } else if (port.direction === 'output' && outputClockOverride) {
        port = { ...port, clockId: outputClockOverride };
      }
      pMap.set(port.portId, port);
      recordClockBadgeForNode(comp.id, port.clockId);
      if (!seenClockIds.has(port.clockId)) {
        errorNodeSet.add(comp.id);
        diagnostics.push({
          severity: 'error',
          code: 'port.clock',
          pointer: `/components/${comp.id}`,
          message: `Unknown clockId "${port.clockId}" on ${comp.id}.${port.portId}.`,
          componentIds: [comp.id],
        });
      }
    }
    componentPortsMap.set(comp.id, pMap);
  }

  const instancePortsMap = new Map<string, Map<string, PortDecl>>();
  for (const inst of doc.instances ?? []) {
    const pMap = new Map<string, PortDecl>();
    for (const rp of resolveInstancePorts(inst)) {
      pMap.set(rp.port.portId, rp.port);
      recordClockBadgeForNode(inst.instanceId, rp.port.clockId);
    }
    instancePortsMap.set(inst.instanceId, pMap);
  }

  for (const p of doc.ports ?? []) {
    recordClockBadgeForNode(`port:${p.portId}`, p.clockId);
  }

  // 1. Validate directed signal/trigger connections & build port graph
  const drivenInputs = new Map<string, string[]>();
  const portGraphAdj = new Map<string, Set<string>>();
  const addGraphEdge = (u: string, v: string) => {
    if (!portGraphAdj.has(u)) portGraphAdj.set(u, new Set());
    portGraphAdj.get(u)!.add(v);
  };

  interface ValidWireInfo {
    connId: string;
    fromOwner: string;
    fromPortId: string;
    toOwner: string;
    toPortId: string;
    fromVertex: string;
    toVertex: string;
  }
  const validWires: ValidWireInfo[] = [];

  (doc.connections ?? []).forEach((conn, index) => {
    const connId = getConnectionId(conn, index);
    const pointer = `/connections/${index}`;
    const fromOwner = getEndpointOwner(conn.from);
    const toOwner = getEndpointOwner(conn.to);

    const fromPort = resolvePortForControl(
      conn.from,
      componentPortsMap,
      instancePortsMap,
      projectPortsMap,
    );
    const toPort = resolvePortForControl(
      conn.to,
      componentPortsMap,
      instancePortsMap,
      projectPortsMap,
    );

    if (!fromPort) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.port',
        pointer: `${pointer}/from/portId`,
        message: `Unknown source port "${fromOwner}.${conn.from.portId}".`,
        connectionIds: [connId],
      });
      return;
    }
    if (!toPort) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.port',
        pointer: `${pointer}/to/portId`,
        message: `Unknown target port "${toOwner}.${conn.to.portId}".`,
        connectionIds: [connId],
      });
      return;
    }

    if (fromPort.kind === 'physical' || toPort.kind === 'physical') {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.kind',
        pointer: `${pointer}/to/portId`,
        message: `Directed control graph cannot directly wire physical terminal (${fromPort.kind} -> ${toPort.kind}); use ControlledSource or MeasurementProbe.`,
        connectionIds: [connId],
      });
      return;
    }

    const fromIsProjectPort = fromOwner === 'self';
    const toIsProjectPort = toOwner === 'self';
    const validFromDir = fromIsProjectPort
      ? fromPort.direction === 'input'
      : fromPort.direction === 'output';
    const validToDir = toIsProjectPort
      ? toPort.direction === 'output'
      : toPort.direction === 'input';

    if (!validFromDir) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.direction',
        pointer: `${pointer}/from/portId`,
        message: `Source endpoint "${fromOwner}.${conn.from.portId}" must be an output (or project input).`,
        connectionIds: [connId],
      });
    }
    if (!validToDir) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.direction',
        pointer: `${pointer}/to/portId`,
        message: `Target endpoint "${toOwner}.${conn.to.portId}" must be an input (or project output).`,
        connectionIds: [connId],
      });
    } else {
      const targetKey = portVertexKey(toOwner, conn.to.portId);
      const existing = drivenInputs.get(targetKey) ?? [];
      existing.push(connId);
      drivenInputs.set(targetKey, existing);
      if (existing.length > 1) {
        for (const cid of existing) errorConnectionSet.add(cid);
        if (toOwner !== 'self') errorNodeSet.add(toOwner);
        diagnostics.push({
          severity: 'error',
          code: 'connection.drivers',
          pointer: `${pointer}/to/portId`,
          message: `Input "${toOwner}.${conn.to.portId}" has multiple drivers (${existing.length}).`,
          connectionIds: [...existing],
          componentIds: toOwner === 'self' ? undefined : [toOwner],
        });
      }
    }

    if (fromPort.kind !== toPort.kind) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.kind',
        pointer: `${pointer}/to/portId`,
        message: `Port kinds differ (${fromPort.kind} vs ${toPort.kind}).`,
        connectionIds: [connId],
      });
    }
    if (fromPort.dtype !== toPort.dtype) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.dtype',
        pointer: `${pointer}/to/portId`,
        message: `Data types differ (${fromPort.dtype} vs ${toPort.dtype}).`,
        connectionIds: [connId],
      });
    }
    if (fromPort.width !== toPort.width) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.width',
        pointer: `${pointer}/to/portId`,
        message: `Widths differ (${fromPort.width} vs ${toPort.width}).`,
        connectionIds: [connId],
      });
    }
    if (fromPort.unit !== toPort.unit) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.unit',
        pointer: `${pointer}/to/portId`,
        message: `Units differ (${fromPort.unit} vs ${toPort.unit}).`,
        connectionIds: [connId],
      });
    }
    if (fromPort.clockId !== toPort.clockId) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.clock',
        pointer: `${pointer}/to/portId`,
        message: `Clock domains differ (${fromPort.clockId} vs ${toPort.clockId}); insert an explicit Hold/ZOH block.`,
        connectionIds: [connId],
        suggestion: 'Insert a Hold / ZOH rate-transition block between mismatched clock domains.',
      });
    }

    if (validFromDir && validToDir) {
      const fromV = portVertexKey(fromOwner, conn.from.portId);
      const toV = portVertexKey(toOwner, conn.to.portId);
      addGraphEdge(fromV, toV);
      validWires.push({
        connId,
        fromOwner,
        fromPortId: conn.from.portId,
        toOwner,
        toPortId: conn.to.portId,
        fromVertex: fromV,
        toVertex: toV,
      });
    }
  });

  // 2. Add internal direct-feedthrough edges for blocks, instances, and project ports
  const allVertices = new Set<string>(portGraphAdj.keys());
  for (const targets of portGraphAdj.values()) {
    for (const t of targets) allVertices.add(t);
  }

  for (const [compId, pMap] of componentPortsMap.entries()) {
    for (const port of pMap.values()) {
      const vOut = portVertexKey(compId, port.portId);
      allVertices.add(vOut);
      if (port.direction === 'output' && Array.isArray(port.directInputs)) {
        for (const inId of port.directInputs) {
          const vIn = portVertexKey(compId, inId);
          allVertices.add(vIn);
          addGraphEdge(vIn, vOut);
        }
      }
    }
  }

  for (const [instId, pMap] of instancePortsMap.entries()) {
    for (const port of pMap.values()) {
      const vOut = portVertexKey(instId, port.portId);
      allVertices.add(vOut);
      if (port.direction === 'output' && Array.isArray(port.directInputs)) {
        for (const inId of port.directInputs) {
          const vIn = portVertexKey(instId, inId);
          allVertices.add(vIn);
          addGraphEdge(vIn, vOut);
        }
      }
    }
  }

  // 3. Tarjan SCC detection on instantaneous port graph
  let indexCounter = 0;
  const indices = new Map<string, number>();
  const lowlink = new Map<string, number>();
  const onStack = new Set<string>();
  const stack: string[] = [];
  const sccs: string[][] = [];

  const strongConnect = (v: string) => {
    indices.set(v, indexCounter);
    lowlink.set(v, indexCounter);
    indexCounter += 1;
    stack.push(v);
    onStack.add(v);

    for (const w of portGraphAdj.get(v) ?? []) {
      if (!indices.has(w)) {
        strongConnect(w);
        lowlink.set(v, Math.min(lowlink.get(v)!, lowlink.get(w)!));
      } else if (onStack.has(w)) {
        lowlink.set(v, Math.min(lowlink.get(v)!, indices.get(w)!));
      }
    }

    if (lowlink.get(v) === indices.get(v)) {
      const component: string[] = [];
      let w: string;
      do {
        w = stack.pop()!;
        onStack.delete(w);
        component.push(w);
      } while (w !== v);
      sccs.push(component);
    }
  };

  for (const v of Array.from(allVertices).sort()) {
    if (!indices.has(v)) {
      strongConnect(v);
    }
  }

  const algebraicLoops: AlgebraicLoopInfo[] = [];
  const loopNodeSet = new Set<string>();
  const loopEdgeSet = new Set<string>();

  for (const scc of sccs) {
    const hasSelfLoop = scc.length === 1 && Boolean(portGraphAdj.get(scc[0])?.has(scc[0]));
    if (scc.length <= 1 && !hasSelfLoop) continue;

    const sccSet = new Set(scc);
    const edgeIds = validWires
      .filter((w) => sccSet.has(w.fromVertex) && sccSet.has(w.toVertex))
      .map((w) => w.connId);

    // Extract deterministic ordered cycle of block IDs via simple DFS inside SCC
    const blockAdj = new Map<string, string[]>();
    for (const w of validWires) {
      if (!sccSet.has(w.fromVertex) || !sccSet.has(w.toVertex)) continue;
      if (!blockAdj.has(w.fromOwner)) blockAdj.set(w.fromOwner, []);
      if (!blockAdj.get(w.fromOwner)!.includes(w.toOwner)) {
        blockAdj.get(w.fromOwner)!.push(w.toOwner);
      }
    }
    const blockIds = Array.from(
      new Set(
        scc
          .map((v) => v.split('::')[0])
          .filter((id) => id !== 'self'),
      ),
    ).sort();

    const cyclePath: string[] = [];
    if (blockIds.length > 0) {
      const startBlock = blockIds[0];
      const visited = new Set<string>([startBlock]);
      const pathStack = [startBlock];
      const findCycle = (curr: string): boolean => {
        for (const nxt of blockAdj.get(curr) ?? []) {
          if (nxt === startBlock && pathStack.length >= 1) {
            cyclePath.push(...pathStack, startBlock);
            return true;
          }
          if (!visited.has(nxt)) {
            visited.add(nxt);
            pathStack.push(nxt);
            if (findCycle(nxt)) return true;
            pathStack.pop();
          }
        }
        return false;
      };
      if (!findCycle(startBlock)) {
        cyclePath.push(...blockIds, blockIds[0]);
      }
    }

    let hasIsr = false;
    let hasNonlinear = false;
    let allScalarLinear = blockIds.length > 0;

    for (const bid of blockIds) {
      const comp = componentMap.get(bid);
      if (!comp) {
        allScalarLinear = false;
        continue;
      }
      const desc = getComponentTypeDescriptor(comp.type);
      const t = comp.type.toLowerCase();
      if (desc?.isIsr || t === 'isr') hasIsr = true;
      if (desc?.isNonlinear || t === 'saturation' || t === 'comparator' || t === 'switch' || t === 'diode') {
        hasNonlinear = true;
      }
      if (!['gain', 'sum'].includes(t)) {
        allScalarLinear = false;
      }
    }

    let singular = false;
    let determinant: number | undefined;
    let solution: Record<string, number> | undefined;

    if (allScalarLinear && !hasIsr && !hasNonlinear) {
      const n = blockIds.length;
      const idxMap = new Map<string, number>();
      blockIds.forEach((id, i) => idxMap.set(id, i));
      const iMinusF: number[][] = Array.from({ length: n }, (_, r) =>
        Array.from({ length: n }, (__, c) => (r === c ? 1 : 0)),
      );
      const rhs: number[] = Array.from({ length: n }, (_, i) => {
        const comp = componentMap.get(blockIds[i]);
        const bias = typeof comp?.bias === 'number' ? comp.bias : 0;
        const rVal = typeof comp?.r === 'number' ? comp.r : bias;
        return rVal;
      });

      for (const w of validWires) {
        if (!sccSet.has(w.fromVertex) || !sccSet.has(w.toVertex)) continue;
        const r = idxMap.get(w.toOwner);
        const c = idxMap.get(w.fromOwner);
        if (r === undefined || c === undefined) continue;
        const targetComp = componentMap.get(w.toOwner);
        const gain =
          targetComp && targetComp.type.toLowerCase() === 'gain'
            ? typeof targetComp.gain === 'number'
              ? targetComp.gain
              : 1
            : 1;
        // For Sum blocks, allow per-port weight map e.g. weights: { in2: 0.5 } or signs: [1, -1]
        let weight = gain;
        if (targetComp && targetComp.type.toLowerCase() === 'sum') {
          const weights = targetComp.weights as Record<string, number> | undefined;
          if (weights && typeof weights[w.toPortId] === 'number') {
            weight = weights[w.toPortId];
          } else if (Array.isArray(targetComp.signs)) {
            const portIdx = w.toPortId === 'in2' ? 1 : 0;
            const sign = targetComp.signs[portIdx];
            if (typeof sign === 'number') weight = sign;
          }
        }
        iMinusF[r][c] -= weight;
      }

      determinant = computeDeterminant(iMinusF);
      if (Math.abs(determinant) < 1e-12) {
        singular = true;
      } else {
        const solved = solveLinearSystem(iMinusF, rhs);
        if (solved) {
          solution = {};
          blockIds.forEach((id, i) => {
            solution![id] = solved[i];
          });
        }
      }
    }

    const loopId = `loop_${algebraicLoops.length + 1}`;
    algebraicLoops.push({
      id: loopId,
      nodes: blockIds,
      cyclePath,
      edgeIds,
      hasIsr,
      hasNonlinear,
      singular,
      determinant,
      solution,
    });

    for (const bid of blockIds) loopNodeSet.add(bid);
    for (const eid of edgeIds) loopEdgeSet.add(eid);

    const cycleStr = cyclePath.join(' -> ');
    if (hasIsr) {
      for (const bid of blockIds) errorNodeSet.add(bid);
      for (const eid of edgeIds) errorConnectionSet.add(eid);
      diagnostics.push({
        severity: 'error',
        code: 'control.algebraic_isr',
        pointer: '/connections',
        message: `Algebraic loop involves an ISR block (disallowed side-effect callback): ${cycleStr}`,
        componentIds: blockIds,
        connectionIds: edgeIds,
        cyclePath,
        suggestion: 'Insert a UnitDelay or ZOH/Hold block to break the instantaneous feedback cycle.',
      });
    } else if (singular) {
      for (const bid of blockIds) errorNodeSet.add(bid);
      for (const eid of edgeIds) errorConnectionSet.add(eid);
      diagnostics.push({
        severity: 'error',
        code: 'control.algebraic_singular',
        pointer: '/connections',
        message: `Singular linear algebraic loop (|det(I - F)| < 1e-12): ${cycleStr}`,
        componentIds: blockIds,
        connectionIds: edgeIds,
        cyclePath,
        suggestion: 'Adjust loop gain or break the algebraic cycle with a UnitDelay.',
      });
    } else if (hasNonlinear) {
      for (const bid of blockIds) errorNodeSet.add(bid);
      for (const eid of edgeIds) errorConnectionSet.add(eid);
      diagnostics.push({
        severity: 'error',
        code: 'control.algebraic_nonlinear',
        pointer: '/connections',
        message: `Nonlinear algebraic loop detected without UnitDelay: ${cycleStr}`,
        componentIds: blockIds,
        connectionIds: edgeIds,
        cyclePath,
        suggestion: 'Insert a UnitDelay block inside the feedback path.',
      });
    } else {
      diagnostics.push({
        severity: 'warning',
        code: 'control.algebraic_loop',
        pointer: '/connections',
        message: `Instantaneous algebraic loop detected: ${cycleStr}. Insert UnitDelay if unintended.`,
        componentIds: blockIds,
        connectionIds: edgeIds,
        cyclePath,
        suggestion: 'Insert a UnitDelay to break the instantaneous loop or keep as solvable linear loop.',
      });
    }
  }

  return {
    valid: diagnostics.every((d) => d.severity !== 'error'),
    diagnostics,
    clockBadges,
    nodeClockBadges,
    algebraicLoops,
    loopNodeIds: Array.from(loopNodeSet),
    loopEdgeIds: Array.from(loopEdgeSet),
    errorNodeIds: Array.from(errorNodeSet),
    errorConnectionIds: Array.from(errorConnectionSet),
  };
}
