import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { buildCircuitScene } from '../src/circuitScene.js';
import { buildScopeWiring } from '../src/scopeWiring.js';
import {
  buckStage, createAddConnectionCommand, createEmptyDocument, createRemoveConnectionCommand, ensureDocumentView,
  findWorldPortForEndpoint, getConnectionId, hitTestDocument, resolveAllWorldPorts, resolveComponentPorts, validateCircuitDomain, validateControlDomain,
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

describe('示波器无负载接线', () => {
  it('内置 PWM 支持双向点击重接 PI、常量、驱动、采样和示波器，不重复绘制或改变物理网', () => {
    const original = JSON.parse(readFileSync(new URL('../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec', import.meta.url), 'utf8'));
    const before = setup(ensureDocumentView(original));
    const originalSample = before.scene!.signals.find(s => s.role === 'sample')!;
    const input = { id: 'buck:input', from: ep('self', 'duty'), to: ep('BuckPWM', 'in') };
    const gate = { id: 'buck:gate', from: ep('BuckPWM', 'out'), to: ep('Q1', 'drive') };
    const sample = { id: 'buck:sample', from: ep('load', 'p'), to: ep('self', 'vout') };
    const doc = ensureDocumentView({ ...original,
      components: [...original.components, { ...pwm, id: 'BuckPWM' }, constant, scope],
      connections: [...original.connections, input, gate, sample],
    });
    doc.view!.components.BuckPWM = { x: 200, y: 324 };
    const { pin, connect, scene, wirePaths, branch } = setup(doc);
    expect(pin('BuckPWM', 'in')).toMatchObject({ position: { x: 200, y: 340 }, side: 'bottom' });
    expect(pin('BuckPWM', 'out')).toMatchObject({ position: { x: 200, y: 308 }, side: 'top' });
    expect(wirePaths.get(input.id)).toEqual([{ x: 200, y: 364 }, { x: 200, y: 340 }]);
    expect(hitTestDocument(doc, { x: 200, y: 348 }, wirePaths)).toMatchObject({ kind: 'wire', connectionId: input.id });
    expect(scene!.signals).toEqual([]);
    expect(wirePaths.get(sample.id)).toEqual(originalSample.path);
    expect(validateCircuitDomain(doc)).toEqual(validateCircuitDomain(original));
    for (const { from, to } of [...doc.connections!,
      { from: ep('ctrl_pi', 'duty'), to: input.to }, { from: ep('dc', 'out'), to: input.to },
      { from: gate.from, to: ep('scope', 'in1') }]) {
      const a = pin(from.instanceId, from.portId), b = pin(to.instanceId, to.portId);
      expect(connect(a, b)).toMatchObject({ connection: { from, to } });
      expect(connect(b, a)).toMatchObject({ connection: { from, to } });
    }
    expect(connect(pin('C1', 'p'), pin('self', 'vout'))).toMatchObject({ connection: { from: sample.from } });
    expect(branch(pin('self', 'vout'), { x: 600, y: 100 }, 5)).toMatchObject({ connection: { from: sample.from } });
    expect(connect(pin('Q1', 'n'), pin('self', 'vout'))).toHaveProperty('error');
    expect(connect(pin('Q1', 'drive'), pin('dc', 'out'))).toHaveProperty('error');
    expect(connect(pin('Q1', 'drive'), pin('scope', 'in2'))).toMatchObject({ connection: { from: gate.from } });
    const tapped = branch(pin('scope', 'in1'), { x: 200, y: 220 }, 5);
    expect(tapped).toMatchObject({ connection: { from: gate.from } });
    doc.view!.wires[gate.id] = { waypoints: wirePaths.get(gate.id)! };
    doc.view!.components.BuckPWM = { x: 400, y: 300 };
    const moved = setup(doc);
    expect(moved.wirePaths.get(gate.id)![0]).toEqual(moved.pin('BuckPWM', 'out').position);
    expect(moved.wirePaths.get(input.id)!.at(-1)).toEqual(moved.pin('BuckPWM', 'in').position);
    doc.view!.components.BuckPWM = { x: 200, y: 324 };
    doc.view!.components.dc = { x: 70, y: 380 };
    const fixed = setup({ ...doc, connections: [{ ...input, from: ep('dc', 'out') }, gate, sample] });
    const route = fixed.wirePaths.get(input.id)!;
    expect(route[0]).toEqual(fixed.pin('dc', 'out').position);
    expect(route.at(-1)).toEqual(fixed.pin('BuckPWM', 'in').position);
    expect(route.every(p => p.x < 154 || p.y < 364)).toBe(true);
    const removed = setup({ ...doc, connections: [] });
    expect(removed.scene!.signals).toEqual([]);
    expect(removed.wirePaths.size).toBe(0);
  });

  it('按画布键删除未命名边，保持后继折点和内置 PWM 设置，支持撤销重做', () => {
    const a = { from: ep('self', 'vout'), to: ep('ctrl_pi', 'vout') };
    const b = { from: ep('ctrl_pi', 'duty'), to: ep('self', 'duty') };
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'), connections: [a, b] });
    doc.view!.buckDrive = { source: null, sample: false, command: true };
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
    expect(resolveComponentPorts(pwm).map(p => p.port.portId)).toEqual(['in', 'out']);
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

  it('降压电路仅测可用节点和信号，测量不新增物理网络，不驱动原生输入', () => {
    const original = JSON.parse(readFileSync(new URL('../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec', import.meta.url), 'utf8'));
    const doc = ensureDocumentView(original);
    const before = validateCircuitDomain(doc);
    doc.components!.push(scope, constant, pwm);
    const diagram = ensureDocumentView(doc);
    const { branch, pin, connect } = setup(diagram);
    const input = pin('scope', 'in1');
    expect(buckStage(diagram)?.load.id).toBe('load');
    expect(connect(input, pin('Q1', 'n'))).toHaveProperty('error');
    expect(connect(pin('dc', 'out'), pin('Q1', 'drive'))).toHaveProperty('error');
    expect(branch(input, { x: 320, y: 100 }, 6)).toHaveProperty('error');
    expect(branch(input, { x: 520, y: 260 }, 6)).toHaveProperty('error');
    const taps = [
      [{ x: 600, y: 100 }, ep('load', 'p')],
      [{ x: 200, y: 190 }, ep('Q1', 'drive')],
      [{ x: 780, y: 190 }, ep('self', 'vout')],
    ] as const;
    taps.forEach(([point, source], i) => {
      const result = branch(pin('scope', `in${i + 1}`), point, 7);
      if ('error' in result) throw new Error(result.error);
      expect(result.connection.from).toEqual(source);
      diagram.connections!.push(result.connection);
    });
    expect(connect(pin('scope', 'in4'), pin('self', 'duty'))).toMatchObject({ connection: { from: ep('ctrl_pi', 'duty') } });
    expect(validateCircuitDomain(diagram)).toEqual(before);
  });
});
