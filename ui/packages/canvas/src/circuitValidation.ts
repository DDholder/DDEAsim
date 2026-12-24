import {
  isControlledSourceComponent,
  isGroundComponent,
  isIdealVoltageSourceType,
  isMeasurementProbeComponent,
  resolveComponentPorts,
  resolveInstancePorts,
} from './library.js';
import { getConnectionId } from './model.js';
import type {
  CanvasDiagnostic,
  CircuitValidationResult,
  ComponentDecl,
  ConnectionEndpoint,
  ElectricalNet,
  ElectricalTerminalRef,
  PortDecl,
  SchematicDocument,
} from './types.js';

class DisjointSet {
  private parent = new Map<string, string>();

  public add(item: string): void {
    if (!this.parent.has(item)) {
      this.parent.set(item, item);
    }
  }

  public find(item: string): string {
    this.add(item);
    let curr = item;
    while (this.parent.get(curr) !== curr) {
      curr = this.parent.get(curr)!;
    }
    let walk = item;
    while (walk !== curr) {
      const next = this.parent.get(walk)!;
      this.parent.set(walk, curr);
      walk = next;
    }
    return curr;
  }

  public union(a: string, b: string): string {
    const ra = this.find(a);
    const rb = this.find(b);
    if (ra === rb) return ra;
    // Prefer keeping "node:0" as canonical representative if present
    if (rb === 'node:0') {
      this.parent.set(ra, rb);
      return rb;
    }
    this.parent.set(rb, ra);
    return ra;
  }
}

function lookupEndpointPort(
  ep: ConnectionEndpoint,
  componentPortsMap: Map<string, Map<string, PortDecl>>,
  instancePortsMap: Map<string, Map<string, PortDecl>>,
  projectPortsMap: Map<string, PortDecl>,
): PortDecl | undefined {
  const ownerId = ep.componentId ? ep.componentId : ep.instanceId;
  if (ownerId === 'self') {
    return projectPortsMap.get(ep.portId);
  }
  return componentPortsMap.get(ownerId)?.get(ep.portId) ?? instancePortsMap.get(ownerId)?.get(ep.portId);
}

function endpointTerminalKey(ep: ConnectionEndpoint): string {
  const ownerId = ep.componentId ? ep.componentId : ep.instanceId;
  return `term:${ownerId}.${ep.portId}`;
}

export function validateCircuitDomain(doc: SchematicDocument): CircuitValidationResult {
  const diagnostics: CanvasDiagnostic[] = [];
  const errorComponentSet = new Set<string>();
  const errorConnectionSet = new Set<string>();
  const voltageLoopNetSet = new Set<string>();

  const defaultClockId = doc.clocks && doc.clocks.length > 0 ? doc.clocks[0].clockId : 'sample';

  const projectPortsMap = new Map<string, PortDecl>();
  for (const p of doc.ports ?? []) {
    projectPortsMap.set(p.portId, p);
  }

  const componentMap = new Map<string, ComponentDecl>();
  const componentPortsMap = new Map<string, Map<string, PortDecl>>();
  for (const comp of doc.components ?? []) {
    componentMap.set(comp.id, comp);
    const pMap = new Map<string, PortDecl>();
    for (const rp of resolveComponentPorts(comp, defaultClockId)) {
      pMap.set(rp.port.portId, rp.port);
    }
    componentPortsMap.set(comp.id, pMap);
  }

  const instancePortsMap = new Map<string, Map<string, PortDecl>>();
  for (const inst of doc.instances ?? []) {
    const pMap = new Map<string, PortDecl>();
    for (const rp of resolveInstancePorts(inst)) {
      pMap.set(rp.port.portId, rp.port);
    }
    instancePortsMap.set(inst.instanceId, pMap);
  }

  const uf = new DisjointSet();
  const terminals: ElectricalTerminalRef[] = [];
  const nodeNameSet = new Set<string>();
  let hasGroundNode = false;

  // 1. Register all physical terminals on components and bind implicit node names (e.g. p: "in", n: "0")
  for (const comp of doc.components ?? []) {
    const pMap = componentPortsMap.get(comp.id)!;
    for (const [pinId, port] of pMap.entries()) {
      if (port.kind !== 'physical') continue;
      const termKey = `term:${comp.id}.${pinId}`;
      uf.add(termKey);

      const isGndPin = isGroundComponent(comp) && (pinId === 'gnd' || pinId === '0');
      const isProbePin = isMeasurementProbeComponent(comp);
      terminals.push({
        nodeId: termKey,
        componentId: comp.id,
        pinId,
        isGroundPin: isGndPin,
        isProbePin,
      });

      const explicitNode = comp[pinId];
      if (typeof explicitNode === 'string' && explicitNode.trim().length > 0) {
        const nodeName = explicitNode.trim();
        const nodeKey = `node:${nodeName}`;
        uf.add(nodeKey);
        uf.union(termKey, nodeKey);
        nodeNameSet.add(nodeName);
        if (nodeName === '0') {
          hasGroundNode = true;
        }
      } else if (isGndPin) {
        const nodeKey = 'node:0';
        uf.add(nodeKey);
        uf.union(termKey, nodeKey);
        nodeNameSet.add('0');
        hasGroundNode = true;
      }
    }

    // Check cross-domain power-interface components
    if (isControlledSourceComponent(comp)) {
      const ctrlPort = pMap.get('ctrl');
      const hasPhysical = pMap.has('p') && pMap.has('n');
      if (!ctrlPort || ctrlPort.kind !== 'signal' || !hasPhysical) {
        errorComponentSet.add(comp.id);
        diagnostics.push({
          severity: 'error',
          code: 'circuit.controlled_source',
          pointer: `/components/${comp.id}`,
          message: `ControlledSource "${comp.id}" must bridge a signal input ("ctrl") to physical ("p", "n") terminals.`,
          componentIds: [comp.id],
        });
      }
    }
    if (isMeasurementProbeComponent(comp)) {
      const outPort = pMap.get('out');
      const hasPhysical = pMap.has('p');
      if (!outPort || outPort.kind !== 'signal' || !hasPhysical) {
        errorComponentSet.add(comp.id);
        diagnostics.push({
          severity: 'error',
          code: 'circuit.measurement_probe',
          pointer: `/components/${comp.id}`,
          message: `MeasurementProbe "${comp.id}" must sense physical terminal(s) and output a signal port ("out").`,
          componentIds: [comp.id],
        });
      }
    }
  }

  // Register physical project ports & instance physical ports
  for (const p of doc.ports ?? []) {
    if (p.kind !== 'physical') continue;
    const termKey = `term:self.${p.portId}`;
    uf.add(termKey);
    terminals.push({
      nodeId: termKey,
      componentId: 'self',
      pinId: p.portId,
    });
  }
  for (const inst of doc.instances ?? []) {
    for (const p of inst.ports ?? []) {
      if (p.kind !== 'physical') continue;
      const termKey = `term:${inst.instanceId}.${p.portId}`;
      uf.add(termKey);
      terminals.push({
        nodeId: termKey,
        componentId: inst.instanceId,
        pinId: p.portId,
      });
    }
  }

  // 2. Process connections: enforce physical <-> signal/trigger isolation & merge physical nets
  const physicalConnectionIds: { connId: string; fromKey: string; toKey: string }[] = [];
  const signalDrivenInputs = new Set<string>();

  const connections = doc.connections ?? [];
  connections.forEach((conn, index) => {
    const connId = getConnectionId(conn, index);
    const pointer = `/connections/${index}`;
    const fromPort = lookupEndpointPort(
      conn.from,
      componentPortsMap,
      instancePortsMap,
      projectPortsMap,
    );
    const toPort = lookupEndpointPort(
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
        message: `Unknown source port "${conn.from.instanceId}.${conn.from.portId}"`,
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
        message: `Unknown target port "${conn.to.instanceId}.${conn.to.portId}"`,
        connectionIds: [connId],
      });
      return;
    }

    // Cross-domain power interface enforcement (A3b, AP10):
    // physical cannot connect directly to signal/trigger.
    if ((fromPort.kind === 'physical') !== (toPort.kind === 'physical')) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.kind',
        pointer: `${pointer}/to/portId`,
        message: `Cross-domain connection blocked: physical terminal cannot connect directly to ${fromPort.kind === 'physical' ? toPort.kind : fromPort.kind} port. Use ControlledSource (VCVS/VCCS) or MeasurementProbe.`,
        connectionIds: [connId],
        suggestion: 'Insert a ControlledSource (VCVS/VCCS) or MeasurementProbe at the circuit/control boundary.',
      });
      return;
    }

    if (fromPort.kind === 'physical' && toPort.kind === 'physical') {
      const fromKey = endpointTerminalKey(conn.from);
      const toKey = endpointTerminalKey(conn.to);
      uf.union(fromKey, toKey);
      if (conn.netName && conn.netName.trim().length > 0) {
        const netName = conn.netName.trim();
        const nodeKey = `node:${netName}`;
        uf.add(nodeKey);
        uf.union(fromKey, nodeKey);
        nodeNameSet.add(netName);
        if (netName === '0') {
          hasGroundNode = true;
        }
      }
      physicalConnectionIds.push({ connId, fromKey, toKey });
      return;
    }

    // Non-physical (signal/trigger) connections inside circuit (e.g. duty -> Switch.drive, ControlledSource.ctrl)
    const fromIsProjectInput = conn.from.instanceId === 'self' && !conn.from.componentId;
    const toIsProjectOutput = conn.to.instanceId === 'self' && !conn.to.componentId;
    const validFromDir = fromIsProjectInput
      ? fromPort.direction === 'input'
      : fromPort.direction === 'output';
    const validToDir = toIsProjectOutput
      ? toPort.direction === 'output'
      : toPort.direction === 'input';

    if (!validFromDir) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.direction',
        pointer: `${pointer}/from/portId`,
        message: `Source endpoint "${conn.from.instanceId}.${conn.from.portId}" cannot drive a directed connection.`,
        connectionIds: [connId],
      });
    }
    if (!validToDir) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.direction',
        pointer: `${pointer}/to/portId`,
        message: `Target endpoint "${conn.to.instanceId}.${conn.to.portId}" is not an input sink.`,
        connectionIds: [connId],
      });
    } else {
      const targetKey = endpointTerminalKey(conn.to);
      if (signalDrivenInputs.has(targetKey)) {
        errorConnectionSet.add(connId);
        diagnostics.push({
          severity: 'error',
          code: 'connection.drivers',
          pointer: `${pointer}/to/portId`,
          message: `Signal input "${conn.to.instanceId}.${conn.to.portId}" has multiple drivers.`,
          connectionIds: [connId],
        });
      } else {
        signalDrivenInputs.add(targetKey);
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
        message: `Port widths differ (${fromPort.width} vs ${toPort.width}).`,
        connectionIds: [connId],
      });
    }
  });

  // 3. Build merged ElectricalNet objects
  const rootToTerminals = new Map<string, ElectricalTerminalRef[]>();
  const rootToNodeNames = new Map<string, Set<string>>();
  const rootToConnections = new Map<string, string[]>();
  const terminalToNet: Record<string, string> = {};

  for (const t of terminals) {
    const root = uf.find(t.nodeId);
    const arr = rootToTerminals.get(root) ?? [];
    arr.push(t);
    rootToTerminals.set(root, arr);
  }
  for (const name of nodeNameSet) {
    const root = uf.find(`node:${name}`);
    const set = rootToNodeNames.get(root) ?? new Set<string>();
    set.add(name);
    rootToNodeNames.set(root, set);
  }
  for (const pc of physicalConnectionIds) {
    const root = uf.find(pc.fromKey);
    const arr = rootToConnections.get(root) ?? [];
    arr.push(pc.connId);
    rootToConnections.set(root, arr);
  }

  let autoNetCounter = 1;
  const nets: ElectricalNet[] = [];
  const rootToNetId = new Map<string, string>();
  const groundNetIds = new Set<string>();

  for (const [root, terms] of rootToTerminals.entries()) {
    const names = Array.from(rootToNodeNames.get(root) ?? []).sort();
    const isGround = names.includes('0') || terms.some((t) => t.isGroundPin);
    if (isGround) hasGroundNode = true;
    const netId = isGround
      ? '0'
      : names.length > 0
        ? names[0]
        : `net_${autoNetCounter++}`;
    rootToNetId.set(root, netId);
    if (isGround) groundNetIds.add(netId);

    for (const t of terms) {
      terminalToNet[`${t.componentId}.${t.pinId}`] = netId;
    }
    for (const n of names) {
      terminalToNet[n] = netId;
    }

    nets.push({
      netId,
      isGround,
      nodeNames: names,
      terminals: terms,
      connectionIds: rootToConnections.get(root) ?? [],
    });
  }

  // 4. Missing ground ("0") detection
  const hasElectricalComponents = terminals.length > 0;
  if (hasElectricalComponents && !hasGroundNode) {
    diagnostics.push({
      severity: 'error',
      code: 'circuit.missing_ground',
      pointer: '/components',
      message: 'Circuit has no ground reference ("0" node or Ground component).',
      suggestion: 'Connect a Ground component or bind a return terminal to node "0".',
    });
  }

  // 5. Floating terminal detection (degree-1 net excluding probes/grounds)
  for (const net of nets) {
    if (net.isGround) continue;
    if (net.terminals.length === 1) {
      const solo = net.terminals[0];
      // A single-terminal dangling pin on any circuit component is floating
      errorComponentSet.add(solo.componentId);
      diagnostics.push({
        severity: 'error',
        code: 'circuit.floating_terminal',
        pointer: `/components/${solo.componentId}`,
        message: `Floating terminal "${solo.componentId}.${solo.pinId}" on net "${net.netId}".`,
        componentIds: [solo.componentId],
        netId: net.netId,
      });
    }
  }

  // 6. Floating island detection (components without path to ground when ground exists)
  if (hasElectricalComponents && hasGroundNode) {
    const netAdj = new Map<string, Set<string>>();
    const compToNets = new Map<string, string[]>();
    for (const t of terminals) {
      const netId = terminalToNet[`${t.componentId}.${t.pinId}`];
      if (!netId) continue;
      const list = compToNets.get(t.componentId) ?? [];
      if (!list.includes(netId)) list.push(netId);
      compToNets.set(t.componentId, list);
    }
    for (const netIds of compToNets.values()) {
      for (const a of netIds) {
        if (!netAdj.has(a)) netAdj.set(a, new Set());
        for (const b of netIds) {
          if (a !== b) netAdj.get(a)!.add(b);
        }
      }
    }

    const reachableFromGround = new Set<string>(groundNetIds);
    const queue = Array.from(groundNetIds);
    while (queue.length > 0) {
      const curr = queue.shift()!;
      for (const nxt of netAdj.get(curr) ?? []) {
        if (!reachableFromGround.has(nxt)) {
          reachableFromGround.add(nxt);
          queue.push(nxt);
        }
      }
    }

    const floatingComps: string[] = [];
    for (const [compId, netIds] of compToNets.entries()) {
      if (netIds.length > 0 && netIds.every((nid) => !reachableFromGround.has(nid))) {
        floatingComps.push(compId);
        errorComponentSet.add(compId);
      }
    }
    if (floatingComps.length > 0) {
      diagnostics.push({
        severity: 'error',
        code: 'circuit.floating_island',
        pointer: '/components',
        message: `Floating electrical island has no DC/topological path to ground ("0"): ${floatingComps.join(', ')}.`,
        componentIds: floatingComps,
      });
    }
  }

  // 7. Shorted / parallel ideal voltage-source loop detection (`circuit.voltage_loop`)
  interface VEdge {
    compId: string;
    u: string;
    v: string;
  }
  const vEdges: VEdge[] = [];
  for (const comp of doc.components ?? []) {
    if (!isIdealVoltageSourceType(comp.type)) continue;
    const netP = terminalToNet[`${comp.id}.p`];
    const netN = terminalToNet[`${comp.id}.n`];
    if (!netP || !netN) continue;
    if (netP === netN) {
      errorComponentSet.add(comp.id);
      voltageLoopNetSet.add(netP);
      diagnostics.push({
        severity: 'error',
        code: 'circuit.voltage_loop',
        pointer: `/components/${comp.id}`,
        message: `Shorted ideal voltage source "${comp.id}" (both terminals on net "${netP}").`,
        componentIds: [comp.id],
        netId: netP,
      });
    } else {
      vEdges.push({ compId: comp.id, u: netP, v: netN });
    }
  }

  // Detect parallel or multi-source loops in ideal voltage-source multigraph
  if (vEdges.length >= 2) {
    const vAdj = new Map<string, { to: string; edgeIdx: number }[]>();
    vEdges.forEach((e, idx) => {
      if (!vAdj.has(e.u)) vAdj.set(e.u, []);
      if (!vAdj.has(e.v)) vAdj.set(e.v, []);
      vAdj.get(e.u)!.push({ to: e.v, edgeIdx: idx });
      vAdj.get(e.v)!.push({ to: e.u, edgeIdx: idx });
    });

    const visitedNodes = new Set<string>();
    const visitedEdges = new Set<number>();
    const reportedLoops = new Set<string>();

    const dfs = (
      node: string,
      parentEdgeIdx: number,
      nodeStack: string[],
      edgeStack: number[],
    ) => {
      visitedNodes.add(node);
      for (const next of vAdj.get(node) ?? []) {
        if (next.edgeIdx === parentEdgeIdx) continue;
        if (visitedEdges.has(next.edgeIdx)) continue;
        const pos = nodeStack.indexOf(next.to);
        if (pos >= 0) {
          const cycleEdges = [...edgeStack.slice(pos), next.edgeIdx];
          const compIds = cycleEdges.map((ei) => vEdges[ei].compId).sort();
          const sig = compIds.join('|');
          if (!reportedLoops.has(sig)) {
            reportedLoops.add(sig);
            const cycleNets = new Set<string>();
            for (const ei of cycleEdges) {
              cycleNets.add(vEdges[ei].u);
              cycleNets.add(vEdges[ei].v);
            }
            for (const cid of compIds) errorComponentSet.add(cid);
            for (const nid of cycleNets) voltageLoopNetSet.add(nid);
            diagnostics.push({
              severity: 'error',
              code: 'circuit.voltage_loop',
              pointer: '/components',
              message: `Ideal voltage-source loop detected across [${compIds.join(', ')}] on nets (${Array.from(cycleNets).join(', ')}).`,
              componentIds: compIds,
              cyclePath: compIds,
            });
          }
        } else if (!visitedNodes.has(next.to)) {
          visitedEdges.add(next.edgeIdx);
          nodeStack.push(next.to);
          edgeStack.push(next.edgeIdx);
          dfs(next.to, next.edgeIdx, nodeStack, edgeStack);
          nodeStack.pop();
          edgeStack.pop();
        }
      }
    };

    for (const node of vAdj.keys()) {
      if (!visitedNodes.has(node)) {
        dfs(node, -1, [node], []);
      }
    }
  }

  return {
    valid: diagnostics.every((d) => d.severity !== 'error'),
    nets,
    diagnostics,
    terminalToNet,
    voltageLoopNetIds: Array.from(voltageLoopNetSet),
    errorComponentIds: Array.from(errorComponentSet),
    errorConnectionIds: Array.from(errorConnectionSet),
  };
}
