/// <reference types="vite/client" />
import { describe, expect, it } from 'vitest';
import buck from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import {
  CommandHistory, createAddComponentCommand, createAddConnectionCommand, createEmptyDocument, createRemoveComponentCommand,
  ensureDocumentView, insertMeter, measurementChoices, resolveAllWorldPorts, solvedOutput, validateCircuitDomain,
  type CanvasCommand, type ElectricalPickup, type SchematicDocument,
} from '@ddea/canvas';
import { wireGraph } from '../../canvas/src/wireSegments.js';
import { buildCircuitScene } from '../../canvas/src/circuitScene.js';
import { buildScopeWiring } from '../../canvas/src/scopeWiring.js';
import { circuitTarget } from '../src/circuitExperiment.js';
import { voltagePair } from '../src/voltageProbe.js';
import {
  incompleteWiring, instrumentCommand, instrumentDiagram, resolveCircuitDocument, scopeSignalIds, withMeasurementPlan,
} from '../src/measurements.js';

const pin = (instanceId: string, portId: string) => ({ instanceId, portId });
const wire = (a: string, p: string, b: string, n: string) => createAddConnectionCommand({ from: pin(a, p), to: pin(b, n) });
const a = { x: 40, y: 100 }, b = { x: 300, y: 100 }, c = { x: 170, y: 190 }, tap = { x: 170, y: 100 };

function setup(fork = false, manual = false) {
  const model = ensureDocumentView(circuitTarget(createEmptyDocument('circuit')));
  model.components = [
    { id: 'V', type: 'Voltage', p: 'bus', n: '0', value: 12 },
    { id: 'R', type: 'R', p: 'bus', n: '0', value: 6, powerRole: 'loss' },
    ...(fork ? [{ id: 'R2', type: 'R', p: 'bus', n: '0', value: 3 }] : []),
  ];
  model.view!.components = { V: { x: 40, y: 135 }, R: { x: 344, y: 100 }, R2: { x: 214, y: 190 }, S: { x: 560, y: 200 } };
  model.view!.instruments = { components: [{ id: 'S', type: 'Scope', inputCount: 8 }], connections: [] };
  if (manual) model.view!.terminalLinks = [{ id: 'branch', from: pin('V', 'p'), to: pin('R', 'p') }];
  const history = new CommandHistory(withMeasurementPlan(model));
  const raw = () => history.getDocument();
  const diagram = () => instrumentDiagram(raw());
  const edit = (cmd: CanvasCommand) => history.pushCommand(instrumentCommand(raw(), cmd));
  const graph = wireGraph('bus', [{ key: 'term:V.p', point: a }, { key: 'term:R.p', point: b },
    ...(fork ? [{ key: 'term:R2.p', point: c }] : [])],
    [{ id: manual ? 'branch' : undefined, path: [a,b] }, ...(fork ? [{ path: [tap,c] }] : [])], fork ? [tap] : []);
  const pickup: ElectricalPickup = { scope: pin('S', 'in6'), graph, keys: graph.segments.map(s => s.key), tap };
  return { history, raw, diagram, edit, pickup };
}

describe('接线决定观测与计算', () => {
  it('电气线拖到示波器进入测量选择，普通信号直接送入目标端口', () => {
    const { diagram, raw, edit } = setup();
    edit(createAddComponentCommand({ id: 'K', type: 'Constant', value: 2 }));
    const doc = diagram();
    const ports = resolveAllWorldPorts(doc);
    const locate = (id: string, name: string) => ports.find(p => p.resolved.ownerId === id && p.resolved.port.portId === name)!;
    const scene = buildCircuitScene(doc, validateCircuitDomain(doc), ports, new Map());
    const wiring = buildScopeWiring(doc, ports, new Map(), scene);
    const result = wiring.branch(locate('S', 'in6'), tap, 2);
    expect(result).toMatchObject({ pickup: { scope: pin('S', 'in6') } });
    const fromPin = wiring.connect(locate('R', 'p'), locate('S', 'in7'));
    expect(fromPin).toMatchObject({ pickup: { scope: pin('S', 'in7'), terminal: pin('R', 'p') } });
    expect(wiring.connect(locate('S', 'in7'), locate('R', 'p'))).toEqual(fromPin);
    expect(wiring.connect(locate('K', 'out'), locate('S', 'in6'))).not.toHaveProperty('pickup');
    expect(raw().experiment?.measurementPlan).toEqual({ version: 1, channels: [], analysis: false });
    if (!('pickup' in fromPin) || !fromPin.pickup) throw new Error('未提供测量选择。');
    edit(insertMeter(doc, fromPin.pickup, { type: 'MeasurementProbe', reverse: false, reference: '0' }));
    expect(diagram().connections?.some(w => w.from.instanceId === 'R' && w.to.instanceId === 'MeasurementProbe_1')).toBe(true);
  });

  it.each([false, true])('自动串入电流表，两侧节点分开且保留全部分支，反接 %s', reverse => {
    const { history, raw, diagram, edit, pickup } = setup(true);
    const before = structuredClone(raw());
    const options = measurementChoices(diagram(), pickup);
    expect(options.branches).toHaveLength(3);
    expect(() => insertMeter(diagram(), pickup, { type: 'Ammeter', reverse })).toThrow('具体支路');
    expect(raw()).toEqual(before);
    expect(new Set(options.branches.map(item => item.label)).size).toBe(3);
    const branch = options.branches.find(item => item.label.endsWith('→ R2.p'))!;
    edit(insertMeter(diagram(), pickup, { type: 'Ammeter', branch: branch.key, reverse }));
    const [source, main, extra, meter] = raw().components!;
    expect(main.p).toBe(source.p);
    expect(extra.p).not.toBe(source.p);
    expect([meter.p, meter.n]).toEqual(reverse ? [extra.p, source.p] : [source.p, extra.p]);
    expect(incompleteWiring(raw())).toBeUndefined();
    expect(scopeSignalIds(raw(), 'S')).toEqual(['I["Ammeter_1"]']);
    expect(raw().view?.openNets).toBeUndefined();
    const after = raw();
    history.undo();
    expect(raw()).toEqual(before);
    history.redo();
    expect(raw()).toEqual(after);
    expect(validateCircuitDomain(diagram()).diagnostics).toEqual([]);
  });

  it('回流线上串入电流表，保留直接接在负载负端且部分引线与母线重合的电压表', () => {
    const { raw, diagram, edit } = setup();
    edit(createAddComponentCommand({ id: 'M', type: 'MeasurementProbe' }));
    edit(wire('R', 'p', 'M', 'p'));
    edit(wire('R', 'n', 'M', 'n'));
    edit(wire('M', 'out', 'S', 'in1'));
    const lead = diagram().connections!.find(w => w.to.instanceId === 'M' && w.to.portId === 'n')!;
    const graph = wireGraph('0', [{ key: 'term:V.n', point: a }, { key: 'term:R.n', point: b },
      { key: 'term:M.n', point: c }], [{ path: [a,tap,b] }, { id: lead.id, path: [tap,c] }], [tap], a);
    const pickup = { scope: pin('S', 'in2'), graph, keys: graph.segments.map(s => s.key), tap: b };
    const branch = measurementChoices(diagram(), pickup).branches.find(item => item.label.endsWith('→ R.n'))!;
    edit(insertMeter(diagram(), pickup, { type: 'Ammeter', reverse: true, branch: branch.key }));
    const load = raw().components!.find(part => part.id === 'R')!;
    expect(load.n).not.toBe('0');
    expect(incompleteWiring(raw())).toBeUndefined();
    expect(scopeSignalIds(raw(), 'S')).toEqual(['V' + JSON.stringify(['bus', load.n]), 'I["Ammeter_1"]']);
  });

  it.each(['负载', '母线', '电感'])('在电感与并联负载间串表，保留接在%s上的反馈电压表', source => {
    const load = 'VariableResistor_10', probe = 'MeasurementProbe_1';
    const original = JSON.parse(buck);
    delete original.experiment.step;
    original.experiment.signals = [{ id: 'Step_load', type: 'Step', stepTime: 0.005, initialValue: 240, finalValue: 10 }];
    original.components = original.components.filter((c: { id: string }) => c.id !== 'load');
    original.components.push({ id: load, type: 'VariableResistor', p: 'out', n: '0', resistanceSource: 'Step_load' });
    const model = resolveCircuitDocument(original);
    const view = model.view!, instruments = view.instruments!;
    instruments.components.push({ id: 'Scope_9', type: 'Scope', inputCount: 4 });
    const lead = instruments.connections.find(w => w.to.instanceId === probe && w.to.portId === 'p')!;
    if (source !== '负载') lead.from = pin('L1', 'n');
    instruments.connections.push({ from: pin(probe, 'out'), to: pin('Scope_9', 'in2') });
    view.terminalLinks = [{ id: 'loadTap', from: pin('L1', 'n'), to: pin(load, 'p') }];
    view.wires.loadTap = { tap, waypoints: [] };
    if (source === '母线') view.wires[lead.id!] = { tap, waypoints: [] };
    const history = new CommandHistory(withMeasurementPlan(model));
    const before = history.getDocument();
    // 在画布上表笔与母线重叠的引线被裁掉，C1.p 仅由原生节点连接，没有显式连线。
    const tip = { x: tap.x, y: 20 };
    const graph = wireGraph('out', [{ key: 'term:L1.n', point: a }, { key: 'term:C1.p', point: b },
      { key: 'term:' + load + '.p', point: c }, { key: 'term:' + probe + '.p', point: tip }],
      [{ path: [a,b] }, { id: 'loadTap', path: [tap,c] }, { id: lead.id, path: [tap,tip] }], [tap]);
    const pickup = { graph, keys: [graph.segments[0].key], tap: { x: 100, y: 100 }, scope: pin('Scope_9', 'in3') };
    const diagram = instrumentDiagram(before);
    const [branch] = measurementChoices(diagram, pickup).branches;
    expect(branch.label).toBe('L1.n → C1.p、VariableResistor_10.p');
    history.pushCommand(instrumentCommand(before, insertMeter(diagram, pickup,
      { type: 'Ammeter', reverse: false, branch: branch.key })));
    const after = history.getDocument();
    for (const doc of [after, resolveCircuitDocument(JSON.parse(JSON.stringify(after)))]) {
      const get = (id: string) => doc.components!.find(c => c.id === id)!;
      const p = get('L1').n, n = get('C1').p;
      expect(n).not.toBe(p);
      expect(get(load).p).toBe(n);
      expect(get('Ammeter_1')).toMatchObject({ p, n });
      expect(doc.view?.terminalLinks?.find(w => w.id === 'loadTap')?.from).toEqual(pin('C1', 'p'));
      const feedback = { p: source === '电感' ? p : n, n: '0' };
      expect(voltagePair(instrumentDiagram(doc), probe)).toEqual(feedback);
      expect(doc.experiment?.feedback).toEqual(feedback);
      expect(scopeSignalIds(doc, 'Scope_9')).toEqual(['V' + JSON.stringify([feedback.p, '0']), 'I["Ammeter_1"]']);
      expect(incompleteWiring(doc)).toBeUndefined();
    }
    history.undo();
    expect(history.getDocument()).toEqual(before);
    history.redo();
    expect(history.getDocument()).toEqual(after);
  });

  it('手工连接的支路也能串表，保存重开保持一致', () => {
    const { raw, diagram, edit, pickup } = setup(false, true);
    edit(insertMeter(diagram(), pickup, { type: 'Ammeter', reverse: false, branch: 'branch' }));
    const [source, load, meter] = raw().components!;
    expect(meter.p).toBe(source.p);
    expect(meter.n).toBe(load.p);
    expect(meter.p).not.toBe(meter.n);
    expect(incompleteWiring(raw())).toBeUndefined();
    const reopened: SchematicDocument = resolveCircuitDocument(JSON.parse(JSON.stringify(raw())));
    expect(withMeasurementPlan(reopened)).toEqual(raw());
  });

  it('在手工连接的分叉母线入口串表，所有负载仍位于同一侧', () => {
    const { raw, diagram, edit, pickup } = setup(true, true);
    const branches = measurementChoices(diagram(), pickup).branches;
    const branch = branches.find(item => item.label.startsWith('V.p → '))!;
    edit(insertMeter(diagram(), pickup, { type: 'Ammeter', reverse: false, branch: branch.key }));
    const [source, load, extra, meter] = raw().components!;
    expect(meter.p).toBe(source.p);
    expect(load.p).toBe(meter.n);
    expect(extra.p).toBe(meter.n);
    expect(meter.p).not.toBe(meter.n);
    expect(incompleteWiring(raw())).toBeUndefined();
  });

  it('隔离支路只提供本地参考点', () => {
    const { diagram, pickup } = setup();
    const doc = diagram();
    for (const part of doc.components!) if (part.n === '0') part.n = 'isolated/0';
    doc.components!.push({ id: 'other', type: 'Voltage', p: 'other', n: '0', value: 48 });
    const choices = measurementChoices(doc, pickup);
    expect(choices.reference?.node).toEqual('isolated/0');
    expect([...choices.references.keys()]).toEqual(['isolated/0']);
    expect(() => insertMeter(doc, pickup, { type: 'MeasurementProbe', reference: '0', reverse: false })).toThrow('同一电气域');
  });

  it('电压测量不改动原网，选择参考点并反向，重复记录按端口排序', () => {
    const { raw, diagram, edit, pickup } = setup();
    const parts = structuredClone(raw().components);
    edit(insertMeter(diagram(), pickup, { type: 'MeasurementProbe', reference: '0', reverse: true }));
    edit(wire('MeasurementProbe_1', 'out', 'S', 'in8'));
    expect(raw().components).toEqual(parts);
    expect(scopeSignalIds(raw(), 'S')).toEqual(['V["0","bus"]','V["0","bus"]']);
    expect(raw().experiment?.measurementPlan).toEqual({ version: 1, channels: ['V["0","bus"]'], analysis: false });
    expect(() => insertMeter(diagram(), pickup, { type: 'MeasurementProbe', reference: '0', reverse: false })).toThrow('占用');
  });

  it('功率、能量和整机分析互相独立，断开输出后不再申请测量', () => {
    const { raw, diagram, edit, pickup } = setup();
    const request = () => raw().experiment?.measurementPlan;
    edit(createAddComponentCommand({ id: 'empty', type: 'EnergyMeter', targetId: 'R' }));
    expect(request()).toMatchObject({ channels: [], analysis: false });
    edit(insertMeter(diagram(), pickup, { type: 'PowerMeter', targetId: 'R', reverse: false }));
    expect(request()).toMatchObject({ channels: ['W["R",1]'], analysis: false });
    edit(insertMeter(diagram(), { ...pickup, scope: pin('S','in7') }, { type: 'EnergyMeter', targetId: 'R', reverse: true }));
    expect(request()).toMatchObject({ channels: ['W["R",1]', 'J["R",-1]'], analysis: false });
    edit(createAddComponentCommand({ id: 'Report', type: 'SystemAnalysis' }));
    expect(request()).toMatchObject({ analysis: true });
    edit(createRemoveComponentCommand('S'));
    expect(request()).toEqual({ version: 1, channels: [], analysis: true });
    edit(createRemoveComponentCommand('Report'));
    expect(request()).toEqual({ version: 1, channels: [], analysis: false });
  });

  it('电感、开关和电压源可展开电流，电阻没有额外端口，带串联寄生的电容不直接提供端电压', () => {
    for (const type of ['L', 'IGBT', 'Voltage']) expect(solvedOutput({ id: 'X', type })?.portId).toBe('current');
    expect(solvedOutput({ id: 'R', type: 'R' })).toBeUndefined();
    expect(solvedOutput({ id: 'C', type: 'C' })?.portId).toBe('voltage');
    expect(solvedOutput({ id: 'C', type: 'C', modelLevel: 'engineering', esr: 0.1 })).toBeUndefined();
    const { raw, diagram, edit } = setup();
    edit(createAddComponentCommand({ id: 'L', type: 'L', p: 'bus', n: '0', value: 1e-3 }, { x: 200, y: 300, showMeasurements: true }));
    expect(resolveAllWorldPorts(diagram()).some(p => p.resolved.ownerId === 'L' && p.resolved.port.portId === 'current')).toBe(true);
    edit(wire('L', 'current', 'S', 'in7'));
    expect(scopeSignalIds(raw())).toEqual(['I["L"]']);
  });
});
