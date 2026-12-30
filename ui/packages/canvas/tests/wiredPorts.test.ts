import { describe, expect, it } from 'vitest';
import { buildCircuitScene } from '../src/circuitScene.js';
import { buildScopeWiring } from '../src/scopeWiring.js';
import {
  createEmptyDocument, electricalField, electricalNode, ensureDocumentView, findWorldPortForEndpoint,
  insertMeter, measurementChoices, resolveAllWorldPorts, resolveComponentPorts, validateCircuitDomain,
  type ComponentDecl, type SchematicDocument,
} from '../src/index.js';

const ep = (instanceId: string, portId: string) => ({ instanceId, portId });
function drawing(parts: ComponentDecl[]): SchematicDocument {
  return ensureDocumentView({ ...createEmptyDocument('circuit'), experiment: { wiringVersion: 2 },
    components: [...parts, { id: 'S', type: 'Scope' }] });
}

function setup(doc: SchematicDocument) {
  const ports = resolveAllWorldPorts(doc);
  const paths = new Map();
  const scene = buildCircuitScene(doc, validateCircuitDomain(doc), ports, paths);
  const pin = (id: string, p: string) => findWorldPortForEndpoint(ports, ep(id, p))!;
  return { pin, scene, ...buildScopeWiring(doc, ports, paths, scene) };
}

describe('统一电气端子和信号接线', () => {
  it.each(['Switch', 'MOSFET', 'IGBT'])('%s 的 G 与 PWM 两极保持电气连接，栅极测量默认取本地参考', type => {
    const doc = drawing([
      { id: 'V', type: 'Voltage', p: 'vin', n: '0' },
      { id: 'Q', type, p: 'vin', n: 'sw', gate: 'g' },
      { id: 'R', type: 'R', p: 'sw', n: '0' },
      { id: 'P', type: 'PWM', switchFrequency: 100000, p: 'g', n: 'sw' },
    ]);
    const [_, q, , pwm] = doc.components!;
    const nets = validateCircuitDomain(doc).terminalToNet;
    expect(electricalNode(q, 'drive')).toBe('g');
    expect(electricalField(q, 'gateState')).toBeUndefined();
    expect(electricalNode(pwm, 'out')).toBe('g');
    expect(electricalNode(pwm, 'ref')).toBe('sw');
    expect(nets['Q.drive']).toBe(nets['P.out']);
    expect(nets['Q.n']).toBe(nets['P.ref']);
    expect(nets['P.ref']).not.toBe('0');
    const { pin, connect, branch, scene } = setup(doc);
    const result = connect(pin('Q', 'drive'), pin('S', 'in1'));
    expect(result).toMatchObject({ pickup: { terminal: ep('Q', 'drive') } });
    if (!('pickup' in result) || !result.pickup) throw Error('缺少栅极测量选择');
    const choices = measurementChoices(doc, result.pickup);
    expect(choices.reference).toEqual({ ...ep('Q', 'n'), node: 'sw' });
    expect(choices.references.has('0')).toBe(true);
    const next = insertMeter(doc, result.pickup, {
      type: 'MeasurementProbe', reference: 'sw', reverse: false,
    }).apply(doc);
    expect(next.connections?.map(w => [w.from, w.to])).toEqual([
      [ep('Q', 'drive'), ep('MeasurementProbe_1', 'p')],
      [ep('Q', 'n'), ep('MeasurementProbe_1', 'n')],
      [ep('MeasurementProbe_1', 'out'), ep('S', 'in1')],
    ]);
    expect(connect(pin('S', 'in2'), pin('P', 'ref'))).toMatchObject({ pickup: { terminal: ep('P', 'ref') } });
    const wire = scene.conductors.find(w => w.netId === 'g')!;
    const [a, b] = wire.path;
    const midpoint = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
    const hit = branch(pin('S', 'in2'), midpoint, 1);
    expect(hit).toMatchObject({ pickup: { graph: { netId: 'g' } } });
    if (!('pickup' in hit) || !hit.pickup) throw Error('栅极线上没有测量选择');
    expect(measurementChoices(doc, hit.pickup).reference?.node).toBe('sw');
  });

  it('控制正负端可以接表，输入侧不借高阻端与输出侧相连', () => {
    const doc = drawing([
      { id: 'E', type: 'VCVS', value: 2, p: 'out', n: '0', controlP: 'sense', controlN: 'local' },
      { id: 'V', type: 'Voltage', value: 12, p: 'sense', n: 'local' },
      { id: 'R', type: 'R', p: 'out', n: '0', value: 10 },
    ]);
    const { pin, connect } = setup(doc);
    const result = connect(pin('S', 'in1'), pin('E', 'controlP'));
    if (!('pickup' in result) || !result.pickup) throw Error('缺少控制端测量选择');
    const { references, reference } = measurementChoices(doc, result.pickup);
    expect([...references.keys()]).toEqual(['local']);
    expect(reference).toEqual({ ...ep('E', 'controlN'), node: 'local' });
    expect(connect(pin('S', 'in1'), pin('E', 'controlN'))).toHaveProperty('pickup');
    expect(validateCircuitDomain(doc).diagnostics.some(d => d.code === 'circuit.floating_island')).toBe(true);
  });

  it('逻辑、仪表与数值模块的输出均可送入普通信号端，电气端不能直连数值端', () => {
    const doc = drawing([
      { id: 'P', type: 'PWM', switchFrequency: 100000 }, { id: 'Q', type: 'IGBT' },
      { id: 'A', type: 'Ammeter' }, { id: 'M', type: 'PowerMeter' }, { id: 'J', type: 'EnergyMeter' },
      { id: 'C', type: 'Comparator', outputMode: 'numeric' }, { id: 'I', type: 'ControlledCurrent' },
      { id: 'V', type: 'ControlledVoltage' }, { id: 'F', type: 'CCCS', controlMode: 'wired' },
      { id: 'W', type: 'SystemAnalysis' }, { id: 'B', type: 'Gain' },
    ]);
    for (const id of ['P', 'Q']) doc.view!.components[id].showMeasurements = true;
    const { pin, connect } = setup(doc);
    for (const [a, p, b, n] of [
      ['A', 'out', 'C', 'in1'], ['A', 'out', 'M', 'current'], ['A', 'out', 'S', 'in2'],
      ['A', 'out', 'I', 'in'], ['A', 'out', 'F', 'in'], ['C', 'out', 'P', 'in'],
      ['M', 'out', 'J', 'power'], ['M', 'out', 'W', 'input'], ['B', 'out', 'V', 'in'],
      ['P', 'commandDuty', 'B', 'in'], ['P', 'appliedDuty', 'S', 'in3'],
      ['P', 'gateState', 'S', 'in4'], ['Q', 'gateState', 'S', 'in1'],
    ]) {
      expect(connect(pin(b, n), pin(a, p))).toEqual({ connection: { from: ep(a, p), to: ep(b, n) }, ...(b === 'S' && { tap: undefined }) });
    }
    expect(connect(pin('Q', 'drive'), pin('B', 'in'))).toHaveProperty('error');
    expect(resolveComponentPorts({ id: 'C', type: 'Comparator' }).at(-1)?.port.kind).toBe('trigger');
  });

  it('求和器按输入符号或权重自动识别多路输入端口并同步扩展高度与直通列表', () => {
    const two = resolveComponentPorts({ id: 'S2', type: 'Sum' });
    expect(two.filter(p => p.port.direction === 'input').map(p => [p.port.portId, p.port.name])).toEqual([
      ['in1', '+1'], ['in2', '+2'],
    ]);

    const six = resolveComponentPorts({ id: 'S6', type: 'Sum', signs: [1, -1, 1, -1, 1, -1] });
    const sixInputs = six.filter(p => p.port.direction === 'input');
    expect(sixInputs.map(p => [p.port.portId, p.port.name])).toEqual([
      ['in1', '+1'], ['in2', '−2'], ['in3', '+3'], ['in4', '−4'], ['in5', '+5'], ['in6', '−6'],
    ]);
    expect(six.find(p => p.port.portId === 'out')?.port.directInputs).toEqual(['in1', 'in2', 'in3', 'in4', 'in5', 'in6']);

    const fiveByWeights = resolveComponentPorts({
      id: 'S5', type: 'Sum', weights: { in1: 1, in2: -1, in3: 0.5, in4: -0.5, in5: 2 },
    });
    expect(fiveByWeights.filter(p => p.port.direction === 'input').map(p => p.port.portId))
      .toEqual(['in1', 'in2', 'in3', 'in4', 'in5']);

    const doc = drawing([
      { id: 'S6', type: 'Sum', signs: [1, -1, 1, -1, 1, -1] },
      { id: 'A', type: 'Constant' }, { id: 'B', type: 'Constant' },
      { id: 'C', type: 'Constant' }, { id: 'D', type: 'Constant' },
      { id: 'E', type: 'Constant' }, { id: 'F', type: 'Constant' },
    ]);
    const { pin, connect } = setup(doc);
    for (const [src, dstPort] of [['A', 'in1'], ['B', 'in2'], ['C', 'in3'], ['D', 'in4'], ['E', 'in5'], ['F', 'in6']]) {
      expect(connect(pin('S6', dstPort), pin(src, 'out'))).toEqual({
        connection: { from: ep(src, 'out'), to: ep('S6', dstPort) },
      });
    }
  });
});
