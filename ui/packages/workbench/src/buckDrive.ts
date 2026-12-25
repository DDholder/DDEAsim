import {
  buckStage, ensureDocumentView, type CanvasCommand, type ConnectionDecl, type SchematicDocument,
} from '@ddea/canvas';
import { endpointId } from './signals.js';

export const buckPwmId = 'BuckPWM';
const syntheticSource = 'BuckDuty';
const driveWireIds = ['buck:input', 'buck:gate', 'buck:sample'];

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
  const stage = buckStage(doc);
  if (!stage || !controller || stage.gate.drive !== 'duty') return;
  const feedback = link('self', 'vout', controller, 'vout');
  const command = link(controller, 'duty', 'self', 'duty');
  if (!doc.connections?.some(w => sameWire(w, feedback)) || !doc.connections.some(w => sameWire(w, command))) return;
  return {
    controller, feedback, command,
    sample: link(stage.load.id, 'p', 'self', 'vout', 'buck:sample'),
    gate: link(buckPwmId, 'out', stage.gate.id, 'drive', 'buck:gate'),
  };
}

/** 属性面板、画布和示波器都以模型为准，包括从 CLI 打开没有布局的工程。 */
export function withFixedSource(doc: SchematicDocument): SchematicDocument {
  const value = doc.experiment?.fixedDuty;
  if (typeof value !== 'number' || !template(doc)) return doc;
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
  const parts = [...(doc.components ?? []), { id: buckPwmId, type: 'PWM', switchFrequency: doc.experiment?.switchFrequency }];
  const drive = view.buckDrive;
  const connections = (doc.connections ?? []).filter(w =>
    !(drive?.feedback === false && sameWire(w, t.feedback)) && !(drive?.command === false && sameWire(w, t.command)));
  if (typeof doc.experiment?.fixedDuty === 'number' && drive?.source) {
    connections.push(link(drive.source, 'out', buckPwmId, 'in', 'buck:input'));
  } else if (drive?.source !== null) {
    connections.push(link(drive?.source === t.controller ? t.controller : 'self', 'duty', buckPwmId, 'in', 'buck:input'));
  }
  if (drive?.gate !== false) connections.push(t.gate);
  if (drive?.sample !== false) connections.push(t.sample);
  return { ...doc, components: parts, connections, view };
}

/** 将一次图编辑编译为原生模型和布线布局。新接入的单一信号替换旧驱动，整次操作共用一次撤销。 */
export function compileDrive(raw: SchematicDocument, edited: SchematicDocument): SchematicDocument {
  const t = template(raw);
  if (!t) return edited;
  const pwm = edited.components?.find(c => c.id === buckPwmId);
  if (!pwm) throw new Error('内置 PWM 是开关驱动，请选中输入线或门极线进行断开。');
  const parts = edited.components!.filter(c => c.id !== buckPwmId);
  const wires: ConnectionDecl[] = [];
  let source: string | null = null;
  let gate = false, sample = false, feedback = false, command = false;
  for (const w of edited.connections ?? []) {
    const from = endpointId(w.from), to = endpointId(w.to);
    if (sameWire(w, t.feedback)) feedback = true;
    else if (sameWire(w, t.command)) command = true;
    else if (sameWire(w, t.gate)) gate = true;
    else if (sameWire(w, t.sample)) sample = true;
    else if (to === buckPwmId) {
      const pi = (from === 'self' || from === t.controller) && w.from.portId === 'duty';
      const constant = parts.some(c => c.id === from && c.type === 'Constant') && w.from.portId === 'out';
      if (w.to.portId !== 'in' || !(pi || constant)) throw new Error('内置 PWM 的占空比输入只接受常量（0 至 1）或 PI 占空比。');
      source = from;
    } else if (from === buckPwmId && (w.from.portId !== 'out' || !parts.some(c => c.id === to && c.type === 'Scope'))) {
      throw new Error('PWM 输出只能接开关驱动端或示波器。');
    } else wires.push(w);
  }
  const view = edited.view!;
  const experiment = { ...edited.experiment };
  const constant = parts.find(c => c.id === source && c.type === 'Constant');
  if (constant) {
    const value = constant.value;
    if (typeof value !== 'number' || !Number.isFinite(value) || value < 0 || value > 1) {
      throw new Error('固定占空比须在 0 至 1 之间，例如 0.4 表示 40%。请双击常量修改。');
    }
    experiment.fixedDuty = value;
  } else delete experiment.fixedDuty;
  if (source === 'self' && gate && sample && feedback && command) delete view.buckDrive;
  else view.buckDrive = { source, gate, sample, feedback, command };
  if ((raw.view?.buckDrive?.source ?? 'self') !== source) delete view.wires['buck:input'];
  // 保留原接口的可选 ID、原始顺序和引用。断开的草稿不得送入原生求解。
  const original = raw.connections!.filter(w => sameWire(w, t.feedback) || sameWire(w, t.command));
  return { ...edited, experiment, components: parts, connections: [...original, ...wires], view };
}

export function driveError(doc: SchematicDocument): string | undefined {
  const t = template(doc);
  if (!t) return;
  const drive = doc.view?.buckDrive;
  if (drive?.gate === false) return '请将 PWM 输出接到开关驱动端。';
  if (doc.experiment?.fixedDuty !== undefined) return;
  if (drive?.source === null || (drive?.command === false && drive.source !== t.controller)) {
    return 'PWM 未接占空比。请将常量输出接到 PWM 输入，或恢复 PI 闭环。';
  }
  if (drive?.sample === false || drive?.feedback === false) return 'PI 缺少电压反馈。请接回反馈线，或用常量驱动 PWM。';
}

export function restorePi(): CanvasCommand {
  let before: SchematicDocument;
  return {
    label: '恢复 PI 闭环接线', category: 'model',
    apply(doc) {
      before = doc;
      const view = ensureDocumentView(doc).view!;
      const experiment = { ...doc.experiment };
      delete experiment.fixedDuty;
      delete view.buckDrive;
      for (const id of driveWireIds) delete view.wires[id];
      return { ...doc, view, experiment };
    },
    revert: () => before,
  };
}
