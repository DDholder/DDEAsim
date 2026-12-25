import {
  buckStage, ensureDocumentView, isPwmTerminal, type CanvasCommand, type ComponentDecl, type ConnectionDecl, type SchematicDocument,
} from '@ddea/canvas';
import { defaultGateVoltage, endpointId, freezeSource, isSignalSource } from './signals.js';
import { checkBuckFrequency } from './workbenchState.js';

export const buckPwmId = 'BuckPWM';
const syntheticSource = 'BuckDuty';
const driveWireIds = ['buck:input', 'buck:gate', 'buck:ref', 'buck:sample'];

function link(source: string, output: string, target: string, input: string, id?: string): ConnectionDecl {
  return { id, from: { instanceId: source, portId: output }, to: { instanceId: target, portId: input } };
}

function sameWire(a: ConnectionDecl, b: ConnectionDecl) {
  return endpointId(a.from) === endpointId(b.from) && a.from.portId === b.from.portId &&
    endpointId(a.to) === endpointId(b.to) && a.to.portId === b.to.portId;
}

// 两条实例连接是耦合模板的接口契约。画布单独显示控制器、驱动和采样之间的可编辑接线。
function template(doc: SchematicDocument) {
  const workload = doc.experiment?.workload as { kind?: string; mode?: string } | undefined;
  if (workload?.kind !== 'buck-g1' || workload.mode !== 'pi') return;
  const controller = doc.instances?.find(i => i.targetProjectId === 'buck-pi')?.instanceId;
  const stage = buckStage(doc, true);
  if (!stage || !controller || stage.gate.drive !== 'duty') return;
  const feedback = link('self', 'vout', controller, 'vout');
  const command = link(controller, 'duty', 'self', 'duty');
  if (!doc.connections?.some(w => sameWire(w, feedback)) || !doc.connections.some(w => sameWire(w, command))) return;
  return {
    controller, feedback, command, device: stage.gate,
    sample: link(stage.load.id, stage.loadPort, 'self', 'vout', 'buck:sample'),
    gate: (id: string) => link(id, 'out', stage.gate.id, 'drive', 'buck:gate'),
    reference: (id: string) => link(id, 'ref', stage.gate.id, 'n', 'buck:ref'),
  };
}

export function dutySource(doc: SchematicDocument): ComponentDecl | undefined {
  const c = doc.experiment?.dutySource as ComponentDecl | undefined;
  if (c && typeof c.id === 'string' && isSignalSource(c.type)) return c;
}

export function activePwm(doc: SchematicDocument): string {
  const id = doc.view?.buckDrive?.pwm;
  return id && doc.components?.some(c => c.id === id && c.type === 'PWM') ? id : buckPwmId;
}

/** 属性面板、画布和示波器都以模型为准，包括从 CLI 打开没有布局的工程。 */
export function withDriveSource(doc: SchematicDocument): SchematicDocument {
  if (!template(doc)) return doc;
  const active = activePwm(doc);
  if (active !== buckPwmId) {
    doc = { ...doc, components: doc.components!.map(c => c.id === active
      ? { ...c, switchFrequency: doc.experiment?.switchFrequency, gateVoltage: doc.experiment?.gateVoltage ?? defaultGateVoltage } : c) };
  }
  const dynamic = dutySource(doc);
  if (dynamic) {
    const view = ensureDocumentView(doc).view!;
    view.buckDrive = { ...view.buckDrive, source: dynamic.id };
    const parts = doc.components ?? [];
    const exists = parts.some(c => c.id === dynamic.id);
    if (!exists) view.components[dynamic.id] ??= { x: 70, y: 380 };
    return { ...doc, view, components: exists ? parts.map(c => c.id === dynamic.id ? dynamic : c) : [...parts, dynamic] };
  }
  const value = doc.experiment?.fixedDuty;
  if (typeof value !== 'number') return doc;
  const source = doc.view?.buckDrive?.source;
  const parts = doc.components ?? [];
  const part = parts.find(c => c.id === source && c.type === 'Constant');
  if (part) return part.value === value ? doc : {
    ...doc, components: parts.map(c => c === part ? { ...part, value } : c),
  };
  let id = syntheticSource;
  while (parts.some(c => c.id === id)) id += '_';
  const view = ensureDocumentView(doc).view!;
  view.buckDrive = { ...view.buckDrive, source: id };
  view.components[id] ??= { x: 70, y: 380 };
  return { ...doc, view, components: [...parts, { id, type: 'Constant', value }] };
}

/** 仅对完整的原生耦合模板展开内置驱动。 */
export function projectDrive(doc: SchematicDocument): SchematicDocument {
  const t = template(doc);
  if (!t) return doc;
  const view = ensureDocumentView(doc).view!;
  view.components[buckPwmId] ??= { x: 200, y: 324 };
  const drive = view.buckDrive;
  const frequency = drive?.standbyHz ?? doc.experiment?.switchFrequency;
  const gateVoltage = (drive?.pwm ? drive.standbyVoltage : doc.experiment?.gateVoltage) ?? defaultGateVoltage;
  const parts = [...(doc.components ?? []), { id: buckPwmId, type: 'PWM', switchFrequency: frequency, gateVoltage }];
  const connections = (doc.connections ?? []).filter(w =>
    !(drive?.feedback === false && sameWire(w, t.feedback)) && !(drive?.command === false && sameWire(w, t.command)));
  const active = activePwm(doc);
  const input = (source: string | null | undefined, pwm: string, id: string) => {
    if (source === null) return;
    const from = source ?? 'self';
    connections.push(link(from, from === t.controller || from === 'self' ? 'duty' : 'out', pwm, 'in', id));
  };
  const external = doc.experiment?.fixedDuty !== undefined || dutySource(doc);
  input(external || drive?.source === null || drive?.source === t.controller ? drive?.source : 'self', active, 'buck:input');
  if (active !== buckPwmId) input(drive?.standby, buckPwmId, 'buck:standby');
  if (drive?.gate !== false) connections.push(t.gate(active));
  const extra = view.voltageLinks ?? [];
  if (drive?.ref !== false && !extra.some(w => w.id === 'buck:ref')) connections.push(t.reference(active));
  connections.push(...extra);
  if (drive?.sample !== false) connections.push(t.sample);
  return { ...doc, components: parts, connections, view };
}

/** 将一次图编辑编译为原生模型和布线布局。新接入的单一信号替换旧驱动，整次操作共用一次撤销。 */
export function compileDrive(raw: SchematicDocument, edited: SchematicDocument): SchematicDocument {
  const t = template(raw);
  if (!t) return edited;
  const pwm = edited.components?.find(c => c.id === buckPwmId);
  if (!pwm) throw new Error('请选中内置 PWM 的输入或电气接线进行断开。');
  const parts = edited.components!.filter(c => c.id !== buckPwmId);
  const wires: ConnectionDecl[] = [];
  const inputs = new Map<string, ConnectionDecl>();
  const pwms = new Map(edited.components!.filter(c => c.type === 'PWM').map(c => [c.id, c]));
  const voltageLinks: ConnectionDecl[] = [];
  const references = new Map<string, ConnectionDecl>();
  const isVoltagePin = (p: ConnectionDecl['from']) => isPwmTerminal(pwms.get(endpointId(p))?.type, p.portId);
  const isGate = (p: ConnectionDecl['from']) => endpointId(p) === t.device.id && p.portId === 'drive';
  const isTerminal = (p: ConnectionDecl['from']) => isVoltagePin(p) || isGate(p) || ['p', 'n', 'gnd'].includes(p.portId);
  let active = raw.view?.buckDrive?.pwm ?? buckPwmId;
  if (!pwms.has(active)) active = buckPwmId;
  let gate = false, sample = false, feedback = false, command = false;
  for (const wire of edited.connections ?? []) {
    // 电气端子无方向。规范化点击顺序，仅在编译 Buck 拓扑时识别电压源正负端。
    const w = isVoltagePin(wire.to) && !isVoltagePin(wire.from) ? { ...wire, from: wire.to, to: wire.from } : wire;
    const from = endpointId(w.from), to = endpointId(w.to);
    if (sameWire(w, t.feedback)) feedback = true;
    else if (sameWire(w, t.command)) command = true;
    else if (pwms.has(from) && sameWire(w, t.gate(from))) {
      active = from;
      gate = true;
    } else if (isVoltagePin(w.from) && w.from.portId === 'ref' && ['p', 'n'].includes(w.to.portId) &&
        parts.some(c => c.id === to && c[w.to.portId] === t.device.n)) {
      references.set(from, w);
    } else if ((isVoltagePin(w.from) || isGate(w.from) || isGate(w.to)) && isTerminal(w.from) && isTerminal(w.to)) {
      // 画布允许通用电气连接；专用 Buck 求解器不应静默忽略额外支路。
      voltageLinks.push(wire);
    } else if (sameWire(w, t.sample)) sample = true;
    else if (pwms.has(to)) {
      const pi = (from === 'self' || from === t.controller) && w.from.portId === 'duty';
      const numeric = parts.some(c => c.id === from && isSignalSource(c.type)) && w.from.portId === 'out';
      if (!['in', 'duty'].includes(w.to.portId) || !(pi || numeric)) throw new Error('PWM 输入需要数值信号，不能接电气输出或未实现的控制支路。');
      inputs.set(to, w);
    } else if (from === buckPwmId && (w.from.portId !== 'out' || !parts.some(c => c.id === to && c.type === 'Scope'))) {
      throw new Error('PWM 输出是电气端子，不能直接连接数值输入。');
    } else wires.push(w);
  }
  const view = edited.view!;
  const reference = references.get(active);
  if (reference && !sameWire(reference, t.reference(active))) voltageLinks.push({ ...reference, id: 'buck:ref' });
  for (const [id, wire] of references) {
    if (id !== active && wire.id !== 'buck:ref') voltageLinks.push(wire);
  }
  if (voltageLinks.length) view.voltageLinks = voltageLinks;
  else delete view.voltageLinks;
  const experiment = { ...edited.experiment };
  const upstream = (id: string) => inputs.has(id) ? endpointId(inputs.get(id)!.from) : null;
  const source = upstream(active);
  const driver = parts.find(c => c.id === source);
  delete experiment.fixedDuty;
  delete experiment.dutySource;
  if (driver?.type === 'Constant') {
    const value = driver.value;
    if (typeof value !== 'number' || !Number.isFinite(value) || value < 0 || value > 1) {
      throw new Error('固定占空比须在 0 至 1 之间，例如 0.4 表示 40%。请双击常量修改。');
    }
    experiment.fixedDuty = value;
  } else if (driver) {
    experiment.dutySource = freezeSource(driver);
  }
  for (const [id, input] of inputs) {
    if (id !== active && id !== buckPwmId) {
      // 切换驱动后保留原独立调制器的输入，不复用当前驱动的合成线标识。
      wires.push(input.id === 'buck:input' ? { ...input, id: `pwm:${id}` } : input);
    }
  }
  if (active !== buckPwmId || raw.view?.buckDrive?.pwm) {
    const part = pwms.get(active)!;
    const hz = Number(part.switchFrequency);
    const problem = checkBuckFrequency(hz);
    if (problem) throw new Error(`原生开关驱动 ${active}：${problem.error}`);
    experiment.switchFrequency = hz;
    const voltage = part.gateVoltage ?? defaultGateVoltage;
    if (typeof voltage !== 'number' || !Number.isFinite(voltage) || voltage < 0) throw new Error('高电平电压须为非负有限数值（V）。');
    if (active === buckPwmId && raw.view?.buckDrive?.standbyVoltage === undefined) delete experiment.gateVoltage;
    else experiment.gateVoltage = voltage;
  }
  if (active === buckPwmId && source === 'self' && gate && reference && sample && feedback && command) delete view.buckDrive;
  else view.buckDrive = { source, gate, ref: !!reference, sample, feedback, command,
    ...(active !== buckPwmId && { pwm: active, standby: upstream(buckPwmId), standbyHz: Number(pwm.switchFrequency),
      standbyVoltage: (raw.view?.buckDrive?.pwm ? raw.view.buckDrive.standbyVoltage : raw.experiment?.gateVoltage) as number | undefined }) };
  const switched = (raw.view?.buckDrive?.pwm ?? buckPwmId) !== active;
  if (switched || (raw.view?.buckDrive?.source ?? 'self') !== source) delete view.wires['buck:input'];
  if (switched) {
    delete view.wires['buck:gate'];
    delete view.wires['buck:ref'];
  }
  // 投影线使用固定标识。保留从已有导线上取的接点，不能让它随临时连线标识丢失。
  for (const [id, wire] of [['buck:ref', reference], ['buck:input', inputs.get(active)]] as const) {
    if (wire?.id && wire.id !== id && view.wires[wire.id]?.tap) {
      view.wires[id] = view.wires[wire.id];
      delete view.wires[wire.id];
    }
  }
  // 保留原接口的可选 ID、原始顺序和引用。断开的草稿不得送入原生求解。
  const original = raw.connections!.filter(w => sameWire(w, t.feedback) || sameWire(w, t.command));
  return { ...edited, experiment, components: parts, connections: [...original, ...wires], view };
}

export function driveError(doc: SchematicDocument): string | undefined {
  if (doc.view?.openNets?.length) return '电气线已断开，可接入新元件或接回断点。';
  if (doc.view?.splitNodes && (doc.experiment?.workload as { kind?: string })?.kind === 'buck-g1' && !buckStage(doc)) {
    return '功率回路尚未接通。可继续接线，接通后再运行或保存。';
  }
  const t = template(doc);
  if (!t) return;
  const drive = doc.view?.buckDrive;
  if (doc.view?.voltageLinks?.some(w => w.id !== 'buck:ref')) return '当前 Buck 求解器仅支持电压源正端接 G、负端接 E。请检查额外电气支路。';
  if (drive?.gate === false) return '请将 PWM 正端（+）接到 IGBT 栅极 G。';
  if (drive?.ref === false) return '请将 PWM 负端（−）接到 IGBT 发射极 E 或其同一电气节点。';
  if (doc.experiment?.fixedDuty !== undefined || dutySource(doc)) return;
  if (drive?.source === null || (drive?.command === false && drive.source !== t.controller)) {
    return 'PWM 未接占空比。请接入阶跃、斜坡等数值信号，或恢复 PI 闭环。';
  }
  if (drive?.sample === false || drive?.feedback === false) return 'PI 缺少电压反馈。请接回反馈线，或用数值信号驱动 PWM。';
}

export function restorePi(): CanvasCommand {
  let before: SchematicDocument;
  return {
    label: '恢复 PI 闭环接线', category: 'model',
    apply(doc) {
      before = doc;
      const view = ensureDocumentView(doc).view!;
      const experiment = { ...doc.experiment };
      const pwm = view.buckDrive?.pwm, source = view.buckDrive?.source;
      if (pwm && view.buckDrive?.standbyHz) experiment.switchFrequency = view.buckDrive.standbyHz;
      if (pwm) {
        // 内置 PWM 接管前，先把在实验面板中调整的频率和电压还给库元件。
        if (view.instruments) view.instruments = { ...view.instruments,
          components: view.instruments.components.map(c => c.id === pwm
            ? { ...c, switchFrequency: experiment.switchFrequency, gateVoltage: experiment.gateVoltage ?? defaultGateVoltage } : c) };
        if (view.buckDrive?.standbyVoltage === undefined) delete experiment.gateVoltage;
        else experiment.gateVoltage = view.buckDrive.standbyVoltage;
      }
      delete view.voltageLinks;
      if (pwm && source && view.instruments && source !== 'self' && !doc.instances?.some(i => i.instanceId === source)) {
        view.instruments = { ...view.instruments, connections: [...view.instruments.connections,
          link(source, 'out', pwm, 'in', `pwm:${pwm}`)] };
      }
      delete experiment.fixedDuty;
      delete experiment.dutySource;
      delete view.buckDrive;
      for (const id of driveWireIds) delete view.wires[id];
      return { ...doc, view, experiment };
    },
    revert: () => before,
  };
}
