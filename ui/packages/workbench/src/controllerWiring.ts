import {
  buckStage, createDefaultView, getConnectionId, isPowerSwitch, legacyControllerInterface,
  type LegacyControllerInterface, type ComponentDecl, type ConnectionDecl,
  type ConnectionEndpoint, type SchematicDocument,
} from '@ddea/canvas';
import { defaultGateVoltage, endpointId, isSignalSource } from './signals.js';
import { nodeAt, voltagePair, type VoltagePair } from './voltageProbe.js';

export { legacyControllerId as controllerId } from '@ddea/canvas';

const pin = (instanceId: string, portId: string) => ({ instanceId, portId });
const at = (p: ConnectionEndpoint, id: string, port: string) => endpointId(p) === id && p.portId === port;

function boundary(w: ConnectionDecl, ctrl: LegacyControllerInterface) {
  return at(w.from, 'self', ctrl.feedback) && at(w.to, ctrl.id, ctrl.input) ||
    at(w.from, ctrl.id, ctrl.output) && at(w.to, 'self', ctrl.command);
}

export function controllerPwmId(doc: SchematicDocument): string | undefined {
  const ctrl = legacyControllerInterface(doc);
  if (!ctrl) return;
  const links = doc.view?.voltageLinks;
  const wire = Array.isArray(links) && links.find(w => w?.from && w.to && w.from.portId === 'out' &&
    w.to.portId === 'drive' && doc.components?.some(c => c.id === endpointId(w.to) && c.drive === ctrl.command));
  if (wire) return endpointId(wire.from);
  const inputs = doc.view?.instruments?.connections ?? doc.connections;
  const input = Array.isArray(inputs) && inputs.find(w => w?.from && w.to && at(w.from, ctrl.id, ctrl.output) &&
    ['in', 'duty'].includes(w.to.portId) && endpointId(w.to) !== 'self');
  if (input) return endpointId(input.to);
}

export function controllerFrequencyIssue(hz: number): string | undefined {
  const ticks = 10_000_000 / hz;
  const integer = Math.round(ticks);
  if (!Number.isFinite(ticks) || integer < 20 || integer > 1000 || Math.abs(integer - ticks) > 1e-8) {
    return '同步 PWM 频率须在 10 至 500 kHz 之间，且周期须为 100 ns 的整数倍。';
  }
}

function terminal(doc: SchematicDocument, node: string) {
  for (const part of doc.components ?? []) {
    for (const key of ['p', 'n', 'gnd', 'controlP', 'controlN']) {
      if (nodeAt(part, key) === node) return pin(part.id, key);
    }
  }
}

function legacyDrawing(doc: SchematicDocument) {
  const view = createDefaultView(doc.view);
  const old = view.buckDrive;
  const positions = view.components;
  const parts = Array.isArray(view.instruments?.components) ? view.instruments.components.filter(c => c?.id && c.type) : [];
  const wires = Array.isArray(view.instruments?.connections) ? view.instruments.connections.filter(w => w?.from && w.to) : [];
  const links = view.voltageLinks?.filter(w => w?.from && w.to) ?? [];
  const reserved = new Set(['self', ...(doc.instances ?? []).map(i => i.instanceId),
    ...(Array.isArray(doc.experiment?.drives) ? doc.experiment.drives.map(d => d.id) : []), ...(doc.components ?? []).map(c => c.id), ...parts.map(c => c.id),
    ...Object.keys(positions), ...(Array.isArray(doc.experiment?.signals) ? doc.experiment.signals.map(s => s.id) : [])]);
  const next = (prefix: string) => {
    let index = 1;
    while (reserved.has(`${prefix}_${index}`)) index++;
    const id = `${prefix}_${index}`;
    reserved.add(id);
    return id;
  };
  const occupied = new Set([...wires, ...links, ...(doc.connections ?? [])].map(getConnectionId));
  const migratedWires = new Map<string, string>();
  const add = (list: ConnectionDecl[], from: ConnectionEndpoint, to: ConnectionEndpoint, oldId?: string) => {
    let id = `wire:${endpointId(from)}.${from.portId}:${endpointId(to)}.${to.portId}`;
    while (occupied.has(id)) id += '_';
    occupied.add(id);
    if (oldId && !migratedWires.has(oldId)) migratedWires.set(oldId, id);
    if (oldId && view.wires[oldId]) {
      view.wires[id] = view.wires[oldId];
      delete view.wires[oldId];
    }
    list.push({ id, from, to });
  };
  const experiment = doc.experiment!;
  const stage = buckStage(doc, true);
  if (stage) {
    const { supply, gate, coil, diode, cap, load, ground } = stage;
    positions[supply.id] ??= { x: 80, y: 180 };
    positions[gate.id] ??= { x: 200, y: 100 };
    positions[diode.id] ??= { x: 320, y: 180, rotation: 270 };
    positions[coil.id] ??= { x: 420, y: 100 };
    positions[cap.id] ??= { x: 520, y: 180 };
    positions[load.id] ??= { x: 660, y: 180, rotation: stage.loadPort === 'p' ? 90 : 270 };
    if (ground) positions[ground.id] ??= { x: 320, y: 300 };
  }
  const probe = (feedback: string, pair?: VoltagePair) => {
    const meter = next('MeasurementProbe');
    parts.push({ id: meter, type: 'MeasurementProbe' });
    positions[meter] = { x: view.ports[feedback]?.x ?? 850, y: view.ports[feedback]?.y ?? 380, rotation: 180 };
    for (const side of ['p', 'n'] as const) {
      const node = pair?.[side];
      if (!node || (old?.sample === false && side === 'p')) continue;
      const from = stage?.load.p === node ? pin(stage.load.id, 'p') :
        stage?.load.n === node ? pin(stage.load.id, 'n') : terminal(doc, node);
      if (from) add(wires, from, pin(meter, side), side === 'p' ? 'buck:sample' : undefined);
    }
    return meter;
  };
  return { view, old, positions, parts, wires, links, next, add, probe, experiment, stage, migratedWires };
}

/** G1 独立开环按半周期比较计数，奇数个时钟的载波要保留实际高电平时长。 */
export function importOpenLoop(doc: SchematicDocument): SchematicDocument {
  const { view, positions, parts, wires, links, next, add, probe, experiment, stage } = legacyDrawing(doc);
  const frequency = Number(experiment.switchFrequency);
  const ticks = Math.round(10_000_000 / frequency);
  const duty = Math.round(ticks / 2) / ticks;
  const pwm = next('PWM'), source = next('Constant');
  parts.push({ id: source, type: 'Constant', value: duty },
    { id: pwm, type: 'PWM', switchFrequency: frequency, gateVoltage: experiment.gateVoltage ?? defaultGateVoltage });
  positions[source] = { x: 80, y: 460 };
  positions[pwm] = { x: 220, y: 380, rotation: 270 };
  add(wires, pin(source, 'out'), pin(pwm, 'in'));
  const components = doc.components?.map(c => {
    if (!isPowerSwitch(c.type) || c.drive !== 'duty') return c;
    add(links, pin(pwm, 'out'), pin(c.id, 'drive'));
    add(links, pin(pwm, 'ref'), pin(c.id, 'n'));
    return { ...c, drive: pwm };
  });
  const meter = wires.some(w => at(w.from, 'self', 'vout')) &&
    probe('vout', { p: stage?.coil.n ?? 'out', n: '0' });
  view.instruments = { components: parts, connections: wires.map(w => {
    if (meter && at(w.from, 'self', 'vout')) return { ...w, from: pin(meter, 'out') };
    if (at(w.from, 'self', 'duty')) return { ...w, from: pin(source, 'out') };
    return w;
  }) };
  view.voltageLinks = links;
  delete view.ports.duty;
  delete view.ports.vout;
  delete view.buckDrive;
  const ports = doc.ports.filter(p => !['duty', 'vout'].includes(p.portId));
  const model: typeof experiment = { ...experiment, workload: { kind: 'circuit-l1' },
    drives: [...(Array.isArray(experiment.drives) ? experiment.drives : []),
      { id: pwm, frequency, duty, phase: 0, deadTime: 0, inverted: false }] };
  delete model.switchFrequency;
  delete model.fixedDuty;
  delete model.dutySource;
  return { ...doc, components, view, ports, experiment: model };
}

/** 仅在首次打开旧工程时把隐含的驱动和取样转换成标准元件。其后的删除和断线以用户接线为准。 */
export function importController(doc: SchematicDocument): SchematicDocument {
  const ctrl = legacyControllerInterface(doc);
  if (!ctrl || doc.view?.controllerWiring) return doc;
  const controller = ctrl.id;
  const { view, old, positions, parts, wires, links, next, add, probe, experiment, stage, migratedWires } = legacyDrawing(doc);
  view.instances[controller] ??= { x: 480, y: 380, rotation: 180 };
  const meter = probe(ctrl.feedback, (experiment.feedback as VoltagePair | undefined) ??
    (stage?.coil.n ? { p: stage.coil.n, n: '0' } : undefined));
  const source = doc.connections?.findIndex(w => at(w.to, controller, ctrl.input)) ?? -1;
  if (old?.feedback !== false) add(wires, pin(meter, 'out'), pin(controller, ctrl.input),
    source < 0 ? undefined : getConnectionId(doc.connections![source], source));

  const existing = parts.find(p => p.id === old?.pwm && p.type === 'PWM');
  const pwm = existing?.id ?? next('PWM');
  const driver: ComponentDecl = { ...existing, id: pwm, type: 'PWM', switchFrequency: experiment.switchFrequency,
    gateVoltage: experiment.gateVoltage ?? defaultGateVoltage };
  if (existing) parts[parts.indexOf(existing)] = driver;
  else parts.push(driver);
  positions[pwm] ??= positions.BuckPWM ? { ...positions.BuckPWM, rotation: ((positions.BuckPWM.rotation ?? 0) + 270) % 360 }
    : { x: 220, y: 380, rotation: 270 };
  const dynamic = experiment.dutySource as ComponentDecl | undefined;
  const constant = experiment.fixedDuty;
  const external = dynamic && isSignalSource(dynamic.type) ? dynamic : typeof constant === 'number' ?
    { type: 'Constant', value: constant, id: parts.find(c => c.type === 'Constant' && c.id === old?.source)?.id ?? next('Constant') } : undefined;
  if (external) {
    const index = parts.findIndex(c => c.id === external.id);
    if (index >= 0) parts[index] = external;
    else parts.push(external);
    positions[external.id] ??= { x: 80, y: 460 };
    add(wires, pin(external.id, 'out'), pin(pwm, 'in'), 'buck:input');
  } else if (old?.source !== null && (old?.command !== false || old.source === controller)) {
    add(wires, pin(controller, ctrl.output), pin(pwm, 'in'), 'buck:input');
  }
  const gates = doc.components?.filter(c => isPowerSwitch(c.type) && c.drive === ctrl.command) ?? [];
  if (old?.gate !== false) for (const gate of gates) add(links, pin(pwm, 'out'), pin(gate.id, 'drive'), 'buck:gate');
  if (gates.length && old?.ref !== false && !links.some(w => w.id === 'buck:ref')) {
    add(links, pin(pwm, 'ref'), pin(gates[0].id, 'n'), 'buck:ref');
  }
  const remap = (ep: ConnectionEndpoint) => {
    if (at(ep, 'self', ctrl.feedback)) return pin(meter, 'out');
    if (at(ep, 'self', ctrl.command)) return pin(controller, ctrl.output);
    if (endpointId(ep) === 'BuckPWM') return pin(pwm, ep.portId);
    return ep;
  };
  const mapped = (w: ConnectionDecl) => ({ ...w, from: remap(w.from), to: remap(w.to) });
  view.instruments = { components: parts, connections: wires.map(mapped) };
  view.voltageLinks = links.map(mapped);
  // 断口草稿的分段键及 removed 是成对冻结的，只更新端子和显式导线引用。
  if (view.openNets) view.openNets = view.openNets.map(graph => {
    if (!Array.isArray(graph?.pins) || !Array.isArray(graph.segments)) return graph;
    return { ...graph,
      pins: graph.pins.map(p => p?.key?.startsWith('term:BuckPWM.') ?
        { ...p, key: 'term:' + pwm + p.key.slice('term:BuckPWM'.length) } : p),
      segments: graph.segments.map(s => s?.wireId && migratedWires.has(s.wireId) ?
        { ...s, wireId: migratedWires.get(s.wireId) } : s),
    };
  });
  view.controllerWiring = 1;
  delete positions.BuckPWM;
  delete view.buckDrive;
  return { ...doc, view };
}

/** 文件保留子工程接口，编辑图仅包含设备、控制器、表计及其实际接线。 */
export function projectDrive(doc: SchematicDocument): SchematicDocument {
  const ctrl = legacyControllerInterface(doc);
  if (!ctrl || !doc.view?.controllerWiring || !doc.ports.length) return doc;
  const view = createDefaultView(doc.view);
  // 仅隐藏接口后的编辑图需要携带临时映射，持久化时仍由原工程端口定义。
  view.controllerWiring = ctrl;
  delete view.ports[ctrl.command];
  delete view.ports[ctrl.feedback];
  return { ...doc, view, ports: doc.ports.filter(p => ![ctrl.command, ctrl.feedback].includes(p.portId)),
    connections: doc.connections?.filter(w => !boundary(w, ctrl)) };
}

export function compileController(raw: SchematicDocument, edited: SchematicDocument): SchematicDocument {
  const ctrl = legacyControllerInterface(raw);
  if (!ctrl) return edited;
  const experiment = { ...edited.experiment };
  if (!edited.instances?.some(i => i.instanceId === ctrl.id)) {
    const workload: Record<string, unknown> = { ...(experiment.workload as Record<string, unknown>), kind: 'circuit-l1' };
    delete workload.mode;
    experiment.workload = workload;
    delete experiment.switchFrequency;
    delete experiment.feedback;
    delete experiment.fixedDuty;
    delete experiment.dutySource;
    delete edited.view!.controllerWiring;
    const components = edited.components?.map(c => {
      if (!isPowerSwitch(c.type) || c.drive !== ctrl.command) return c;
      const part = { ...c };
      delete part.drive;
      return part;
    });
    return { ...edited, components, experiment };
  }
  const connections = [...(raw.connections ?? []).filter(w => boundary(w, ctrl)), ...(edited.connections ?? [])];
  edited.view!.controllerWiring = 1;
  return { ...edited, ports: raw.ports, connections };
}

export function syncFeedback(doc: SchematicDocument, diagram: SchematicDocument) {
  const ctrl = legacyControllerInterface(doc);
  if (!ctrl) return doc;
  const experiment = { ...doc.experiment };
  const wire = diagram.connections?.find(w => at(w.to, ctrl.id, ctrl.input));
  delete experiment.feedback;
  if (wire) {
    try { experiment.feedback = voltagePair(diagram, endpointId(wire.from)); }
    catch { /* 保留未接完的表笔，运行前提示具体缺失端。 */ }
  }
  return { ...doc, experiment };
}

export function driveError(raw: SchematicDocument): string | undefined {
  if (raw.view?.openNets?.length) return '电气线已断开，可接入新元件或接回断点。';
  const doc = importController(raw);
  const ctrl = legacyControllerInterface(doc);
  if (!ctrl) return;
  const instruments = doc.view?.instruments;
  const links = Array.isArray(doc.view?.voltageLinks) ? doc.view.voltageLinks.filter(w => w?.from && w.to) : [];
  const wires = Array.isArray(instruments?.connections) ? instruments.connections.filter(w => w?.from && w.to) : [];
  const parts = Array.isArray(instruments?.components) ? instruments.components : [];
  const output = doc.components?.find(p => isPowerSwitch(p.type) && p.drive === ctrl.command);
  const gate = output && links.find(w => at(w.to, output.id, 'drive'));
  if (!gate) return '请将 PWM 正端接到开关门极。';
  const pwm = endpointId(gate.from);
  if (!parts.some(c => c?.type === 'PWM' && c.id === pwm)) return '驱动开关的 PWM 不存在。';
  if (!links.some(w => at(w.from, pwm, 'ref'))) return '请将 PWM 负端接到开关参考端。';
  const input = wires.find(w => at(w.to, pwm, 'in') || at(w.to, pwm, 'duty'));
  if (!input) return 'PWM 未接占空比，请接入控制器或数值信号。';
  const problem = controllerFrequencyIssue(Number(doc.experiment?.switchFrequency));
  if (problem) return problem;
  if (!at(input.from, ctrl.id, ctrl.output)) return;
  const feedback = wires.filter(w => at(w.to, ctrl.id, ctrl.input));
  if (feedback.length !== 1 || !parts.some(p => p?.type === 'MeasurementProbe' &&
      p.id === endpointId(feedback[0].from) && feedback[0].from.portId === 'out')) {
    return '请将电压表输出接到控制器的电压输入端。';
  }
  try {
    const pair = voltagePair({ ...doc, connections: wires }, endpointId(feedback[0].from));
    const saved = doc.experiment?.feedback as VoltagePair | undefined;
    if (saved && (saved.p !== pair.p || saved.n !== pair.n)) return '控制器取样端与模型不一致，请重新连接表笔。';
  } catch (e) { return String((e as Error).message); }
}
