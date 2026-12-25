import {
  isControlledSourceComponent,
  isGroundComponent,
  isIdealVoltageSourceType,
  isMeasurementProbeComponent,
  isResistanceInput,
  isNumericSource,
  resolveComponentPorts,
  resolveInstancePorts,
} from './library.js';
import { getConnectionId } from './model.js';
import { splitGraph } from './wireSegments.js';
import { classifyPort, isPowerSwitch, isPwmTerminal, portMismatch, wiringDirection } from './portRules.js';
import { buckStage, displayInstance, isBuckPwm, isBuckSample } from './buckView.js';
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
    for (const rp of resolveComponentPorts(comp, defaultClockId, doc.connections)) {
      pMap.set(rp.port.portId, rp.port);
    }
    componentPortsMap.set(comp.id, pMap);
  }

  const instancePortsMap = new Map<string, Map<string, PortDecl>>();
  for (const inst of doc.instances ?? []) {
    const pMap = new Map<string, PortDecl>();
    for (const rp of resolveInstancePorts(displayInstance(doc, inst))) {
      pMap.set(rp.port.portId, rp.port);
    }
    instancePortsMap.set(inst.instanceId, pMap);
  }

  const uf = new DisjointSet();
  const terminals: ElectricalTerminalRef[] = [];
  const nodeNameSet = new Set<string>();
  let hasGroundNode = false;

  // 未接入电路的本地 PWM（可能只接了示波器）不是悬空电源。任一电极并网后，
  // 两极都纳入普通电气校验，不能漏掉另一极悬空、短路或电压源回路。
  const wired = new Set<string>();
  const activePwm = new Set<string>();
  const splitPins = new Map<string, string>();
  const splitWires = new Set<string>();
  for (const graph of doc.view?.openNets ?? []) {
    for (const [pin, node] of splitGraph(graph).terminals) splitPins.set(pin, node);
    for (const edge of graph.segments) if (edge.wireId) splitWires.add(edge.wireId);
    diagnostics.push({ severity: 'error', code: 'circuit.floating_terminal', pointer: '/connections',
      message: `电气线已断开（${graph.netId}），可接入新元件或接回原线。` });
  }
  for (const { from, to } of doc.connections ?? []) {
    const pins = [from, to];
    if (!pins.every(ep => lookupEndpointPort(ep, componentPortsMap, instancePortsMap, projectPortsMap)?.kind === 'physical')) continue;
    for (const ep of pins) {
      wired.add(endpointTerminalKey(ep));
      const id = ep.componentId ?? ep.instanceId;
      if (isPwmTerminal(componentMap.get(id)?.type, ep.portId)) activePwm.add(id);
    }
  }

  // 1. Register all physical terminals on components and bind implicit node names (e.g. p: "in", n: "0")
  for (const comp of doc.components ?? []) {
    const pMap = componentPortsMap.get(comp.id)!;
    for (const [pinId, port] of pMap.entries()) {
      if (classifyPort(comp.type, port).role !== 'terminal') continue;
      const termKey = `term:${comp.id}.${pinId}`;
      if (isPwmTerminal(comp.type, pinId) && !activePwm.has(comp.id) && !comp.out && !comp.ref) continue;
      // 旧工程 drive 引用占空比输入，不是名为 duty 的电气节点。展开后只认实际电气连线。
      const implicitPwm = pinId === 'drive' && isPowerSwitch(comp.type) && typeof comp.drive === 'string' &&
        projectPortsMap.get(comp.drive)?.kind === 'signal';
      if (implicitPwm && !wired.has(termKey)) continue;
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

      const explicitNode = splitPins.get(termKey) ?? (implicitPwm ? undefined : comp[pinId]);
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
          message: `受控源 "${comp.id}" 必须将信号输入 ("ctrl") 桥接到物理端子 ("p", "n")。`,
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
          message: `测量探针 "${comp.id}" 必须采样物理端子并输出信号端口 ("out")。`,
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
  const buck = isBuckPwm(componentMap.get('BuckPWM')) ? buckStage(doc, true) : undefined;
  connections.forEach((conn, index) => {
    // 仪表只读旁路，既不并网也不计为信号驱动；保留其它边的原始下标。
    if (componentMap.get(conn.to.componentId ?? conn.to.instanceId)?.type === 'Scope') return;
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
        message: `未知源端口 "${conn.from.instanceId}.${conn.from.portId}"`,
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
        message: `未知目标端口 "${conn.to.instanceId}.${conn.to.portId}"`,
        connectionIds: [connId],
      });
      return;
    }

    if (buck && isBuckSample(conn, buck.load.id, buck.loadPort) && toPort.kind === 'signal' &&
        toPort.direction === 'output' && toPort.unit === 'V') return;

    const fromOwner = conn.from.componentId ?? conn.from.instanceId;
    const toOwner = conn.to.componentId ?? conn.to.instanceId;
    const source = componentMap.get(fromOwner), target = componentMap.get(toOwner);
    const fromClass = classifyPort(source?.type, fromPort), toClass = classifyPort(target?.type, toPort);
    const mismatch = portMismatch(doc.kind, fromClass, toClass);
    if (mismatch) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: isResistanceInput(target?.type, conn.to.portId) && (source?.type === 'PWM' || fromPort.kind !== 'physical')
          ? 'circuit.resistance_source' : 'connection.kind',
        pointer: `${pointer}/to/portId`,
        message: mismatch,
        connectionIds: [connId],
      });
      return;
    }

    if (fromClass.role === 'terminal' && toClass.role === 'terminal') {
      if (splitWires.has(connId)) return;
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

    const validFromDir = wiringDirection(doc.kind, fromPort, fromOwner === 'self', instancePortsMap.has(toOwner)) === 'output';
    const validToDir = wiringDirection(doc.kind, toPort, toOwner === 'self', instancePortsMap.has(fromOwner)) === 'input';

    if (!validFromDir) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.direction',
        pointer: `${pointer}/from/portId`,
        message: `源端点 "${conn.from.instanceId}.${conn.from.portId}" 不能驱动有向连接。`,
        connectionIds: [connId],
      });
    }
    if (!validToDir) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.direction',
        pointer: `${pointer}/to/portId`,
        message: `目标端点 "${conn.to.instanceId}.${conn.to.portId}" 不是输入接收端。`,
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
          message: `信号输入 "${conn.to.instanceId}.${conn.to.portId}" 存在多个驱动源。`,
          connectionIds: [connId],
        });
      } else {
        signalDrivenInputs.add(targetKey);
      }
    }

    if (fromPort.dtype !== toPort.dtype) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.dtype',
        pointer: `${pointer}/to/portId`,
        message: `数据类型不匹配（${fromPort.dtype} 与 ${toPort.dtype}）。`,
        connectionIds: [connId],
      });
    }
    if (fromPort.width !== toPort.width) {
      errorConnectionSet.add(connId);
      diagnostics.push({
        severity: 'error',
        code: 'connection.width',
        pointer: `${pointer}/to/portId`,
        message: `端口位宽不匹配（${fromPort.width} 与 ${toPort.width}）。`,
        connectionIds: [connId],
      });
    }
  });

  // 原生模型以标识引用实验信号；展开后以导线为准，断线不能继续沿用旧标识。
  const signals = doc.experiment?.signals;
  const nativeSources = new Set(Array.isArray(signals) ? signals.filter(s => isNumericSource(s?.type)).map(s => s.id) : []);
  for (const part of componentMap.values()) {
    if (part.type !== 'VariableResistor' || signalDrivenInputs.has(`term:${part.id}.resistance`)) continue;
    const id = part.resistanceSource;
    if (id && !componentMap.has(id) && nativeSources.has(id)) continue;
    errorComponentSet.add(part.id);
    diagnostics.push({
      severity: 'error',
      code: 'circuit.missing_resistance_source',
      pointer: `/components/${part.id}`,
      message: `可变电阻「${part.id}」缺少电阻值信号，请将数值输出接至 Ω 输入。`,
      componentIds: [part.id],
    });
  }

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
      message: '电路缺少接地参考（节点 "0" 或 Ground 元件）。',
      suggestion: '请连接 Ground 接地元件或将参考端绑定到节点 "0"。',
    });
  }

  // 5. 只读探针不能使悬空的功率端子变成闭合支路。只有探针的网络仍需报告悬空。
  for (const net of nets) {
    if (net.isGround) continue;
    const conducting = net.terminals.filter(t => !t.isProbePin);
    if (conducting.length > 1) continue;
    for (const solo of conducting.length ? conducting : net.terminals) {
      errorComponentSet.add(solo.componentId);
      diagnostics.push({
        severity: 'error',
        code: 'circuit.floating_terminal',
        pointer: `/components/${solo.componentId}`,
        message: `网络 "${net.netId}" 上存在悬空端子 "${solo.componentId}.${solo.pinId}"。`,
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
      // 理想电压表两端不导通，负端接地不能给正端所在孤岛提供回路。
      if (t.isProbePin) continue;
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
        message: `以下悬空电气孤岛缺少通往地（"0"）的直流/拓扑路径：${floatingComps.join(', ')}。`,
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
    const netP = terminalToNet[`${comp.id}.${comp.type === 'PWM' ? 'out' : 'p'}`];
    const netN = terminalToNet[`${comp.id}.${comp.type === 'PWM' ? 'ref' : 'n'}`];
    if (!netP || !netN) continue;
    if (netP === netN) {
      errorComponentSet.add(comp.id);
      voltageLoopNetSet.add(netP);
      diagnostics.push({
        severity: 'error',
        code: 'circuit.voltage_loop',
        pointer: `/components/${comp.id}`,
        message: `理想电压源 "${comp.id}" 被短路（两端均在网络 "${netP}"）。`,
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
              message: `检测到理想电压源回路：[${compIds.join(', ')}]，涉及网络（${Array.from(cycleNets).join(', ')}）。`,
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
