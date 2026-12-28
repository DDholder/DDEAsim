import { describe, expect, it } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import {
  createAddComponentCommand, createAddConnectionCommand, createEmptyDocument, createRemoveComponentCommand,
  createRemoveConnectionCommand, createUpdateComponentPropsCommand, resolveAllPortsInDocument, validateCircuitDomain,
  copySelection, planPaste,
  type CanvasCommand, type ComponentDecl, type SchematicDocument,
} from '@ddea/canvas';
import { circuitTarget } from '../src/circuitExperiment.js';
import { attachCircuit, makeCircuitTemplate, readCircuitInterface } from '../src/components/CircuitHierarchy.js';
import { NetworkTagEditor } from '../src/components/NetworkTagEditor.js';
import { buildTemplate, templateDraft } from '../src/controlTemplateModel.js';
import { addJointInstance, jointDiagram, readJointInterface, startJoint } from '../src/coupling.js';
import { incompleteWiring, instrumentCommand, instrumentDiagram, scopeSignalIds } from '../src/measurements.js';
import { circuitInterfaces, projectNetworkTags, withNetworkTags } from '../src/networkTags.js';

const pin = (instanceId: string, portId: string) => ({ instanceId, portId });
const wire = (id: string, a: string, b: string, source = 'out', target = 'in') =>
  createAddConnectionCommand({ id, from: pin(a, source), to: pin(b, target) });
const part = (id: string, type: string, values: Partial<ComponentDecl> = {}) =>
  createAddComponentCommand({ id, type, ...values });
const tag = (id: string, type: string, tagName: string) => part(id, type, { tagName });
const rename = (id: string, tagName: string) => createUpdateComponentPropsCommand(id, { tagName });
const reopen = (doc: SchematicDocument): SchematicDocument => JSON.parse(JSON.stringify(doc));
const display = (doc: SchematicDocument) => projectNetworkTags(instrumentDiagram(doc));
const circuit = () => circuitTarget(createEmptyDocument('circuit'));
const edit = (doc: SchematicDocument, ...commands: CanvasCommand[]) =>
  commands.reduce((current, command) => instrumentCommand(current, withNetworkTags(command)).apply(current), doc);

describe('同层飞线', () => {
  it('复制一组收发端时自动配成新的本地信号，单独复制接收端保持订阅', () => {
    const doc = edit(createEmptyDocument('control'), part('s', 'Constant'), part('g', 'Gain'),
      tag('send', 'Goto', '参考'), tag('recv', 'From', '参考'), wire('a', 's', 'send'), wire('b', 'recv', 'g'));
    const view = display(doc);
    const clone = (ids: string[]) => display(edit(doc, planPaste(view, copySelection(view, ids), { x: 40, y: 40 }).command));
    const both = clone(['send', 'recv', 's', 'g']);
    expect(both.components?.filter(c => c.type === 'Goto').map(c => c.tagName)).toEqual(['参考', '参考_1']);
    expect(both.components?.filter(c => c.type === 'From').map(c => c.tagName)).toEqual(['参考', '参考_1']);
    expect(clone(['recv']).components?.filter(c => c.type === 'From').map(c => c.tagName)).toEqual(['参考', '参考']);
  });

  it('一发多收，编译为真实驱动的直接接线，画布只保留局部短线，改名可断开和重连', () => {
    const doc = reopen(edit({ ...createEmptyDocument('control'), controlLinks: [] },
      part('S', 'Constant', { value: 2 }), part('a', 'Gain'), part('b', 'Gain'),
      tag('send', 'Goto', '参考'), tag('x', 'From', '参考'), tag('y', 'From', '参考'),
      wire('one', 'S', 'send'), wire('two', 'x', 'a'), wire('three', 'y', 'b')));
    expect(doc.components?.map(c => c.id)).toEqual(['S', 'a', 'b']);
    expect(doc.controlLinks).toMatchObject(['a', 'b'].map(componentId => ({
      from: { componentId: 'S', portId: 'out' }, to: { componentId, portId: 'in' },
    })));
    const diagram = display(doc);
    expect(diagram.connections?.map(c => c.id)).toEqual(['one', 'two', 'three']);
    expect(diagram.components?.filter(c => c.type === 'From')).toHaveLength(2);
    const html = renderToStaticMarkup(<NetworkTagEditor document={diagram}
      part={diagram.components!.find(c => c.id === 'send')!} execute={() => {}} />);
    expect(html).toContain('data-testid="network-tag-apply"');
    expect(html).toContain('x、y');
    const changed = edit(doc, rename('x', '备用'));
    expect(changed.controlLinks).toHaveLength(1);
    expect(incompleteWiring(changed)).toContain('备用');
    expect(edit(changed, rename('x', '参考')).controlLinks).toHaveLength(2);
    expect(() => edit(doc, tag('extra', 'Goto', '参考'))).toThrow('已存在发送端');
    expect(edit(doc, createRemoveComponentCommand('send')).controlLinks).toEqual([]);
  });

  it('飞线循环和端口不一致均有诊断，不能向求解器传入无效接线', () => {
    const cycle = edit(createEmptyDocument('control'), tag('x', 'Goto', '循环'),
      tag('y', 'From', '循环'), wire('return', 'y', 'x'));
    expect(incompleteWiring(cycle)).toContain('循环');
    const mismatch = edit({ ...createEmptyDocument('control'), controlLinks: [] }, part('t', 'Clock'), part('b', 'Gain'),
      tag('send', 'Goto', '时刻'), tag('x', 'From', '时刻'), wire('send-t', 't', 'send'), wire('gain', 'x', 'b'));
    expect(incompleteWiring(mismatch)).toContain('单位');
    expect(mismatch.connections).toEqual([]);
  });

  it('电压表经飞线接入示波器，重开后仍按真实节点取样', () => {
    const doc = reopen(edit(circuit(), part('r', 'R', { p: 'tap', n: '0', value: 1 }),
      part('meter', 'MeasurementProbe'), part('scope', 'Scope'),
      wire('pos', 'r', 'meter', 'p', 'p'), wire('neg', 'r', 'meter', 'n', 'n'),
      tag('send', 'Goto', '负载电压'), tag('recv', 'From', '负载电压'),
      wire('send-wire', 'meter', 'send'), wire('view-wire', 'recv', 'scope', 'out', 'in1')));
    expect(scopeSignalIds(doc, 'scope')).toEqual(['V["tap","0"]']);
    expect(display(doc).connections?.map(w => w.id)).toEqual(['pos', 'neg', 'send-wire', 'view-wire']);
  });

  it('电气标签合并已有网络的全部支路。改名、拆线、删除和撤销均还原原始节点', () => {
    const doc = reopen(edit(circuit(), part('v', 'Voltage', { p: 'a', n: '0', value: 12 }),
      part('r', 'R', { p: 'b', n: '0', value: 10 }), part('c', 'C', { p: 'b', n: '0', value: 1e-6 }),
      tag('left', 'NetLabel', '母线'), tag('right', 'NetLabel', '母线'),
      wire('source', 'left', 'v', 'node', 'p'), wire('load', 'r', 'right', 'p', 'node')));
    const nodes = (d: SchematicDocument) => d.components?.map(c => c.p);
    expect(nodes(doc)).toEqual(['a', 'a', 'a']);
    expect(nodes(display(doc))?.slice(0, 3)).toEqual(['a', 'b', 'b']);
    const actual = validateCircuitDomain(doc), visible = validateCircuitDomain(display(doc));
    expect(actual.terminalToNet['v.p']).toBe(actual.terminalToNet['r.p']);
    expect(visible.terminalToNet['v.p']).not.toBe(visible.terminalToNet['r.p']);
    expect(nodes(edit(doc, rename('right', '另一路')))).toEqual(['a', 'b', 'b']);
    expect(nodes(edit(doc, createRemoveConnectionCommand('load')))).toEqual(['a', 'b', 'b']);
    const command = instrumentCommand(doc, withNetworkTags(createRemoveComponentCommand('left')));
    const next = command.apply(doc);
    expect(nodes(next)).toEqual(['a', 'b', 'b']);
    expect(command.revert(next)).toEqual(doc);
  });

  it('先接同名标签再增加实体支路，改名后支路只留在原来的标签一侧', () => {
    const doc = edit(circuit(), part('v', 'Voltage', { p: 'bus', n: '0', value: 10 }),
      part('r', 'R', { n: '0', value: 1000 }), part('c', 'C', { n: '0', value: 1e-6 }),
      tag('a', 'NetLabel', '母线'), tag('b', 'NetLabel', '母线'),
      wire('left', 'r', 'a', 'p', 'node'), wire('right', 'c', 'b', 'p', 'node'),
      wire('direct', 'v', 'r', 'p', 'p'));
    expect(doc.components?.map(c => c.p)).toEqual(['bus', 'bus', 'bus']);
    const changed = edit(reopen(doc), rename('b', '另一组'));
    expect(changed.components?.map(c => c.p)).toEqual(['bus', 'bus', 'net_1']);
    const disconnected = edit(doc, createRemoveConnectionCommand('direct'));
    expect(disconnected.components?.map(c => c.p)).toEqual(['bus', 'net_1', 'net_1']);
  });
});

describe('对外标签', () => {
  it('对外信号标签生成模板输入输出，两个上级实例可以单独连接不同的根端口', () => {
    const doc = edit(createEmptyDocument('control', 'controller'), part('g', 'Gain', { gain: 2 }),
      tag('in1', 'SignalInput', '参考值'), tag('out1', 'SignalOutput', '命令'),
      wire('input', 'in1', 'g'), wire('output', 'g', 'out1'));
    expect(doc.ports.map(p => p.name)).toEqual(['参考值', '命令']);
    expect(display(doc).ports).toEqual([]);
    const child = buildTemplate(templateDraft(doc));
    expect(child.ports[1].directInputs).toEqual(['in1']);
    expect(display(reopen(child)).connections?.map(w => w.id)).toEqual(['input', 'output']);
    const changed = edit(reopen(child), rename('out1', '调节量'));
    expect(changed.ports[1]).toMatchObject({ portId: 'out1', name: '调节量', directInputs: ['in1'] });
    expect(changed.controlLinks).toEqual(child.controlLinks);
    const incompatible = templateDraft(child);
    incompatible.ports[0].portId = 'changed';
    expect(() => buildTemplate(incompatible)).toThrow('接线失效');
    const spec = readJointInterface(JSON.stringify(child));
    const left = addJointInstance(startJoint(circuit()), 'L', 'reg.ddea', spec, true, 'left_');
    const parent = addJointInstance(left, 'R', 'reg.ddea', spec, true, 'right_');
    expect(jointDiagram(parent).instances?.map(i => i.ports?.map(p => p.name)))
      .toEqual([['参考值', '命令'], ['参考值', '命令']]);
    expect(parent.connections?.filter(w => w.to.instanceId === 'R').map(w => w.from.portId)).toEqual(['right_in1']);
    expect(parent.connections?.filter(w => w.to.instanceId === 'L').map(w => w.from.portId)).toEqual(['left_in1']);
  });

  it('对外电气标签直接生成边界绑定。父图按实例区分同名端口，保存后仍可接线和拆线', () => {
    const doc = edit(circuit(), part('r', 'R', { value: 4 }), tag('P', 'NetPort', '正端'),
      tag('N', 'NetPort', '负端'), wire('a', 'P', 'r', 'node', 'p'), wire('b', 'r', 'N', 'n', 'node'));
    const child = makeCircuitTemplate(doc, 'resistor', '', '');
    expect(child.netBindings).toEqual([
      { instanceId: 'self', portId: 'P', node: child.components![0].p },
      { instanceId: 'self', portId: 'N', node: child.components![0].n },
    ]);
    const spec = readCircuitInterface(JSON.stringify(child));
    const changed = edit(reopen(child), rename('P', '正极'));
    expect(changed.ports[0]).toMatchObject({ portId: 'P', name: '正极' });
    expect(changed.netBindings).toEqual(child.netBindings);
    let parent = edit(circuit(), part('v', 'Voltage', { p: 'vin', n: '0', value: 12 }));
    for (const instanceId of ['a', 'b']) {
      parent = attachCircuit(parent, { instanceId, file: 'r.ddec', projectId: 'resistor', parameters: '', bindings: '' },
        undefined, spec);
    }
    const pins = resolveAllPortsInDocument(display(reopen(parent))).filter(p => p.ownerKind === 'instance');
    expect(pins.map(p => p.port.name)).toEqual(['正端', '负端', '正端', '负端']);
    const tree = circuitInterfaces({ ...parent, view: undefined }, {
      instances: [{ kind: 'circuit', path: 'a', ports: ['P', 'N'], projectId: 'resistor', source: 'r.ddec', slot: 1,
        effective: { parameters: {}, fidelity: 'L1' }, probes: [] }],
    });
    expect(tree.instances?.[0].ports?.map(p => p.portId)).toEqual(['P', 'N']);
    const wired = reopen(edit(parent, wire('pos', 'v', 'a', 'p', 'P'), wire('neg', 'b', 'v', 'N', 'n'),
      wire('series', 'a', 'b', 'N', 'P')));
    expect(wired.connections).toEqual([]);
    expect(wired.netBindings).toEqual([
      { instanceId: 'a', portId: 'P', node: 'vin' }, { instanceId: 'b', portId: 'N', node: '0' },
      { instanceId: 'a', portId: 'N', node: 'net_1' }, { instanceId: 'b', portId: 'P', node: 'net_1' },
    ]);
    expect(display(wired).connections).toHaveLength(3);
    const replacement = { instanceId: 'a', file: 'r.ddec', projectId: 'resistor', bindings: '', parameters: '' };
    expect(() => attachCircuit(wired, replacement, 'a', { ...spec, ports: [spec.ports[1]] })).toThrow('未声明的端口');
    expect(attachCircuit(wired, replacement, 'a', readCircuitInterface(JSON.stringify(changed)))
      .view?.instancePorts?.a[0]).toMatchObject({ portId: 'P', name: '正极' });
    const actual = validateCircuitDomain(wired);
    expect(actual.terminalToNet['a.P']).toBe('vin');
    expect(actual.terminalToNet['b.N']).toBe('0');
    expect(actual.terminalToNet['a.N']).toBe(actual.terminalToNet['b.P']);
    expect(edit(wired, createRemoveConnectionCommand('series')).netBindings).toHaveLength(2);
  });
});
