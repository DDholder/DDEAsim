import { legacyControllerInterface, type ComponentDecl, type ConnectionDecl, type SchematicDocument } from '@ddea/canvas';
import { circuitArrays, powerSwitch, type CircuitDrive } from './circuitExperiment.js';
import { defaultGateVoltage, endpointId, freezeSource, isSignalSource } from './signals.js';

const isPwm = (c: ComponentDecl) => c.type === 'PWM';
function pwms(doc: SchematicDocument, parts = doc.components) {
  return parts?.filter(isPwm) ?? [];
}

/** 视图只保存 PWM 接线的落点，模型中的驱动参数和开关引用才是执行依据。 */
export function projectCircuitPwm(doc: SchematicDocument): SchematicDocument {
  const ids = new Set(pwms(doc).map(c => c.id));
  if (!ids.size) return doc;
  const voltage = doc.experiment?.gateVoltage;
  if (typeof voltage === 'number') {
    doc = { ...doc, components: doc.components!.map(c => isPwm(c) ? { ...c, gateVoltage: voltage } : c) };
  }
  if (!Array.isArray(doc.view?.voltageLinks)) return doc;
  const links = doc.view.voltageLinks.filter(w => w?.from && w.to && ids.has(endpointId(w.from)) &&
    ['out', 'ref'].includes(w.from.portId) && doc.components?.some(c => c.id === endpointId(w.to) &&
      (w.from.portId === 'out' ? powerSwitch(c) && w.to.portId === 'drive' :
        ['p', 'n', 'gnd'].includes(w.to.portId) && c.type !== 'MeasurementProbe')));
  return { ...doc, connections: [...(doc.connections ?? []), ...links] };
}

function collect(diagram: SchematicDocument) {
  const all = pwms(diagram);
  const ids = new Set(all.map(c => c.id));
  const wires: ConnectionDecl[] = [], links: ConnectionDecl[] = [];
  for (const w of diagram.connections ?? []) {
    const flip = ids.has(endpointId(w.to)) && ['out', 'ref'].includes(w.to.portId);
    const { from, to } = flip ? { from: w.to, to: w.from } : w;
    if (!ids.has(endpointId(from)) || !['out', 'ref'].includes(from.portId) ||
        diagram.components?.some(c => c.id === endpointId(to) && c.type === 'Scope')) {
      wires.push(w);
      continue;
    }
    const part = diagram.components?.find(c => c.id === endpointId(to));
    if (!part || (from.portId === 'out' ? !powerSwitch(part) || to.portId !== 'drive' :
      !['p', 'n', 'gnd'].includes(to.portId) || part.type === 'MeasurementProbe')) {
      throw new Error('PWM 正端应接开关门极，负端应接该开关的参考端或其同一电气节点。');
    }
    links.push({ ...w, from, to });
  }
  return { wires, links, all };
}

/** 将标准 PWM 的驱动信号、门极和参考端编译成求解器输入。兼容 PI 通道仅在序列化时使用原驱动键。 */
function bindings(diagram: SchematicDocument, check: boolean) {
  const { wires, links, all } = collect(diagram);
  const { drives, controls } = circuitArrays(diagram.experiment);
  const owners = new Map<string, string>();
  const records: CircuitDrive[] = [];
  const controller = legacyControllerInterface(diagram);
  const gates = links.filter(w => w.from.portId === 'out');
  const fromPi = wires.filter(w => controller && endpointId(w.from) === controller.id && w.from.portId === controller.output &&
    all.some(p => p.id === endpointId(w.to)));
  if (fromPi.length > 1) throw new Error('一个控制器输出只能绑定一条 PWM 驱动，可将该驱动接到多个开关。');
  const current = gates.find(w => diagram.components?.some(c => c.id === endpointId(w.to) && c.drive === controller?.command));
  const first = gates.find(w => diagram.components?.some(c => c.id === endpointId(w.to) && !c.drive));
  const piPwm = controller && (fromPi.length ? endpointId(fromPi[0].to) :
    current ? endpointId(current.from) : first ? endpointId(first.from) : undefined);
  let pi: CircuitDrive | undefined;
  for (const pwm of all) {
    const name = pwm.id;
    const pins = links.filter(w => endpointId(w.from) === name);
    const refs = pins.filter(w => w.from.portId === 'ref');
    const targets = pins.filter(w => w.from.portId === 'out');
    const inputs = wires.filter(w => endpointId(w.to) === name && ['in', 'duty'].includes(w.to.portId));
    if (refs.length > 1 || inputs.length > 1) throw new Error(`请先断开 ${name} 已有的参考端或占空比输入。`);
    if (check && (!refs.length || !targets.length)) throw new Error(`${name} 的${!targets.length ? '正端未接开关门极' : '负端未接开关参考端'}。`);
    const ref = refs[0]?.to;
    const reference = ref && diagram.components?.find(c => c.id === endpointId(ref));
    const node = reference?.type === 'Ground' ? '0' : reference?.[ref?.portId];
    const binding = name === piPwm && controller ? controller.command : name;
    for (const wire of targets) {
      const id = endpointId(wire.to);
      const part = diagram.components!.find(c => c.id === id)!;
      if (owners.has(id) || (part.drive && part.drive !== name && !(controller && part.drive === controller.command))) {
        throw new Error(`开关 ${id} 已绑定其它驱动，请先断开原连线。`);
      }
      if (check && (!node || node !== part.n)) throw new Error(`${name} 的负端须接开关 ${id} 的负端（${part.n ?? '未接线'}）。`);
      owners.set(id, binding);
    }
    const previous = drives.find(d => d.id === name);
    const input = inputs[0]?.from;
    const source = input && diagram.components?.find(c => c.id === endpointId(input));
    const direct = input && controller && endpointId(input) === controller.id && input.portId === controller.output;
    const control = !input && previous?.control;
    if (input && !direct && (!source || !isSignalSource(source.type) || input.portId !== 'out')) {
      throw new Error(`${name} 需要数值源或控制器的占空比输出。`);
    }
    if (check && !input && (!control || !controls.some(c => c.id === control))) {
      throw new Error(`请给 ${name} 接入占空比或在仿真设置中指定控制块。`);
    }
    if (source?.type === 'Constant' && (typeof source.value !== 'number' || !Number.isFinite(source.value) ||
        source.value < 0 || source.value > 1)) throw new Error('固定占空比须在 0 至 1 之间。');
    const driver: CircuitDrive = { id: binding, frequency: Number(pwm.switchFrequency),
      ...(control ? { control } : source?.type === 'Constant' ? { duty: source.value } :
        source ? { dutySource: freezeSource(source) } : {}),
      phase: previous?.phase ?? 0, inverted: previous?.inverted ?? false, deadTime: previous?.deadTime ?? 0 };
    if (name === piPwm) pi = driver;
    else records.push(driver);
  }
  return { wires, links, owners, records, pi };
}

function sameSource(a?: ComponentDecl, b?: ComponentDecl) {
  return a === b || !!a && !!b && Object.keys({ ...a, ...b }).every(key => a[key] === b[key]);
}

export function circuitPwmIssue(doc: SchematicDocument, diagram: SchematicDocument) {
  if (!pwms(diagram).length) return;
  try {
    const { owners, records, pi } = bindings(diagram, true);
    if (pi && (pi.frequency !== doc.experiment?.switchFrequency || pi.duty !== doc.experiment?.fixedDuty ||
        !sameSource(pi.dutySource, doc.experiment?.dutySource as ComponentDecl | undefined) ||
        doc.components?.some(c => powerSwitch(c) && (c.drive === pi.id) !== (owners.get(c.id) === pi.id)))) {
      return '控制器的 PWM 接线与模型不一致，请重新连接后再运行。';
    }
    for (const drive of records) {
      const stored = circuitArrays(doc.experiment).drives.find(d => d.id === drive.id);
      if (!stored || stored.frequency !== drive.frequency || stored.duty !== drive.duty || stored.control !== drive.control ||
          !sameSource(stored.dutySource, drive.dutySource) ||
          doc.components?.some(c => powerSwitch(c) && (c.drive === drive.id) !== (owners.get(c.id) === drive.id))) {
        return `驱动 ${drive.id} 的接线与模型不一致，请重新连接后再运行。`;
      }
    }
  } catch (e) { return e instanceof Error ? e.message : '请检查 PWM 接线。'; }
}

export function compileCircuitPwm(raw: SchematicDocument, edited: SchematicDocument): SchematicDocument {
  const previous = new Set(pwms(raw, raw.view?.instruments?.components ?? []).map(c => c.id));
  const hadPwm = previous.size > 0;
  const ctrl = legacyControllerInterface(raw);
  if (ctrl) previous.add(ctrl.command);
  if (!previous.size && !pwms(edited).length) return edited;
  const { wires, links, owners, records, pi } = bindings(edited, false);
  const view = { ...edited.view! };
  if (links.length) view.voltageLinks = links;
  else delete view.voltageLinks;
  const components = edited.components!.map(c => {
    if (!powerSwitch(c) || (!owners.has(c.id) && !previous.has(c.drive ?? ''))) return c;
    const part = { ...c };
    if (owners.has(c.id)) part.drive = owners.get(c.id);
    else delete part.drive;
    return part;
  });
  const experiment = { ...edited.experiment };
  if (ctrl) {
    delete experiment.fixedDuty;
    delete experiment.dutySource;
    if (pi) experiment.switchFrequency = pi.frequency;
    if (pi?.duty !== undefined) experiment.fixedDuty = pi.duty;
    if (pi?.dutySource) experiment.dutySource = pi.dutySource;
  }
  const drives = circuitArrays(experiment).drives.filter(d => !previous.has(d.id));
  if (records.some(d => drives.some(other => other.id === d.id))) throw new Error('PWM 标识与已有驱动重复。');
  if (drives.length || records.length) experiment.drives = [...drives, ...records];
  else delete experiment.drives;
  // 求解器当前为整个电路存储一份高电平电压。只响应已有元件的显式调整，
  // 新拖入的 PWM 继承原值，不允许库默认值覆盖此前设置。
  const all = pwms(edited);
  if (!all.length) return { ...edited, components, connections: wires, view, experiment };
  const prior = raw.experiment?.gateVoltage ?? defaultGateVoltage;
  const changes = new Set(all.filter(p => previous.has(p.id) && p.gateVoltage !== undefined &&
    p.gateVoltage !== prior).map(p => p.gateVoltage));
  if (changes.size > 1) throw new Error('一次编辑只能指定一个共用的 PWM 高电平电压。');
  const voltage = [...changes][0] ?? raw.experiment?.gateVoltage ??
    (hadPwm ? defaultGateVoltage : all[0].gateVoltage ?? defaultGateVoltage);
  if (typeof voltage !== 'number' || !Number.isFinite(voltage) || voltage < 0) {
    throw new Error('PWM 高电平电压须为非负有限数值。');
  }
  if (experiment.gateVoltage !== undefined || voltage !== defaultGateVoltage) experiment.gateVoltage = voltage;
  const updated = components.map(c => isPwm(c) && (c.gateVoltage ?? defaultGateVoltage) !== voltage ?
    { ...c, gateVoltage: voltage } : c);
  return { ...edited, components: updated, connections: wires, view, experiment };
}
