import { explicitController, wiredFixture } from './wiredFixture.js';
import { describe, expect, it } from 'vitest';
import { buildCircuitScene } from '../src/circuitScene.js';
import { buildScopeWiring } from '../src/scopeWiring.js';
import { buildBasePaths } from '../src/wireMove.js';
import { routeClear } from '../src/routeGeometry.js';
import { editSegment, reconnectSegment } from '../src/wireSegments.js';
import {
  buckStage, createAddConnectionCommand, createEmptyDocument, createRemoveConnectionCommand, ensureDocumentView,
  findWorldPortForEndpoint, getConnectionId, getDocumentObstacleRects, hitTestDocument, resolveAllWorldPorts, resolveComponentPorts, validateCircuitDomain, validateControlDomain,
  isPwmTerminal, isNumericSource, SIGNAL_SOURCE_TYPES,
  type Point, type SchematicDocument,
} from '../src/index.js';

const ep = (instanceId: string, portId: string) => ({ instanceId, portId });
const scope = { id: 'scope', type: 'Scope' };
const constant = { id: 'dc', type: 'Constant', value: 0.5 };
const pwm = { id: 'pwm', type: 'PWM', switchFrequency: 100 };
function setup(doc: SchematicDocument, paths = new Map<string, Point[]>()) {
  const ports = resolveAllWorldPorts(doc);
  const scene = doc.kind === 'circuit' ? buildCircuitScene(doc, validateCircuitDomain(doc), ports, paths) : undefined;
  const pin = (owner: string, id: string) => findWorldPortForEndpoint(ports, ep(owner, id))!;
  return { pin, scene, ...buildScopeWiring(doc, ports, paths, scene) };
}

function variableBuck() {
  const doc = wiredFixture();
  Object.assign(doc.view!.components, {
    step: { x: 820, y: 180, rotation: 180 }, scope: { x: 950, y: 200 },
    dc: { x: 50, y: 380 }, pwm: { x: 200, y: 500 },
  });
  const load = { id: 'load', type: 'VariableResistor', p: 'out', n: '0' };
  doc.components = doc.components!.map(c => c.id === load.id ? load : c);
  doc.components.push({ id: 'step', type: 'Step', initialValue: 12, finalValue: 6, stepTime: 0.005 }, constant, scope, pwm);
  return doc;
}

describe('直接接入已有导线', () => {
  it('示波器位于抽头左下方时，先从主干落点分出，再绕开示波器本体接入左侧引脚', () => {
    const doc = ensureDocumentView({ ...createEmptyDocument('control'),
      components: [constant, scope, { id: 'gain', type: 'Gain', value: 1 }],
      connections: [{ id: 'main', from: ep('dc', 'out'), to: ep('gain', 'in') },
        { id: 'measure', from: ep('dc', 'out'), to: ep('scope', 'in1') }],
    });
    doc.view!.components = { dc: { x: 320, y: 100 }, scope: { x: 260, y: 280 }, gain: { x: 740, y: 100 } };
    const tap = { x: 580, y: 100 };
    doc.view!.wires.measure = { tap, waypoints: [] };
    const { wirePaths, pin, junctions } = setup(doc, buildBasePaths(doc, resolveAllWorldPorts(doc)));
    const branch = wirePaths.get('measure')!;
    expect(junctions.get('measure')).toEqual(tap);
    expect(branch[0]).toEqual(tap);
    expect(branch[1].x).toBe(tap.x);
    expect(branch.at(-1)).toEqual(pin('scope', 'in1').position);
    expect(routeClear(branch, getDocumentObstacleRects(doc))).toBe(true);
  });

  it('通过箭头方向连接发送与接收端，接收端可送示波器，电气标签不能当作信号源', () => {
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'), components: [scope,
      { id: 'meter', type: 'Ammeter' }, { id: 'tx', type: 'Goto', tagName: '电流' },
      { id: 'rx', type: 'From', tagName: '电流' }, { id: 'node', type: 'NetLabel', tagName: '母线' }] });
    const { connect, pin } = setup(doc);
    expect(connect(pin('tx', 'in'), pin('meter', 'out'))).toEqual({
      connection: { from: ep('meter', 'out'), to: ep('tx', 'in') },
    });
    expect(connect(pin('scope', 'in1'), pin('rx', 'out'))).toMatchObject({
      connection: { from: ep('rx', 'out'), to: ep('scope', 'in1') },
    });
    expect(connect(pin('node', 'node'), pin('tx', 'in'))).toHaveProperty('error');
    expect(connect(pin('node', 'node'), pin('meter', 'p'))).toHaveProperty('connection');
  });
  it('电流表沿支路串联，顶部安培输出可双向接示波器，不能代替占空比', () => {
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'),
      components: [scope, pwm, { id: 'A1', type: 'Ammeter' }] });
    const { connect, pin } = setup(doc);
    const input = pin('scope', 'in1'), output = pin('A1', 'out');
    expect(output).toMatchObject({ side: 'top', resolved: { role: 'signal', port: { unit: 'A' } } });
    expect(pin('A1', 'p')).toMatchObject({ side: 'left', resolved: { role: 'terminal' } });
    expect(pin('A1', 'n')).toMatchObject({ side: 'right', resolved: { role: 'terminal' } });
    expect(connect(input, output)).toMatchObject({ connection: { from: ep('A1', 'out'), to: ep('scope', 'in1') } });
    expect(connect(output, input)).toEqual(connect(input, output));
    expect(connect(output, pin('pwm', 'in'))).toHaveProperty('error');
  });

  it('电压表输出可双向点击接入示波器，测量端不能代替数值输出', () => {
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'),
      components: [scope, { id: 'VM', type: 'MeasurementProbe' }] });
    const { connect, pin } = setup(doc);
    const input = pin('scope', 'in1'), output = pin('VM', 'out');
    expect(connect(input, output)).toMatchObject({ connection: { from: ep('VM', 'out'), to: ep('scope', 'in1') } });
    expect(connect(output, input)).toEqual(connect(input, output));
    for (const port of ['p', 'n']) expect(connect(pin('VM', port), input)).toHaveProperty('error');
  });

  it('不同电网的交叉点不能误接，移开后只接到选中的一条线', () => {
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'),
      components: ['A','B','C'].map(id => ({ id, type: 'R', value: 10 })),
      connections: [ { id: 'a', from: ep('A','n'), to: ep('B','n') },
        { id: 'b', from: ep('A','p'), to: ep('B','p') } ] });
    const { branch, pin } = setup(doc, new Map([
      ['a', [{ x: 80, y: 120 }, { x: 180, y: 120 }]],
      ['b', [{ x: 130, y: 60 }, { x: 130, y: 180 }]],
    ]));
    expect(branch(pin('C','p'), { x: 130, y: 120 }, 7)).toHaveProperty('error');
    expect(branch(pin('C','p'), { x: 135, y: 121 }, 7)).toMatchObject({
      connection: { from: ep('A','n'), to: ep('C','p') }, tap: { x: 135, y: 120 },
    });
  });

  it('从已有电气线接入并再次分支，移动、断线、撤销后以真实端子决定连通关系', () => {
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'),
      components: ['A','B','C','D'].map(id => ({ id, type: 'R', value: 12 })),
      connections: [{ id: 'main', from: ep('A','n'), to: ep('B','p') }] });
    doc.view!.components.C = { x: 210, y: 300, rotation: 90 };
    const paths = new Map([['main', [{ x: 164, y: 120 }, { x: 276, y: 120 }]]]);
    const before = setup(doc, paths);
    expect(before.branch(before.pin('B','p'), { x: 210, y: 120 }, 7)).toHaveProperty('error');
    const first = before.branch(before.pin('C','p'), { x: 210, y: 124 }, 7);
    if ('error' in first) throw Error(first.error);
    expect(first).toEqual({ connection: { from: ep('A','n'), to: ep('C','p') }, tap: { x: 210, y: 120 } });
    const added = createAddConnectionCommand(first.connection, undefined, first.tap).apply(doc);
    const id = added.connections!.at(-1)!.id!;
    const next = setup(added, paths);
    expect(next.junctions.get(id)).toEqual(first.tap);
    const left = next.electricalAt({ x: 180, y: 120 }, 5)!.target;
    const right = next.electricalAt({ x: 240, y: 120 }, 5)!.target;
    expect(left.key).not.toBe(right.key);
    const cut = editSegment(left.graph, left.key).apply(added);
    const parts = validateCircuitDomain(cut).terminalToNet;
    expect(parts['A.n']).not.toBe(parts['B.p']);
    expect(parts['C.p']).toBe(parts['B.p']);
    const split = setup(cut, paths);
    expect(split.electricalAt({ x: 180, y: 120 }, 5)).toBeUndefined();
    expect(split.electricalAt({ x: 240, y: 120 }, 5)?.target.key).toBe(right.key);
    expect(split.electricalAt({ x: 210, y: 180 }, 5)?.target.key).toBe(id);
    expect(reconnectSegment(cut.view!.openNets!, ep('C','p'), ep('A','n'))!.apply(cut)).toEqual(added);
    const rerouted = createAddConnectionCommand({ from: ep('A','n'), to: ep('D','p') }).apply(cut);
    const revised = validateCircuitDomain(rerouted).terminalToNet;
    expect(revised['A.n']).toBe(revised['D.p']);
    expect(revised['B.p']).toBe(revised['C.p']);
    expect(revised['A.n']).not.toBe(revised['B.p']);
    const second = next.branch(next.pin('D','p'), { x: 211, y: 180 }, 7);
    if ('error' in second) throw Error(second.error);
    const again = createAddConnectionCommand(second.connection, undefined, second.tap).apply(added);
    const saved = setup(JSON.parse(JSON.stringify(again)), paths);
    expect(saved.junctions.get(again.connections!.at(-1)!.id!)).toEqual({ x: 210, y: 180 });
    const nets = validateCircuitDomain(again).terminalToNet;
    expect(nets['D.p']).toBe(nets['A.n']);
    paths.set('main', [{ x: 164, y: 95 }, { x: 276, y: 95 }]);
    expect(setup(again, paths).wirePaths.get(id)?.[0]).toEqual({ x: 210, y: 95 });
    const remove = createRemoveConnectionCommand('main');
    const detached = remove.apply(added);
    expect(setup(detached).junctions.size).toBe(0);
    expect(remove.revert(detached)).toEqual(added);
  });

  it('电气和数值导线不能混接，数值输入可以共用原输出，不能并接另一个输出', () => {
    const doc = ensureDocumentView(variableBuck());
    doc.connections!.push({ id: 'value', from: ep('dc','out'), to: ep('load','resistance') });
    // 既有信号段在阶跃源本体下方，抽头和输入端之间存在合法路径。
    const paths = new Map([['value', [{ x: 800, y: 230 }, { x: 880, y: 230 }]]]);
    const { branch, pin } = setup(doc, paths);
    const at = { x: 850, y: 231 };
    expect(branch(pin('step','out'), at, 7)).toHaveProperty('error');
    expect(branch(pin('load','p'), at, 7)).toHaveProperty('error');
    expect(branch(pin('pwm','in'), { x: 600, y: 100 }, 7)).toHaveProperty('error');
    const result = branch(pin('pwm','in'), at, 7);
    if ('error' in result) throw Error(result.error);
    expect(result.connection).toEqual({ from: ep('dc','out'), to: ep('pwm','in') });
    const added = createAddConnectionCommand(result.connection, undefined, result.tap).apply(doc);
    const linked = setup(added, paths), id = added.connections!.at(-1)!.id!;
    expect(linked.junctions.get(id)).toEqual({ x: 850, y: 230 });
    expect(linked.wirePaths.get(id)?.[0]).toEqual({ x: 850, y: 230 });
    expect(linked.wirePaths.get(id)?.at(-1)).toEqual(pin('pwm', 'in').position);
  });
});

describe('可变电阻的显式阻值信号', () => {
  it.each(['step', 'dc'])('从 %s 或阻值端起线，电气端子和示波器测量不受接线、删除与撤销影响', source => {
    const doc = ensureDocumentView(variableBuck());
    const { pin, connect } = setup(doc);
    expect(pin('load', 'p')).toMatchObject({ position: { x: 660, y: 136 }, side: 'top' });
    expect(pin('load', 'n')).toMatchObject({ position: { x: 660, y: 224 }, side: 'bottom' });
    const input = pin('load', 'resistance'), output = pin(source, 'out');
    expect(input).toMatchObject({ position: { x: 700, y: 180 }, side: 'right',
      resolved: { port: { kind: 'signal', direction: 'input', dtype: 'double', width: 1, unit: 'Ω' } } });
    const wire = { from: ep(source, 'out'), to: ep('load', 'resistance') };
    expect(connect(input, output)).toEqual({ connection: wire });
    expect(connect(output, input)).toEqual({ connection: wire });
    const before = validateCircuitDomain(doc);
    expect(before.diagnostics.map(d => d.code)).toEqual(['circuit.missing_resistance_source']);
    const next = createAddConnectionCommand(wire).apply(doc);
    const validation = validateCircuitDomain(next);
    expect(validation.valid).toBe(true);
    expect(validation.nets).toEqual(before.nets);
    expect(validation.terminalToNet['load.resistance']).toBeUndefined();
    const connected = setup(next);
    expect(connected.connect(input, pin(source === 'dc' ? 'step' : 'dc', 'out'))).toHaveProperty('error');
    expect(connected.connect(input, pin('scope', 'in1'))).toMatchObject({ connection: { from: wire.from } });
    const remove = createRemoveConnectionCommand(next.connections!.at(-1)!.id!);
    const detached = remove.apply(next);
    expect(validateCircuitDomain(detached)).toEqual(before);
    expect(remove.revert(detached)).toEqual(next);
  });

  it('未展开的原生信号可由标识引用，展开后必须实际接线', () => {
    const doc = variableBuck();
    const step = doc.components!.find(c => c.id === 'step')!;
    doc.components!.find(c => c.id === 'load')!.resistanceSource = step.id;
    doc.experiment = { ...doc.experiment, signals: [step] };
    const native = { ...doc, components: doc.components!.filter(c => c !== step) };
    expect(validateCircuitDomain(native).valid).toBe(true);
    expect(validateCircuitDomain(doc).diagnostics.map(d => d.code)).toEqual(['circuit.missing_resistance_source']);
    expect(validateCircuitDomain({ ...native, experiment: {} }).valid).toBe(false);
  });

  it('不再推断采样，删除阻值线不丢弃并联支路端子布局', () => {
    const doc = variableBuck();
    doc.components!.push({ id: 'R2', type: 'R', p: 'out', n: '0', value: 8 });
    doc.connections!.push({ id: 'step-line', from: ep('step', 'out'), to: ep('load', 'resistance') });
    const diagram = ensureDocumentView(doc);
    const links = [{ id: 'branch', from: ep('R2', 'p'), to: ep('load', 'p') }];
    diagram.view!.terminalLinks = links;
    diagram.view!.components.step = { x: 820, y: 180, rotation: 180 };
    const path = [{ x: 772, y: 180 }, { x: 700, y: 180 }];
    const { wirePaths, scene } = setup(diagram, new Map([['step-line', path]]));
    expect(wirePaths.get('step-line')).toEqual(path);
    expect(scene?.sampleCount).toBe(0);
    const next = createRemoveConnectionCommand('step-line').apply(ensureDocumentView(diagram));
    expect(next.view!.terminalLinks).toEqual(links);
    expect(next.view!.terminalLinks).not.toBe(links);
  });

  it('拒绝错误信号源、物理端直连、重复驱动与方向颠倒，均不改变物理网络', () => {
    const doc = ensureDocumentView(variableBuck());
    const { pin, connect } = setup(doc);
    const input = pin('load', 'resistance');
    for (const other of [pin('load', 'p'), pin('C1', 'n'), pin('pwm', 'out'), pin('pwm', 'in'), pin('Q1', 'drive')]) {
      expect(connect(input, other)).toHaveProperty('error');
      expect(connect(other, input)).toHaveProperty('error');
    }
    expect(connect(pin('step', 'out'), pin('load', 'n'))).toHaveProperty('error');
    const to = ep('load', 'resistance');
    const numerical = { from: ep('self', 'duty'), to };
    expect(connect(input, pin('self', 'duty'))).toEqual({ connection: numerical });
    expect(validateCircuitDomain(createAddConnectionCommand(numerical).apply(doc)).valid).toBe(true);
    const invalid = validateCircuitDomain({ ...doc, connections: [...doc.connections!,
      { from: ep('step', 'out'), to }, { from: ep('dc', 'out'), to }, { from: ep('pwm', 'out'), to },
      { from: ep('load', 'n'), to }, { from: to, to: ep('step', 'out') },
    ] });
    expect(invalid.diagnostics.map(d => d.code)).toEqual(expect.arrayContaining([
      'connection.drivers', 'circuit.resistance_source', 'connection.kind', 'connection.direction',
    ]));
    expect(invalid.nets).toEqual(validateCircuitDomain(doc).nets);
  });

  it('并联支路与反接负载不再隐式提供物理到信号的直连', () => {
    const doc = variableBuck();
    const coil = { id: 'L2', type: 'L', p: 'sw', n: '', value: 1e-4 };
    doc.components!.unshift({ id: 'extra', type: 'R', p: 'out', n: '0', value: 6 },
      coil, { id: 'C2', type: 'C', p: 'out', n: '0', value: 1e-4 });
    expect(buckStage(doc)?.coil.id).toBe('L1');
    coil.n = 'other';
    expect(buckStage(doc)).toBeUndefined();
    coil.n = 'out';
    expect(buckStage(doc)).toMatchObject({ load: { id: 'load' }, loadPort: 'p' });
    const load = doc.components!.find(c => c.id === 'load')!;
    Object.assign(load, { p: '0', n: 'out' });
    expect(buckStage(doc)).toMatchObject({ load: { id: 'load' }, loadPort: 'n' });
    doc.connections!.push({ from: ep('step', 'out'), to: ep('load', 'resistance') });
    const diagram = ensureDocumentView(doc);
    const { pin, connect, scene } = setup(diagram);
    expect(validateCircuitDomain(diagram).diagnostics).toEqual([]);
    expect(scene!.sampleCount).toBe(0);
    const invalid = createAddConnectionCommand({ from: ep('load', 'n'), to: ep('self', 'vout') }).apply(diagram);
    expect(validateCircuitDomain(invalid).diagnostics.some(d => d.code === 'connection.kind')).toBe(true);
    expect(connect(pin('C1', 'p'), pin('self', 'vout'))).toHaveProperty('error');
    expect(connect(pin('load', 'p'), pin('self', 'vout'))).toHaveProperty('error');
    load.id = 'other';
    expect(buckStage(doc)).toMatchObject({ load: { id: 'extra' }, loadPort: 'p' });
    doc.experiment!.step = { component: load.id, time: 0.005, value: 6 };
    expect(buckStage(doc)).toMatchObject({ load: { id: 'other' }, loadPort: 'n' });
    doc.components!.shift();
    expect(buckStage(doc)).toMatchObject({ load: { id: 'other' }, loadPort: 'n' });
  });
});

describe('电气与数值端口', () => {
  it.each(SIGNAL_SOURCE_TYPES)('%s 的数值输出可同时接多个 PWM 和阻值输入', type => {
    const doc = variableBuck();
    doc.components!.push({ id: 'src', type }, { ...pwm, id: 'BuckPWM' });
    const diagram = ensureDocumentView(doc);
    const { pin, connect } = setup(diagram);
    const out = pin('src', 'out');
    expect(out.resolved).toMatchObject({ domain: 'numeric', role: 'signal', port: { kind: 'signal', direction: 'output' } });
    expect(isNumericSource(type)).toBe(true);
    const before = validateCircuitDomain(diagram);
    for (const [owner, id] of [['BuckPWM', 'in'], ['pwm', 'in'], ['load', 'resistance']]) {
      const target = pin(owner, id);
      const wire = { from: ep('src', 'out'), to: ep(owner, id) };
      expect(target.resolved.domain).toBe('numeric');
      expect(connect(target, out)).toEqual({ connection: wire });
      expect(connect(out, target)).toEqual({ connection: wire });
      diagram.connections!.push(wire);
    }
    const after = validateCircuitDomain(diagram);
    expect(after.diagnostics).toEqual([]);
    expect(after.nets).toEqual(before.nets);
    expect(connect(pin('Q1', 'drive'), out)).toHaveProperty('error');
  });

  it.each(['IGBT', 'Switch', 'MOSFET'])('库 PWM 两端可接入 %s 及任意电气端子，空闲调制器不产生孤岛', type => {
    const doc = variableBuck();
    doc.components!.find(c => c.id === 'Q1')!.type = type;
    doc.components!.push({ ...pwm, id: 'BuckPWM' });
    doc.connections!.push({ from: ep('step', 'out'), to: ep('load', 'resistance') },
      { from: ep('dc', 'out'), to: ep('BuckPWM', 'in') },
      { from: ep('BuckPWM', 'out'), to: ep('Q1', 'drive') },
      { from: ep('BuckPWM', 'ref'), to: ep('Q1', 'n') });
    const diagram = ensureDocumentView(doc);
    const before = validateCircuitDomain(diagram);
    const { pin, connect } = setup(diagram);
    const gate = pin('Q1', 'drive'), pulse = pin('pwm', 'out');
    expect(isPwmTerminal('PWM', 'out')).toBe(true);
    expect(isPwmTerminal('PWM', 'ref')).toBe(true);
    expect(isNumericSource('PWM')).toBe(false);
    expect(before.valid).toBe(true);
    expect(before.terminalToNet['pwm.out']).toBeUndefined();
    for (const p of [gate, pulse, pin('pwm', 'ref'), pin('BuckPWM', 'out'), pin('BuckPWM', 'ref')]) {
      expect(p.resolved).toMatchObject({ domain: 'electrical', role: 'terminal', port: { kind: 'physical', direction: 'inout', unit: 'V' } });
      expect(connect(p, pin('Q1', 'p'))).toHaveProperty('connection');
      expect(connect(pin('load', 'n'), p)).toHaveProperty('connection');
      expect(connect(p, pin('pwm', 'in'))).toHaveProperty('error');
      expect(connect(p, pin('load', 'resistance'))).toHaveProperty('error');
    }
    const drive = { from: ep('pwm', 'out'), to: ep('Q1', 'drive') };
    const ref = { from: ep('pwm', 'ref'), to: ep('Q1', 'n') };
    const input = { from: ep('self', 'duty'), to: ep('pwm', 'in') };
    expect(connect(gate, pulse)).toEqual({ connection: drive });
    expect(connect(pulse, gate)).toEqual({ connection: drive });
    expect(connect(pin('pwm', 'in'), pin('self', 'duty'))).toEqual({ connection: input });
    expect(connect(pin('Q1', 'n'), pin('pwm', 'ref'))).toEqual({ connection: ref });
    const single = createAddConnectionCommand(drive).apply(diagram);
    expect(validateCircuitDomain(single).diagnostics.map(d => d.code)).toEqual(['circuit.floating_terminal']);
    const parallel = createAddConnectionCommand(ref).apply(single);
    expect(validateCircuitDomain(parallel).diagnostics.map(d => d.code)).toEqual(['circuit.voltage_loop']);
    diagram.connections!.splice(-2, 2, { ...drive, id: 'new-gate' }, { ...ref, id: 'new-ref' }, input);
    const next = setup(diagram);
    expect(next.scene?.driveCount).toBe(1);
    expect(next.wirePaths.get('new-gate')?.[0]).toEqual(pulse.position);
    expect(next.wirePaths.get('new-gate')?.at(-1)).toEqual(gate.position);
    expect(next.connect(gate, pin('scope', 'in1'))).toMatchObject({ connection: { from: drive.to } });
    expect(next.connect(pulse, pin('scope', 'in2'))).toMatchObject({ connection: { from: drive.from } });
    expect(next.connect(pin('step', 'out'), pin('pwm', 'in'))).toHaveProperty('connection');
    const after = validateCircuitDomain(diagram);
    expect(after.valid).toBe(true);
    expect(after.terminalToNet['BuckPWM.out']).toBeUndefined();
    expect(after.terminalToNet['pwm.out']).toBe(after.terminalToNet['Q1.drive']);
    expect(after.terminalToNet['pwm.ref']).toBe('sw');
    for (const to of [ep('BuckPWM', 'in'), ep('pwm', 'in')]) {
      const invalid = validateCircuitDomain(createAddConnectionCommand({ from: drive.from, to }).apply(diagram));
      expect(invalid.diagnostics.map(d => d.code)).toEqual(['connection.kind']);
      expect(invalid.nets).toEqual(after.nets);
    }
  });

  it('库 PWM 位于开关右侧时，负极线绕开正极线，接同一发射极电网仍然可选', () => {
    const doc = ensureDocumentView(variableBuck());
    doc.view!.components.pwm = { x: 450, y: 300 };
    doc.connections!.push({ id: 'ref', from: ep('pwm', 'ref'), to: ep('Q1', 'n') },
      { id: 'positive', from: ep('pwm', 'out'), to: ep('Q1', 'drive') });
    const { wirePaths } = setup(doc);
    const segments = (id: string) => {
      const points = wirePaths.get(id)!;
      return points.slice(1).map((b, i) => [points[i], b]);
    };
    for (const [a, b] of segments('ref')) {
      for (const [c, d] of segments('positive')) {
        for (const axis of ['x', 'y'] as const) {
          if (a[axis] !== b[axis] || a[axis] !== c[axis] || a[axis] !== d[axis]) continue;
          const along = axis === 'x' ? 'y' : 'x';
          const start = Math.max(Math.min(a[along], b[along]), Math.min(c[along], d[along]));
          const end = Math.min(Math.max(a[along], b[along]), Math.max(c[along], d[along]));
          expect(end).toBeLessThanOrEqual(start);
        }
      }
    }
    doc.connections!.find(c => c.id === 'ref')!.to = ep('L1', 'p');
    expect(setup(doc).scene?.refCount).toBe(1);
    expect(validateCircuitDomain(doc).terminalToNet['pwm.ref']).toBe('sw');
  });

  it('控制图拒绝 PWM 回接数值端口、同向连接和重复驱动，示波器仍能读出脉冲', () => {
    const doc = ensureDocumentView({ ...createEmptyDocument('control'),
      components: [scope, pwm, constant, { id: 'gain', type: 'Gain' }, { id: 'ramp', type: 'Ramp' }],
      connections: [{ from: ep('dc', 'out'), to: ep('pwm', 'in') }],
    });
    const { pin, connect } = setup(doc);
    for (const to of [pin('gain', 'in'), pin('pwm', 'in'), pin('ramp', 'out')]) {
      expect(connect(pin('pwm', 'out'), to)).toHaveProperty('error');
      expect(connect(to, pin('pwm', 'out'))).toHaveProperty('error');
    }
    expect(connect(pin('ramp', 'out'), pin('pwm', 'in'))).toHaveProperty('error');
    expect(connect(pin('dc', 'out'), pin('pwm', 'in'))).toHaveProperty('error');
    expect(connect(pin('ramp', 'out'), pin('dc', 'out'))).toHaveProperty('error');
    const source = ep('pwm', 'out');
    const measured = createAddConnectionCommand({ from: source, to: ep('scope', 'in1') }).apply(doc);
    expect(validateControlDomain(measured).diagnostics).toEqual([]);
    const invalid = createAddConnectionCommand({ from: source, to: ep('gain', 'in') }).apply(measured);
    expect(validateControlDomain(invalid).diagnostics.map(d => d.code)).toEqual(['connection.kind']);
  });

  it('重叠的数值输出和电气输出按目标端口命中，靠近错误端口时不吸附到其它端口', () => {
    const doc = ensureDocumentView(variableBuck());
    doc.view!.components.dc = { x: 200, y: 280 };
    doc.view!.components.pwm = { x: 192, y: 296.5 };
    const { pin, wirePaths, connect } = setup(doc);
    const position = pin('dc', 'out').position;
    expect(position).toEqual(pin('pwm', 'out').position);
    const matchesGate = (p: ReturnType<typeof pin>) => 'connection' in connect(pin('Q1', 'drive'), p);
    expect(hitTestDocument(doc, position, wirePaths, 10, 7, matchesGate)).toMatchObject({
      kind: 'port', port: { resolved: { ownerId: 'pwm', role: 'terminal' } },
    });
    doc.view!.components.pwm.x += 4;
    expect(hitTestDocument(doc, position, wirePaths, 10, 7, matchesGate)).toMatchObject({
      kind: 'port', port: { resolved: { ownerId: 'dc', role: 'signal' } },
    });
  });
});

describe('示波器无负载接线', () => {
  it('电压表、控制器与 PWM 仅以真实端口接线，支持反向点击、抽头和断线重接', () => {
    const doc = explicitController();
    expect(validateCircuitDomain(doc).diagnostics).toEqual([]);
    doc.components!.push(constant, scope, { id: 'VM2', type: 'MeasurementProbe' });
    Object.assign(doc.view!.components, {
      dc: { x: 70, y: 380 }, scope: { x: 800, y: 530 }, VM2: { x: 980, y: 500 },
    });
    const { pin, connect, scene, wirePaths, branch } = setup(doc);
    const [plus, minus, sense, input, gate, ref] = doc.connections!;
    expect(pin('self', 'vout')).toBeUndefined();
    expect(pin('self', 'duty')).toBeUndefined();
    expect(scene).toMatchObject({ driveCount: 1, refCount: 1, sampleCount: 1 });
    for (const { from, to } of [sense, input, gate, ref,
      { from: ep('VM2', 'out'), to: sense.to }, { from: ep('dc', 'out'), to: input.to },
      { from: gate.from, to: ep('scope', 'in1') }]) {
      const a = pin(from.instanceId, from.portId), b = pin(to.instanceId, to.portId);
      expect(connect(a, b)).toMatchObject({ connection: { from, to } });
      expect(connect(b, a)).toMatchObject({ connection: { from, to } });
    }
    for (const { from, to } of [plus, minus]) {
      const a = pin(from.instanceId, from.portId), b = pin(to.instanceId, to.portId);
      expect(connect(a, b)).toMatchObject({ connection: { from, to } });
      expect(connect(b, a)).toMatchObject({ connection: { from: to, to: from } });
    }
    expect(connect(pin('Q1', 'n'), pin('ctrl_pi', 'vout'))).toHaveProperty('error');
    expect(connect(pin('Q1', 'drive'), pin('dc', 'out'))).toHaveProperty('error');
    expect(connect(pin('Q1', 'drive'), pin('scope', 'in2'))).toMatchObject({ connection: { from: gate.to } });
    const inputPath = wirePaths.get('input')!;
    const at = { x: 330, y: pin('P', 'in').position.y };
    expect(inputPath[0]).toEqual(pin('ctrl_pi', 'duty').position);
    expect(inputPath.at(-1)).toEqual(pin('P', 'in').position);
    expect(branch(pin('scope', 'in1'), at, 5)).toMatchObject({ connection: { from: input.from } });
    expect(hitTestDocument(doc, at, wirePaths)).toMatchObject({ kind: 'wire', connectionId: input.id });
    const reversed = setup({ ...doc, connections: [plus, minus, sense, input,
      { ...gate, from: gate.to, to: gate.from }, { ...ref, from: ref.to, to: ref.from }] });
    expect(reversed.scene).toMatchObject({ driveCount: 1, refCount: 1 });
    expect(reversed.wirePaths.get('gate')![0]).toEqual(pin('Q1', 'drive').position);
    expect(reversed.branch(pin('scope', 'in1'), { x: 200, y: 220 }, 5)).toMatchObject({ connection: { from: gate.from } });
    const withoutRef = setup(createRemoveConnectionCommand('ref').apply(doc));
    const before = setup(wiredFixture());
    for (const netId of ['sw', '0']) {
      const old = before.scene!.networks.find(n => n.netId === netId)!;
      for (const view of [scene!, reversed.scene!, withoutRef.scene!]) {
        const net = view.networks.find(n => n.netId === netId)!;
        expect(net.branches).toEqual(old.branches);
        expect(net.ground).toEqual(old.ground);
      }
    }
    const detached = createRemoveConnectionCommand('sense').apply(doc);
    expect(setup(detached).scene!.sampleCount).toBe(0);
    expect(setup(detached).connect(pin('ctrl_pi', 'vout'), pin('VM', 'out'))).toMatchObject({
      connection: { from: sense.from, to: sense.to },
    });
    doc.view!.wires.gate = { waypoints: wirePaths.get('gate')! };
    doc.view!.components.P = { x: 400, y: 300 };
    const moved = setup(doc);
    expect(moved.wirePaths.get('gate')![0]).toEqual(moved.pin('P', 'out').position);
    expect(moved.wirePaths.get('input')!.at(-1)).toEqual(moved.pin('P', 'in').position);
    const fixed = setup({ ...doc, connections: [{ ...input, from: ep('dc', 'out') }, gate, ref] });
    const route = fixed.wirePaths.get('input')!;
    expect(route[0]).toEqual(fixed.pin('dc', 'out').position);
    expect(route.at(-1)).toEqual(fixed.pin('P', 'in').position);
    const removed = setup({ ...doc, connections: [] });
    expect(removed.scene).toMatchObject({ driveCount: 0, refCount: 0, sampleCount: 0 });
    expect(removed.wirePaths.size).toBe(0);
  });

  it('按画布键删除未命名边，保持后继折点和内置 PWM 设置，支持撤销重做', () => {
    const a = { from: ep('self', 'vout'), to: ep('ctrl_pi', 'vout') };
    const b = { from: ep('ctrl_pi', 'duty'), to: ep('self', 'duty') };
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'), connections: [a, b] });
    doc.view!.buckDrive = { source: null, sample: false, command: true, ref: false, standbyVoltage: 12 };
    doc.view!.voltageLinks = [{ from: ep('pwm', 'out'), to: ep('Q1', 'drive') }];
    expect(ensureDocumentView(doc).view!.voltageLinks).toEqual(doc.view!.voltageLinks);
    doc.view!.wires[getConnectionId(a, 0)] = { waypoints: [{ x: 10, y: 10 }] };
    const layout = { waypoints: [{ x: 20, y: 20 }] };
    doc.view!.wires[getConnectionId(b, 1)] = layout;
    const remove = createRemoveConnectionCommand(getConnectionId(a, 0));
    const next = remove.apply(doc);
    expect(next.connections).toEqual([b]);
    expect(next.view!.wires).toEqual({ [getConnectionId(b, 0)]: layout });
    expect(next.view!.buckDrive).toEqual(doc.view!.buckDrive);
    const undone = remove.revert(next);
    expect(undone).toEqual(doc);
    expect(remove.apply(undone)).toEqual(next);
  });

  it('四个通道不要求接满，不受信号单位和时钟限制，兼容旧 PWM 端口', () => {
    expect(resolveComponentPorts(scope).map(p => [p.port.portId, p.port.direction, p.localOffset])).toEqual(
      [-36, -12, 12, 36].map((y, i) => [`in${i + 1}`, 'input', { x: -60, y }]));
    expect(resolveComponentPorts(pwm).map(p => p.port.portId)).toEqual(['in', 'out', 'ref']);
    expect(resolveComponentPorts({ type: 'PWM', id: 'old' }).map(p => p.port.portId)).toEqual(['duty', 'gate']);
    const doc = ensureDocumentView({ ...createEmptyDocument('control'),
      components: [scope, { id: 'plant', type: 'BuckAveragePlant', clockId: 'fast' }],
      clocks: [{ clockId: 'sample', period: 0.001 }, { clockId: 'fast', period: 1e-5 }],
      connections: [{ from: ep('plant', 'vout'), to: ep('scope', 'in2') }],
    });
    expect(validateControlDomain(doc).diagnostics).toEqual([]);
  });

  it.each(['control', 'circuit'] as const)('%s 正反点击均为源到通道，拒绝重复通道', kind => {
    const doc = ensureDocumentView({ ...createEmptyDocument(kind), components: [scope, pwm, constant] });
    const { pin, connect } = setup(doc);
    const a = pin('pwm', 'out'), b = pin('scope', 'in4');
    const wire = { from: ep('pwm', 'out'), to: ep('scope', 'in4') };
    expect(connect(a, b)).toMatchObject({ connection: wire });
    expect(connect(b, a)).toMatchObject({ connection: wire });
    expect(connect(pin('pwm', 'in'), pin('dc', 'out'))).toEqual({ connection: { from: ep('dc', 'out'), to: ep('pwm', 'in') } });
    doc.connections!.push(wire);
    expect(setup(doc).connect(b, a)).toHaveProperty('error');
  });

  it('从信号线上分支保存真实端点，抽头随原线移动，删除和撤销不会损坏支线', () => {
    const doc = ensureDocumentView({ ...createEmptyDocument('control'), components: [constant, pwm, scope],
      connections: [{ id: 'signal', from: ep('dc', 'out'), to: ep('pwm', 'in') }],
    });
    const paths = new Map([['signal', [{ x: 168, y: 120 }, { x: 264, y: 120 }]]]);
    const { pin, branch } = setup(doc, paths);
    const result = branch(pin('scope', 'in1'), { x: 208, y: 122 }, 5);
    if ('error' in result) throw new Error(result.error);
    const added = createAddConnectionCommand(result.connection, undefined, result.tap).apply(doc);
    const id = added.connections![1].id!;
    expect(added.connections![1]).toEqual({ id, from: ep('dc', 'out'), to: ep('scope', 'in1') });
    expect(added.view!.wires[id].tap).toEqual({ x: 208, y: 120 });
    paths.set('signal', [{ x: 168, y: 100 }, { x: 264, y: 100 }]);
    const moved = setup(added, paths);
    expect(moved.wirePaths.get(id)?.[0]).toEqual({ x: 208, y: 100 });
    const cableEnd = moved.wirePaths.get(id)!.at(-1)!;
    expect(moved.branch(pin('scope', 'in2'), { ...cableEnd, x: cableEnd.x - 12 }, 5)).toMatchObject({
      connection: { from: ep('dc', 'out'), to: ep('scope', 'in2') },
    });
    const remove = createRemoveConnectionCommand(id);
    expect(remove.revert(remove.apply(added)).view!.wires[id]).toEqual(added.view!.wires[id]);
    expect(validateControlDomain(added).valid).toBe(true);
  });

  it('示波器从非接地节点读取对地电压，物理网和控制器输入保持独立', () => {
    const doc = wiredFixture();
    const before = validateCircuitDomain(doc);
    doc.components!.push(scope, constant, pwm);
    Object.assign(doc.view!.components, {
      dc: { x: 100, y: 520 }, scope: { x: 300, y: 520 }, pwm: { x: 500, y: 520 },
    });
    const { branch, pin, connect } = setup(doc);
    const input = pin('scope', 'in1');
    expect(connect(input, pin('Q1', 'n'))).toMatchObject({ connection: { from: ep('Q1', 'n') } });
    expect(connect(pin('dc', 'out'), pin('Q1', 'drive'))).toHaveProperty('error');
    expect(branch(input, { x: 520, y: 260 }, 6)).toHaveProperty('error');
    for (const [point, net] of [[{ x: 320, y: 100 }, 'sw'], [{ x: 600, y: 100 }, 'out']] as const) {
      const result = branch(pin('scope', net === 'sw' ? 'in2' : 'in3'), point, 7);
      if ('error' in result) throw new Error(result.error);
      const { instanceId, portId } = result.connection.from;
      expect(doc.components!.find(c => c.id === instanceId)?.[portId]).toBe(net);
      doc.connections!.push(result.connection);
    }
    expect(connect(pin('scope', 'in4'), pin('self', 'duty'))).toMatchObject({ connection: { from: ep('ctrl_pi', 'duty') } });
    expect(validateCircuitDomain(doc)).toEqual(before);
  });
});
