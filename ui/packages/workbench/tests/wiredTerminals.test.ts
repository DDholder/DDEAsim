import { describe, expect, it } from 'vitest';
import {
  CommandHistory, createAddConnectionCommand, createBatchCommand, createEmptyDocument, createRemoveConnectionCommand,
  ensureDocumentView, insertMeter, measurementChoices, resolveAllPortsInDocument, validateCircuitDomain,
  type CanvasCommand, type ComponentDecl, type SchematicDocument,
} from '@ddea/canvas';
import { editSegment, wireGraph } from '../../canvas/src/wireSegments.js';
import { attachCircuit, makeCircuitTemplate, readCircuitInterface } from '../src/components/CircuitHierarchy.js';
import { parameterChanges, parameterDraft, parseParameters } from '../src/components/ComponentParameters.js';
import { instrumentCommand, instrumentDiagram } from '../src/measurements.js';
import { projectNetworkTags, withNetworkTags } from '../src/networkTags.js';
import { freezeWired, newWiredCircuit } from '../src/wiredCircuit.js';
import { voltagePair } from '../src/voltageProbe.js';

const pin = (instanceId: string, portId: string) => ({ instanceId, portId });
const edge = (id: string, a: string, p: string, b: string, n: string) => ({ id, from: pin(a, p), to: pin(b, n) });
const wire = (...args: Parameters<typeof edge>) => createAddConnectionCommand(edge(...args));
const circuit = (components: ComponentDecl[]) => ensureDocumentView(newWiredCircuit({
  ...createEmptyDocument('circuit'), components,
}));
const reopen = (doc: SchematicDocument): SchematicDocument => JSON.parse(JSON.stringify(doc));

function session(model: SchematicDocument) {
  const history = new CommandHistory(model);
  const raw = () => history.getDocument();
  const diagram = () => projectNetworkTags(instrumentDiagram(raw()));
  const edit = (...cmds: CanvasCommand[]) => {
    for (const command of cmds) history.pushCommand(instrumentCommand(raw(), withNetworkTags(command)));
    return raw();
  };
  return { history, raw, diagram, edit };
}

describe('电气网络编辑和跨层端口', () => {
  it.each(['PowerMeter', 'EnergyMeter'] as const)('%s 自动组合输出接线、串表和撤销，保存仅按信号线取数', type => {
    const model = circuit([
      { id: 'V', type: 'Voltage', p: 'vin', n: '0', value: 12 },
      { id: 'R', type: 'R', p: 'vin', n: '0', value: 6 },
      { id: 'R2', type: 'R', p: 'vin', n: '0', value: 2 },
      { id: 'S', type: 'Scope' },
    ]);
    model.view!.terminalLinks = [edge('main', 'V', 'p', 'R', 'p'), edge('fork', 'R', 'p', 'R2', 'p')];
    const { raw, diagram, edit, history } = session(model);
    const a = { x: 50, y: 110 }, tap = { x: 160, y: 110 }, b = { x: 300, y: 110 };
    const graph = wireGraph('vin', [{ key: 'term:V.p', point: a }, { key: 'term:R.p', point: b }],
      [{ id: 'main', path: [a, b] }], []);
    const pickup = { graph, keys: ['main'], tap, scope: pin('S', 'in1') };
    edit(insertMeter(diagram(), pickup, { type, targetId: 'R', reverse: true }));
    const get = (id: string) => diagram().components!.find(p => p.id === id)!;
    const inputs = (id: string) => diagram().connections!.filter(w => w.to.instanceId === id)
      .map(w => [w.from.instanceId, w.from.portId, w.to.portId]);
    const ammeter = get('Ammeter_1');
    expect(ammeter.p).toBe('vin');
    expect(ammeter.n).toBeTruthy();
    expect(ammeter.n).not.toBe(ammeter.p);
    expect(ammeter.n).toBe(get('R').p);
    expect(get('R2').p).toBe('vin');
    expect(inputs('PowerMeter_1')).toEqual([['MeasurementProbe_1', 'out', 'voltage'], ['Ammeter_1', 'out', 'current']]);
    if (type === 'EnergyMeter') expect(inputs('EnergyMeter_1')).toEqual([['PowerMeter_1', 'out', 'power']]);
    expect(inputs('S')).toEqual([[type + '_1', 'out', 'in1']]);
    expect(voltagePair(diagram(), 'MeasurementProbe_1')).toEqual({ p: ammeter.n, n: '0' });
    const saved = freezeWired(reopen(raw()));
    expect(JSON.stringify(saved)).not.toContain('targetId');
    const quantity = type === 'EnergyMeter' ? 'J' : 'W';
    expect(saved.experiment?.measurementPlan).toMatchObject({ channels: [quantity + JSON.stringify([ammeter.id, -1, ammeter.n, '0'])] });
    expect(validateCircuitDomain(instrumentDiagram(saved)).diagnostics).toEqual([]);
    history.undo();
    expect(raw()).toEqual(model);
    history.redo();
    expect(reopen(raw())).toEqual(reopen(saved));
  });

  it('测量电压源支路功率时展开自身电流端口，不增加串联电流表', () => {
    const model = circuit([
      { id: 'V', type: 'Voltage', p: 'vin', n: '0', value: 12 },
      { id: 'R', type: 'R', p: 'vin', n: '0', value: 6 },
      { id: 'S', type: 'Scope' },
    ]);
    const { raw, diagram, edit, history } = session(model);
    const tap = { x: 50, y: 110 };
    const graph = wireGraph('vin', [{ key: 'term:V.p', point: tap }], [], []);
    const pickup = { graph, keys: [], tap, scope: pin('S', 'in1'), terminal: pin('V', 'p') };
    edit(insertMeter(diagram(), pickup, { type: 'PowerMeter', targetId: 'V', reverse: false }));
    expect(diagram().components!.some(c => c.type === 'Ammeter')).toBe(false);
    expect(diagram().view?.components.V.showMeasurements).toBe(true);
    expect(diagram().connections).toContainEqual(expect.objectContaining({ from: pin('V', 'current'), to: pin('PowerMeter_1', 'current') }));
    const saved = freezeWired(reopen(raw()));
    expect(saved.experiment?.measurementPlan).toMatchObject({ channels: ['W["V",1]'] });
    history.undo();
    expect(raw()).toEqual(model);
  });

  it.each([false, true])('切开 12 V 母线插入等值电阻，控制端留在负载侧，手接分支为 %s', manual => {
    const model = circuit([
      { id: 'V', type: 'Voltage', p: 'a', n: '0', value: 12 },
      { id: 'R', type: 'R', p: 'a', n: '0', value: 12 },
      { id: 'E', type: 'VCVS', value: 1, p: 'out', n: '0', controlP: 'a', controlN: '0' },
      { id: 'X', type: 'R', p: 'out', n: '0', value: 10 },
      { id: 'Rs', type: 'R', value: 12 },
    ]);
    const a = { x: 40, y: 100 }, b = { x: 300, y: 100 }, c = { x: 170, y: 190 }, tap = { x: 170, y: 100 };
    if (manual) {
      model.view!.terminalLinks = [edge('main', 'V', 'p', 'R', 'p'), edge('sense', 'V', 'p', 'E', 'controlP')];
      model.view!.wires.sense = { tap, waypoints: [] };
    }
    const graph = wireGraph('a', [{ key: 'term:V.p', point: a }, { key: 'term:R.p', point: b },
      { key: 'term:E.controlP', point: c }], [
      { id: manual ? 'main' : undefined, path: [a, b] }, { id: manual ? 'sense' : undefined, path: [tap, c] },
    ], [tap]);
    const { edit, raw, history } = session(model);
    edit(createBatchCommand('断开后串接电阻', [
      editSegment(graph, graph.segments[0].key), wire('left', 'V', 'p', 'Rs', 'p'), wire('right', 'R', 'p', 'Rs', 'n'),
    ]));
    const verify = () => {
      const saved = freezeWired(reopen(raw()));
      const [v, r, e, , series] = saved.components!;
      expect(series.p).toBe(v.p);
      expect(series.n).toBe(r.p);
      expect(r.p).not.toBe(v.p);
      expect(e.controlP).toBe(r.p);
      expect(e.controlN).toBe(r.n);
      expect(saved.view?.openNets).toBeUndefined();
      expect(validateCircuitDomain(instrumentDiagram(saved)).diagnostics).toEqual([]);
    };
    verify();
    history.undo();
    expect(raw()).toEqual(model);
    history.redo();
    verify();
  });

  it('PWM 正端接栅极，负端接浮动发射极，断开、重接及串表后不改变驱动标识', () => {
    const model = circuit([
      { id: 'V', type: 'Voltage', p: 'bus', n: '0', value: 24 },
      { id: 'K', type: 'Constant', value: 0.5 },
      { id: 'P', type: 'PWM', switchFrequency: 100000, gateVoltage: 15 },
      { id: 'Q', type: 'IGBT', p: 'bus', n: 'sw', thresholdVoltage: 5 },
      { id: 'R', type: 'R', p: 'sw', n: '0', value: 10 }, { id: 'S', type: 'Scope' },
    ]);
    const { edit, raw, diagram } = session(model);
    edit(wire('u', 'K', 'out', 'P', 'in'), wire('high', 'P', 'out', 'Q', 'drive'), wire('low', 'Q', 'n', 'P', 'ref'));
    const gate = () => diagram().components!.find(c => c.id === 'Q')!;
    const pwm = () => diagram().components!.find(c => c.id === 'P')!;
    expect(pwm().p).toBeTruthy();
    expect(gate().gate).toBe(pwm().p);
    expect(gate().drive).toBeUndefined();
    expect(pwm().n).toBe('sw');
    edit(createRemoveConnectionCommand('high'));
    expect(gate().gate ?? pwm().p).toBeTruthy();
    expect(gate().gate).not.toBe(pwm().p);
    edit(wire('again', 'Q', 'drive', 'P', 'out'));
    const a = { x: 50, y: 80 }, b = { x: 300, y: 80 };
    const graph = wireGraph(gate().gate!, [{ key: 'term:P.out', point: a }, { key: 'term:Q.drive', point: b }],
      [{ id: 'again', path: [a, b] }], []);
    const pickup = { graph, keys: ['again'], tap: { x: 175, y: 80 }, scope: pin('S', 'in1') };
    const choice = measurementChoices(diagram(), pickup);
    expect(choice.reference?.node).toBe('sw');
    edit(insertMeter(diagram(), pickup, { type: 'MeasurementProbe', reference: 'sw', reverse: false }));
    expect(voltagePair(diagram(), 'MeasurementProbe_1')).toEqual({ p: pwm().p, n: 'sw' });
    const tip = { x: 175, y: 30 }, tap = pickup.tap;
    const lead = diagram().connections!.find(w => w.to.instanceId === 'MeasurementProbe_1' && w.to.portId === 'p')!;
    const updated = wireGraph(gate().gate!, [...graph.pins, { key: 'term:MeasurementProbe_1.p', point: tip }],
      [{ id: 'again', path: [a, b] }, { id: lead.id, path: [tap, tip] }], [tap]);
    const key = updated.segments[0].key;
    edit(insertMeter(diagram(), { graph: updated, keys: [key], tap: { x: 100, y: 80 }, scope: pin('S', 'in2') },
      { type: 'Ammeter', branch: key, reverse: false }));
    const saved = freezeWired(reopen(raw()));
    const meter = saved.components!.find(c => c.type === 'Ammeter')!;
    expect(meter.p).toBe(pwm().p);
    expect(meter.n).toBe(gate().gate);
    expect(meter.p).not.toBe(meter.n);
    expect(saved.components!.find(c => c.id === 'P')).toMatchObject({ type: 'Voltage', n: 'sw', pwmDrive: 'P' });
  });

  it('同一模板的两个实例独立绑定信号和电气端口，标签生成端口后仍可保存和重开', () => {
    const child = session(circuit([
      { id: 'U', type: 'ControlledVoltage' }, { id: 'VM', type: 'MeasurementProbe' },
      { id: 'P', type: 'NetPort', tagName: '正端' }, { id: 'N', type: 'NetPort', tagName: '负端' },
      { id: 'Cmd', type: 'SignalInput', tagName: '命令' }, { id: 'Read', type: 'SignalOutput', tagName: '反馈' },
    ]));
    child.edit(wire('p', 'P', 'node', 'U', 'p'), wire('n', 'N', 'node', 'U', 'n'),
      wire('vp', 'U', 'p', 'VM', 'p'), wire('vn', 'U', 'n', 'VM', 'n'),
      wire('cmd', 'Cmd', 'out', 'U', 'in'), wire('read', 'VM', 'out', 'Read', 'in'));
    const template = makeCircuitTemplate(child.raw(), 'source', '', '');
    const spec = readCircuitInterface(JSON.stringify(template));
    expect(spec.ports.map(p => [p.portId, p.kind, p.direction, p.unit])).toEqual([
      ['P', 'physical', 'inout', 'V'], ['N', 'physical', 'inout', 'V'],
      ['Cmd', 'signal', 'input', 'V'], ['Read', 'signal', 'output', 'V'],
    ]);
    let parent = circuit([
      { id: 'R1', type: 'R', p: 'left', n: '0', value: 2 }, { id: 'R2', type: 'R', p: 'right', n: '0', value: 2 },
      { id: 'K1', type: 'Constant', value: 4, unit: 'V' }, { id: 'K2', type: 'Constant', value: 9, unit: 'V' },
      { id: 'S', type: 'Scope' },
    ]);
    const config = { projectId: 'source', file: 'source.ddec', parameters: '', bindings: '' };
    for (const instanceId of ['A', 'B']) parent = attachCircuit(parent, { ...config, instanceId }, undefined, spec);
    const top = session(parent);
    for (const [i, id] of ['A', 'B'].entries()) {
      const n = i + 1;
      top.edit(wire('p' + id, 'R' + n, 'p', id, 'P'), wire('n' + id, 'R' + n, 'n', id, 'N'),
        wire('cmd' + id, 'K' + n, 'out', id, 'Cmd'), wire('read' + id, id, 'Read', 'S', 'in' + n));
    }
    const saved = freezeWired(reopen(top.raw()));
    const stripped = { ...saved, view: undefined };
    expect(freezeWired(stripped).experiment).toEqual(saved.experiment);
    expect(saved.netBindings).toEqual(expect.arrayContaining([
      { instanceId: 'A', portId: 'P', node: 'left' }, { instanceId: 'B', portId: 'P', node: 'right' },
    ]));
    expect(saved.experiment?.signalBindings).toMatchObject([
      { instanceId: 'A', portId: 'Cmd', unit: 'V' }, { instanceId: 'B', portId: 'Cmd', unit: 'V' },
    ]);
    expect(saved.experiment?.measurementPlan).toMatchObject({ channels: ['B["A","Read"]', 'B["B","Read"]'] });
    const display = projectNetworkTags(instrumentDiagram(saved));
    expect(resolveAllPortsInDocument(display).filter(p => p.ownerKind === 'instance')).toHaveLength(8);
    expect(() => attachCircuit(saved, { ...config, instanceId: 'A' }, 'A', { ...spec,
      ports: spec.ports.filter(p => p.portId !== 'Cmd') })).toThrow('已接线的信号端口');
  });
});

describe('独立的电气和信号块参数', () => {
  it('开关保留元件类型，PWM 保留自己的电平、相位、计数粒度和反相设置', () => {
    const pwm = { id: 'P', type: 'PWM' };
    const initial = parameterDraft(pwm, false, true);
    const draft = { ...initial, lowVoltage: '-4', gateVoltage: '12', tickPeriod: '1e-7', phase: '0.25', inverted: 'true' };
    const parsed = parseParameters(pwm, draft, undefined, true);
    if (parsed.error !== null) throw Error(parsed.error);
    expect(parameterChanges(initial, draft, parsed.patch)).toEqual({
      lowVoltage: -4, gateVoltage: 12, tickPeriod: 1e-7, phase: 0.25, inverted: true,
    });
    for (const [key, value] of Object.entries({ lowVoltage: '12', tickPeriod: '3e-7', phase: '1', deadTime: '1e-5' })) {
      expect(parseParameters(pwm, { ...draft, [key]: value }, undefined, true).error).toBeTruthy();
    }
    expect(parameterDraft({ id: 'M', type: 'MOSFET' }, false, true)).toMatchObject({ thresholdVoltage: '5' });
    expect(parameterDraft({ id: 'R', type: 'R' }, false, true)).not.toHaveProperty('powerRole');
    expect(parameterDraft({ id: 'G', type: 'Gain' }, false, true)).toMatchObject({ samplePeriod: '0.00001', outputUnit: '' });
    expect(parseParameters({ id: 'G', type: 'Gain' }, { samplePeriod: '1e-5', samplePhase: '1e-5' }, undefined, true).error).toBeTruthy();
    expect(parseParameters({ id: 'S', type: 'Ramp' }, { samplePeriod: '', samplePhase: '0' }, undefined, true))
      .toMatchObject({ error: null, patch: { samplePeriod: 0, samplePhase: 0 } });
    expect(parseParameters({ id: 'A', type: 'ADC' }, { bits: '33' }, undefined, true).error).toBeTruthy();
    expect(parseParameters({ id: 'A', type: 'ADC' }, { bits: '8', lowerLimit: '2', upperLimit: '1' }, undefined, true).error).toBeTruthy();
  });
});
