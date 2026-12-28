import {
  isControlledSourceComponent,
  hasControlVoltage,
  isGroundComponent,
  isIdealVoltageSourceType,
  isMeasurementProbeComponent,
  isResistanceInput,
  isNumericSource,
  isWiringV2,
} from './library.js';
import { getConnectionId } from './model.js';
import { analyzeCircuitTopology } from './editorGraph.js';
import { classifyPort, portMismatch, wiringDirection } from './portRules.js';
import type {
  CanvasDiagnostic,
  CircuitValidationResult,
  ConnectionEndpoint,
  ElectricalNet,
  ElectricalTerminalRef,
  PortDecl,
  SchematicDocument,
} from './types.js';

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
  const v2 = isWiringV2(doc);
  const diagnostics: CanvasDiagnostic[] = [];
  const errorComponentSet = new Set<string>();
  const errorConnectionSet = new Set<string>();
  const voltageLoopNetSet = new Set<string>();

  // 一次解析同时为网表、诊断和画布提供端子归属，避免独立并网造成断口和投影分歧。
  const topology = analyzeCircuitTopology(doc);
  const componentMap = new Map(doc.components?.map(c => [c.id, c]));
  const projectPortsMap = new Map<string, PortDecl>();
  const componentPortsMap = new Map<string, Map<string, PortDecl>>();
  const instancePortsMap = new Map<string, Map<string, PortDecl>>();
  for (const c of doc.components ?? []) componentPortsMap.set(c.id, new Map());
  for (const i of doc.instances ?? []) instancePortsMap.set(i.instanceId, new Map());
  for (const { ownerKind, ownerId, port } of topology.ports) {
    if (ownerKind === 'projectPort') projectPortsMap.set(port.portId, port);
    else (ownerKind === 'component' ? componentPortsMap : instancePortsMap).get(ownerId)!.set(port.portId, port);
  }
  for (const d of topology.diagnostics) {
    // 已有方向和端口诊断在下方保留精确路径与原 code。
    if (d.pointer.startsWith('/view/') || d.pointer === '/ports' || d.pointer.endsWith('/id')) diagnostics.push(d);
  }
  const openNets = doc.view?.openNets;
  for (const graph of Array.isArray(openNets) ? openNets : []) {
    if (!graph?.netId) continue;
    diagnostics.push({ severity: 'error', code: 'circuit.floating_terminal', pointer: '/connections',
      message: `电气线已断开（${graph.netId}），可接入新元件或接回原线。` });
  }
  for (const comp of doc.components ?? []) {
    const pMap = componentPortsMap.get(comp.id)!;
    // Check cross-domain power-interface components
    if ((comp.type === 'CCVS' || comp.type === 'CCCS') && comp.controlMode !== 'wired') {
      const control = typeof comp.controlBranch === 'string' && componentMap.get(comp.controlBranch);
      if (!control || control === comp || ['Ground', 'Mutual', 'Scope', 'MeasurementProbe'].includes(control.type)) {
        errorComponentSet.add(comp.id);
        diagnostics.push({ severity: 'error', code: 'circuit.controlled_source',
          pointer: `/components/${comp.id}/controlBranch`, componentIds: [comp.id],
          message: `电流控制源 ${comp.id} 缺少有效的控制支路，请在属性中选择。` });
      }
    } else if (isControlledSourceComponent(comp) && !hasControlVoltage(comp)) {
      const ctrlPort = pMap.get('in') ?? pMap.get('ctrl');
      const hasPhysical = pMap.has('p') && pMap.has('n');
      if (!ctrlPort || ctrlPort.kind !== 'signal' || !hasPhysical) {
        errorComponentSet.add(comp.id);
        diagnostics.push({
          severity: 'error',
          code: 'circuit.controlled_source',
          pointer: `/components/${comp.id}`,
          message: `受控源 "${comp.id}" 需要信号输入和正负电气端子。`,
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

  const signalDrivenInputs = new Set<string>();

  const connections = doc.connections ?? [];
  connections.forEach((conn, index) => {
    // 仪表只读旁路，既不并网也不计为信号驱动；保留其它边的原始下标。
    if (!v2 && componentMap.get(conn.to.componentId ?? conn.to.instanceId)?.type === 'Scope') return;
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

    const fromOwner = conn.from.componentId ?? conn.from.instanceId;
    const toOwner = conn.to.componentId ?? conn.to.instanceId;
    const source = componentMap.get(fromOwner), target = componentMap.get(toOwner);
    const fromClass = classifyPort(source?.type, fromPort), toClass = classifyPort(target?.type, toPort);
    const mismatch = toClass.role === 'measurement' && fromClass.role === 'signal'
      ? undefined : portMismatch(doc.kind, fromClass, toClass);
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

    if (fromClass.role === 'terminal' && toClass.role === 'terminal') return;

    const validFromDir = wiringDirection(doc.kind, fromPort, fromOwner === 'self', !v2 && instancePortsMap.has(toOwner)) === 'output';
    const validToDir = wiringDirection(doc.kind, toPort, toOwner === 'self', !v2 && instancePortsMap.has(fromOwner)) === 'input';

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
    if (!v2 && id && !componentMap.has(id) && nativeSources.has(id)) continue;
    errorComponentSet.add(part.id);
    diagnostics.push({
      severity: 'error',
      code: 'circuit.missing_resistance_source',
      pointer: `/components/${part.id}`,
      message: `可变电阻「${part.id}」缺少电阻值信号，请将数值输出接至 Ω 输入。`,
      componentIds: [part.id],
    });
  }

  // 电气成员由编辑图唯一确定。仅在导出场景时恢复旧工程的遍历顺序和无 ID 边的显示键。
  const terminalToNet: Record<string, string> = Object.create(null);
  const terminals: ElectricalTerminalRef[] = [];
  const nets: ElectricalNet[] = [];
  const groundNetIds = new Set<string>();
  const byKey = new Map<string, ElectricalNet>();
  for (const group of topology.nets) {
    const net: ElectricalNet = {
      netId: '', isGround: group.isGround, nodeNames: group.nodeNames, terminals: [], connectionIds: [],
    };
    for (const t of group.terminals) byKey.set(t.key, net);
  }
  let auto = 1;
  const reserved = new Set(topology.nets.flatMap(n => n.nodeNames));
  for (const kind of ['component', 'projectPort', 'instance'] as const) {
    for (const t of topology.terminals) {
      if (t.ownerKind !== kind) continue;
      const net = byKey.get(t.key);
      if (!net) continue;
      if (!net.netId) {
        net.netId = net.isGround ? '0' : net.nodeNames[0];
        if (!net.netId) {
          while (reserved.has(`net_${auto}`)) auto++;
          net.netId = `net_${auto++}`;
        }
        if (net.isGround) groundNetIds.add(net.netId);
        nets.push(net);
      }
      const comp = kind === 'component' && componentMap.get(t.ownerId);
      const key = `${t.ownerId}.${t.portId}`;
      const terminal: ElectricalTerminalRef = {
        nodeId: `term:${key}`, componentId: t.ownerId, pinId: t.portId,
        ...(comp && {
          isGroundPin: isGroundComponent(comp) && (t.portId === 'gnd' || t.portId === '0'),
          isProbePin: isMeasurementProbeComponent(comp),
        }),
      };
      net.terminals.push(terminal);
      terminals.push(terminal);
    }
  }
  for (const net of nets) {
    for (const t of net.terminals) terminalToNet[`${t.componentId}.${t.pinId}`] = net.netId;
    for (const name of net.nodeNames) terminalToNet[name] = net.netId;
  }
  for (const e of topology.edges) {
    byKey.get(e.from.key)?.connectionIds.push(getConnectionId(connections[e.index], e.index));
  }
  const hasGroundNode = groundNetIds.size > 0;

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
      if (t.isProbePin || t.pinId === 'controlP' || t.pinId === 'controlN' || (v2 && t.pinId === 'drive')) continue;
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
    // 工程电源的正内阻打破了理想电压源回路，零内阻仍按理想电源检查。
    if (comp.type === 'Voltage' && comp.modelLevel === 'engineering' &&
        Number.isFinite(comp.internalResistance) && (comp.internalResistance ?? 0) > 0) continue;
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
        message: comp.type === 'Ammeter' ? `电流表 ${comp.id} 两端接入了同一节点，请断开导线后串联接入。`
          : `理想电压源 "${comp.id}" 被短路（两端均在网络 "${netP}"）。`,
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
