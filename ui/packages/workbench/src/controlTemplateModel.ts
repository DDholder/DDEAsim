import { isScopeInput, isSumInput, type ClockSpec, type ComponentDecl, type PortDecl, type SchematicDocument } from '@ddea/canvas';
import { controlCapability, controlDraft, directInputPorts, isUnifiedControl } from './controlInspection.js';

export const templateUnits = ['1', 'V', 'A', 's', 'Hz', 'rad', 'rad/s', 'W', 'J', 'Ω', 'F', 'H',
  'm', 'kg', 'K', 'mol', 'cd', 'sr', 'N', 'Pa', 'C', 'S', 'Wb', 'T', '°C', 'lm', 'lx', 'Bq', 'Gy', 'Sv', 'kat', 'm/s', 'N*m'];
type Task = ClockSpec & { microstep?: number; priority?: number };
type Edge = {
  from: Pin;
  to: Pin;
  id?: string;
  transfer?: { kind: 'hold' } | { kind: 'decimate'; phase: number; filter: 'none' | 'boxcar' };
};
export type Pin = { componentId?: string; portId: string };
export type Template = {
  original: SchematicDocument;
  project: string;
  continuous: boolean;
  clocks: Task[];
  blocks: { part: ComponentDecl; clock: number; unit: string }[];
  ports: (PortDecl & { key: string })[];
  links: Edge[];
  exposed: string[];
};
export function templateDraft(doc: SchematicDocument): Template {
  const original = controlDraft(doc, { step: '0.00001', stop: '1' });
  const continuous = !!original.components?.some(p => p.clockId === 'continuous');
  const clocks = original.clocks?.length ? original.clocks : [{ clockId: 'sample', period: 1e-5 }];
  return {
    original, continuous, project: doc.projectId, clocks,
    ports: (doc.ports ?? []).map(port => ({ ...port, key: port.portId, unit: unit(port.unit) })),
    blocks: (original.components ?? []).map(part => {
      const portId = controlCapability(part.type)?.outputs[0];
      const clock = part.clockId && part.clockId !== 'continuous' ? clocks.findIndex(c => c.clockId === part.clockId) : 0;
      return { part, clock, unit: unit(part.ports?.find(p => p.portId === portId)?.unit ?? part.unit ?? defaultUnit(part, portId)) };
    }),
    links: Array.isArray(original.controlLinks) ? original.controlLinks : [],
    exposed: (doc.parameters ?? []).map(p => p.parameterId),
  };
}

function unit(v: unknown) {
  return v === 'ohm' || v === 'Ohm' ? 'Ω' : String(v);
}

function defaultUnit(part: ComponentDecl, port: string | undefined) {
  return part.type === 'Clock' ? 's' : port === 'vout' ? 'V' : '1';
}

export function addPort(draft: Template, direction: 'input' | 'output'): Template {
  let n = 1;
  while (draft.ports.some(p => p.key === direction + n || p.portId === direction + n)) n++;
  const key = direction + n;
  return { ...draft, ports: [...draft.ports, {
    key, portId: key, direction, kind: 'signal', name: '', dtype: 'double', width: 1,
    unit: draft.continuous ? 'V' : '1', clockId: '',
  }] };
}

export function deletePort(draft: Template, key: string): Template {
  const keep = (pin: Pin) => !!pin.componentId || pin.portId !== key;
  return { ...draft, ports: draft.ports.filter(p => p.key !== key),
    links: draft.links.filter(l => keep(l.to) && keep(l.from)) };
}

export function removeClock(draft: Template, i: number): Template {
  return { ...draft, clocks: draft.clocks.filter((_, j) => i !== j),
    blocks: draft.blocks.map(b => ({ ...b, clock: b.clock === i ? -1 : b.clock > i ? b.clock - 1 : b.clock })) };
}

// 编辑时外部端口以不变的 key 寻址，重命名和输入中间态不会串线。
export function pinValue(draft: Template, pin: Pin) {
  return JSON.stringify([pin.componentId ?? 'self', pin.componentId
    ? pin.portId : draft.ports.find(p => p.key === pin.portId)?.portId ?? pin.portId]);
}

function same(a: Pin, b: Pin) {
  return a.componentId === b.componentId && a.portId === b.portId;
}

export function wire(draft: Template, to: Pin) {
  return draft.links.find(l => same(l.to, to));
}

export function connect(draft: Template, to: Pin, from?: Pin, transfer?: Edge['transfer']): Template {
  const links = draft.links.filter(l => !same(l.to, to));
  if (from) {
    const old = wire(draft, to);
    const edge: Edge = old && same(old.from, from) ? { ...old } : { from, to };
    if (transfer) edge.transfer = transfer;
    else delete edge.transfer;
    links.push(edge);
  }
  return { ...draft, links };
}

export function rateRule(draft: Template, link: Edge): Edge['transfer'] {
  if (draft.continuous || !link.from.componentId || !link.to.componentId) return;
  const task = (pin: Pin) => draft.blocks.find(b => b.part.id === pin.componentId)?.clock ?? -1;
  const a = draft.clocks[task(link.from)], b = draft.clocks[task(link.to)];
  if (!a || !b || a === b) return;
  if (a.period >= b.period) return { kind: 'hold' };
  return link.transfer?.kind === 'decimate' ? link.transfer : { kind: 'decimate', phase: 0, filter: 'none' };
}

// 实例覆盖按参数名应用到每个具有同名字段的块。只允许公开无歧义的数值。
export function candidates(draft: Template) {
  const groups = new Map<string, { block: string; value: number }[]>();
  for (const { part } of draft.blocks) {
    for (const [k, value] of Object.entries(part)) {
      if (typeof value !== 'number' || ['width', 'x', 'y', 'rotation'].includes(k)) continue;
      const items = groups.get(k) ?? [];
      items.push({ block: part.id, value });
      groups.set(k, items);
    }
  }
  return [...groups].filter(([, items]) => items.every(p => p.value === items[0].value));
}

function check(ok: unknown, problem: string): asserts ok {
  if (!ok) throw new Error(problem);
}

function identifier(id: string, label: string) {
  check(id?.trim() && id === id.trim() && !/[\p{Cc}]/u.test(id), `${label}不能为空，也不能包含控制字符或首尾空格。`);
}

function time(seconds: number) {
  const ps = seconds * 1e12;
  const n = Math.round(ps);
  return Number.isSafeInteger(n) && n >= 0 && (n - 1) / 1e12 < n / 1e12 && (n + 1) / 1e12 > n / 1e12 &&
    (seconds === n / 1e12 || Math.abs(ps - n) <= Math.min(2 * Number.EPSILON * n, 0.125));
}

function checkTemplate(d: Template) {
  const doc = d.original;
  check(doc.kind === 'control' && (!doc.experiment || isUnifiedControl(doc)) && !doc.experimentRoot &&
    !doc.instances?.length && !doc.resources?.length && !doc.pathOverrides?.length && !doc.probes?.length &&
    !doc.connections?.length && !doc.templates && !doc.module, '只可在无子实例、资源及外部依赖的内置控制图上配置模板。');
  identifier(d.project, '工程标识');
  check(d.blocks.length && d.blocks.length <= 1024, '请在画布放置 1 至 1024 个内置控制块。');
  const ids = new Set<string>();
  if (!d.continuous) {
    check(d.clocks.length && d.clocks.length <= 256, '离散模板需要 1 至 256 个时钟。');
    for (const { clockId, period, phase = 0, priority = 0, microstep = 0 } of d.clocks) {
      identifier(clockId, '时钟标识');
      check(clockId !== 'continuous' && !ids.has(clockId), `时钟 ${clockId} 重复或使用了连续任务的保留名称。`);
      ids.add(clockId);
      check(time(period) && period > 0 && time(phase) && phase < period,
        `时钟 ${clockId} 的周期须为正，相位须在周期内，两者都须为整数皮秒。`);
      check(Number.isInteger(microstep) && microstep >= 0 && microstep <= 0xffffffff &&
        Number.isInteger(priority) && priority >= -2147483648 && priority <= 2147483647, `时钟 ${clockId} 的微步或优先级无效。`);
    }
  }
  ids.clear();
  for (const { part, clock } of d.blocks) {
    check(controlCapability(part.type)?.standalone, `控制块 ${part.id}（${part.type}）未开放内置控制执行。`);
    check(part.id !== 'self' && !ids.has(part.id), `控制块 ${part.id} 的标识重复或为保留名称。`);
    ids.add(part.id);
    check(d.continuous || d.clocks[clock], `请为 ${part.id} 选择时钟。`);
  }
  check(d.ports.some(p => p.direction === 'output'), '请声明至少一个输出端口。');
  ids.clear();
  for (const p of d.ports) {
    identifier(p.portId, '端口标识');
    check(!ids.has(p.portId), `端口 ${p.portId} 重复，请更换标识。`);
    ids.add(p.portId);
    check(['input', 'output'].includes(p.direction) && p.kind === 'signal' && p.width === 1 && p.dtype === 'double' &&
      templateUnits.includes(p.unit), `端口 ${p.portId} 须为具有有效单位的双精度标量信号。`);
  }
  if (!d.continuous) return;
  const { part } = d.blocks[0];
  check(d.blocks.length === 1 && ['PI', 'StateSpace'].includes(part.type) && d.ports.length === 2 &&
    d.ports.every(p => p.unit === 'V') && d.ports.some(p => p.direction === 'input'),
  '连续模板需要一个线性 PI 或一阶状态空间块、一个输入和一个输出，端口单位均为 V。');
  check(!part.method && !part.realization && (!part.domain || part.domain === 'continuous') &&
    !['bias', 'min', 'max', 'lowerLimit', 'upperLimit'].some(k => k in part),
  '连续模板不能包含偏置、限幅、离散模型或离散化方法。');
  if (part.type === 'StateSpace' && Array.isArray(part.a)) {
    check(part.a.length === 1 && part.a[0].length === 1, '连续模板只支持一阶状态空间块。');
  }
}

// 模板输入跟随接收块的任务；模板输出跟随源块。跨速率只在块间使用。
// 输出单位由外露端口约束，输入单位沿真实接线传播，允许增益和调节器转换单位。
export function buildTemplate(d: Template): SchematicDocument {
  checkTemplate(d);
  const tags = d.original.view?.networkTags;
  if (tags?.issue) throw new Error(tags.issue);
  if (tags?.ports.some(id => !d.ports.some(p => p.key === id && p.portId === id))) {
    throw new Error('对外标签的端口标识已改变，请在画布上修改标签，以免上一级接线失效。');
  }
  const blocks = new Map(d.blocks.map(b => [b.part.id, b]));
  const ports = new Map(d.ports.map(p => [p.key, p]));
  const tasks = new Map<string, string>();
  const outputs = new Map<string, string>();
  const targets = new Set<string>();
  const source = (p: Pin) => p.componentId && blocks.get(p.componentId);
  const boundary = (p: Pin) => p.componentId ? undefined : ports.get(p.portId);
  const clockId = (b: Template['blocks'][number]) => d.continuous ? 'continuous' : d.clocks[b.clock].clockId;
  const endpoint = (p: Pin) => p.componentId ? p : { portId: ports.get(p.portId)!.portId };
  const controlLinks = d.links.map(link => {
    const { from, to } = link;
    const a = source(from), b = source(to);
    const input = boundary(from), output = boundary(to);
    const dest = b ? b.part.id + '.' + to.portId : output?.portId;
    check(a ? (controlCapability(a.part.type)!.outputs as string[]).includes(from.portId) : input?.direction === 'input',
      `${dest} 的来源无效，请重新选择。`);
    const cap = b && controlCapability(b.part.type);
    check(b && b.part.type === 'Scope' ? isScopeInput(b.part, to.portId)
      : b && b.part.type === 'Sum' ? (isSumInput(b.part, to.portId) || Boolean(cap && [...cap.inputs, ...cap.optionalInputs].includes(to.portId)))
      : cap ? [...cap.inputs, ...cap.optionalInputs].includes(to.portId) : output?.direction === 'output' && a,
      `目标 ${to.componentId ?? '模板'}.${to.portId} 不存在或方向不符。`);
    const key = pinValue(d, to);
    check(!targets.has(key), `${dest} 存在多个来源，请重新选择。`);
    targets.add(key);
    const port = input ?? output, peer = a || b;
    if (port && peer) {
      const task = clockId(peer);
      check(!tasks.has(port.key) || tasks.get(port.key) === task,
        `输入 ${port.portId} 连接了多个时钟。请先用同任务块接收，再跨速率传输。`);
      check(d.continuous || !d.clocks[peer.clock].phase, `外部端口 ${port.portId} 需要零相位任务。`);
      tasks.set(port.key, task);
      if (output) {
        check(!outputs.has(peer.part.id) || outputs.get(peer.part.id) === port.unit, `${peer.part.id} 的输出连接了不同单位的端口。`);
        outputs.set(peer.part.id, port.unit);
      }
    }
    const transfer = rateRule(d, link);
    if (transfer?.kind === 'decimate' && a && b) {
      const ratio = d.clocks[b.clock].period / d.clocks[a.clock].period;
      check(Math.round(ratio) >= 2 && Math.abs(ratio - Math.round(ratio)) <= 4 * Number.EPSILON * ratio,
        `${dest} 的抽取需要整数周期比，请检查时钟。`);
      check(Number.isInteger(transfer.phase) && transfer.phase >= 0 && transfer.phase < Math.round(ratio) &&
        ['none', 'boxcar'].includes(transfer.filter), `${dest} 的抽取相位应在 0 至 ${Math.round(ratio) - 1} 之间，并指定滤波方式。`);
    }
    const next: Edge = { ...link, from: endpoint(from), to: endpoint(to) };
    if (transfer) next.transfer = transfer;
    else delete next.transfer;
    return next;
  });
  const incoming = new Map<string, Edge[]>();
  for (const edge of controlLinks) {
    const id = edge.to.componentId;
    if (id) {
      const row = incoming.get(id) ?? [];
      row.push(edge);
      incoming.set(id, row);
    }
  }
  const outputUnit = (id: string) => outputs.get(id) ?? blocks.get(id)!.unit;
  const components = d.blocks.map(b => {
    const { part } = b, id = part.id, cap = controlCapability(part.type)!;
    const row = incoming.get(id) ?? [];
    for (const p of cap.inputs) check(row.some(e => e.to.portId === p), `请连接必需输入 ${id}.${p}。`);
    check(!d.continuous || (row.length === 1 && row[0].to.portId === 'in'), '连续控制只允许连接线性块的输入与输出。');
    const result: ComponentDecl & { clockId: string } = { ...part, clockId: clockId(b) };
    const descriptors = new Map((part.ports ?? []).map(p => [p.portId, { ...p, clockId: result.clockId }]));
    const declare = (portId: string, direction: 'input' | 'output', u: string) => {
      check(templateUnits.includes(u), `${id}.${portId} 的单位不受支持。`);
      if (part.type === 'BuckAveragePlant') check(u === defaultUnit(part, portId), `${id} 需要无量纲占空比输入和电压输出。`);
      const old = descriptors.get(portId);
      if (!old && unit(part.unit ?? defaultUnit(part, portId)) === u) return;
      descriptors.set(portId, {
        portId, name: old?.name || portId, direction, unit: u, clockId: result.clockId,
        kind: 'signal', dtype: 'double', width: 1,
      });
    };
    for (const { from, to } of row) {
      const u = from.componentId ? outputUnit(from.componentId) : d.ports.find(p => p.portId === from.portId)!.unit;
      declare(to.portId, 'input', u);
    }
    for (const p of cap.outputs) declare(p, 'output', outputUnit(id));
    if (descriptors.size) result.ports = [...descriptors.values()];
    if (part.type === 'Sum' && Array.isArray(part.signs) && !part.weights) {
      result.weights = Object.fromEntries(part.signs.map((n, i) => ['in' + (i + 1), n]));
      delete result.signs;
    }
    return result;
  });
  const declared = d.ports.map(({ key, ...p }) => {
    const clockId = tasks.get(key);
    check(clockId, `模板端口 ${p.portId} 尚未接到控制块。`);
    const port = { ...p, name: p.name.trim() || p.portId, clockId };
    if (p.direction === 'output') {
      const link = wire(d, { portId: key })!;
      port.directInputs = directInputPorts(link.from.componentId!, d.ports, id => blocks.get(id)?.part, incoming);
    }
    return port;
  });
  const options = new Map(candidates(d));
  const parameters = d.exposed.map(parameterId => {
    const old = d.original.parameters?.find(p => p.parameterId === parameterId);
    const items = options.get(parameterId);
    check(items || old, `找不到可覆盖的标量参数 ${parameterId}。`);
    return old ?? { parameterId, default: items![0].value, unit: '1', visible: true, structural: false };
  });
  const next = { ...d.original, projectId: d.project, clocks: d.continuous ? [] : d.clocks,
    parameters, ports: declared, components, controlLinks };
  if (tags && next.view) {
    const names = new Map(declared.map(p => [p.portId, p.name]));
    next.view = { ...next.view, networkTags: { ...tags, components: tags.components.map(c =>
      tags.ports.includes(c.id) ? { ...c, tagName: names.get(c.id) } : c) } };
  }
  delete next.experiment;
  return next;
}
