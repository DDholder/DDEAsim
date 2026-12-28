/// <reference types="vite/client" />
import { describe, expect, it } from 'vitest';
import {
  CommandHistory, computeModelDigest, createAddComponentCommand, createAddConnectionCommand, createEmptyDocument,
  createMoveNodeCommand, createRemoveComponentCommand, createRemoveConnectionCommand, createRemoveSelectionCommand,
  createSetWireLayoutCommand, createUpdateComponentPropsCommand, resolveAllWorldPorts, validateSchematic,
  type CanvasCommand, type SchematicDocument,
} from '@ddea/canvas';
import openFixture from '../../../../tests/app/fixtures/a4/v09_model_diff/buck_l2_valid.ddec?raw';
import fixture from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import { controllerFrequencyIssue, controllerPwmId, driveError, projectDrive } from '../src/controllerWiring.js';
import { incompleteWiring, instrumentCommand, instrumentDiagram, resolveCircuitDocument, scopeSignalIds } from '../src/measurements.js';
import { circuitTarget } from '../src/circuitExperiment.js';
import { voltagePair } from '../src/voltageProbe.js';
import { signalDefaults } from '../src/signals.js';
import { restoreEditorDraft, serializeEditorDraft } from '../src/editorDraft.js';

function setup(doc: SchematicDocument = JSON.parse(fixture)) {
  const history = new CommandHistory(resolveCircuitDocument(doc));
  const raw = () => history.getDocument();
  const diagram = () => projectDrive(instrumentDiagram(raw()));
  const edit = (cmd: CanvasCommand) => history.pushCommand(instrumentCommand(raw(), cmd));
  const connect = (from: string, pin = 'out', to = 'PWM_1', input = 'in') => edit(createAddConnectionCommand({
    from: { instanceId: from, portId: pin }, to: { instanceId: to, portId: input },
  }));
  const disconnect = (id: string, port: string) => {
    const wire = diagram().connections!.find(w => w.to.instanceId === id && w.to.portId === port)!;
    edit(createRemoveConnectionCommand(wire.id!));
  };
  const add = (id: string, type: string, params = {}) =>
    edit(createAddComponentCommand({ id, type, ...params }));
  const reopen = () => setup(JSON.parse(JSON.stringify(raw())));
  return { raw, history, diagram, edit, connect, disconnect, add, reopen };
}

describe('移动器件时保留手动走线', () => {
  it('移动展开的电压表只改表笔侧引线，原生工程、反馈、远端折点和草稿往返均保持一致', () => {
    const { raw, diagram, edit, history } = setup();
    const id = 'MeasurementProbe_1';
    const d = diagram();
    const w = d.connections!.find(c => c.to.instanceId === id && c.to.portId === 'p')!;
    const ports = resolveAllWorldPorts(d);
    const pin = (owner: string, port: string) => ports.find(p => p.resolved.ownerId === owner && p.resolved.port.portId === port)!.position;
    const a = pin(w.from.instanceId, w.from.portId), b = pin(id, 'p');
    const rest = [a, { x: a.x, y: 50 }, { x: b.x + 110, y: 50 }, { x: b.x + 110, y: b.y + 90 }];
    const last = { x: b.x + 50, y: b.y + 90 };
    const points = [...rest, last, { x: last.x, y: b.y }, b];
    edit(createSetWireLayoutCommand(w.id!, undefined, { waypoints: points }));
    const previous = raw();
    const digest = computeModelDigest(previous);
    const pos = d.view!.components[id];
    edit(createMoveNodeCommand('component', id, pos, { ...pos, x: pos.x + 10, y: pos.y + 20 }));
    const after = raw();
    const saved = restoreEditorDraft(serializeEditorDraft(after, digest), previous, digest);
    expect(saved.view?.wires[w.id!].waypoints).toEqual([...rest, last,
      { x: last.x, y: b.y + 20 }, { x: b.x + 10, y: b.y + 20 }]);
    expect(saved.view?.netRoutes).toEqual(after.view?.netRoutes);
    expect(computeModelDigest(after)).toBe(digest);
    expect(after.experiment?.feedback).toEqual(previous.experiment?.feedback);
    expect(incompleteWiring(saved)).toBeUndefined();
    history.undo();
    expect(raw()).toEqual(previous);
    history.redo();
    expect(raw()).toEqual(after);
  });
});

describe('删除并联支路保留同网测量', () => {
  it.each([true, false])('删除负载后电压表、示波器和闭环反馈仍接输出和地，阶跃负载 %s', step => {
    const doc = JSON.parse(fixture);
    if (!step) delete doc.experiment.step;
    const { history, edit, add, raw, diagram, reopen } = setup(doc);
    add('Scope_9', 'Scope');
    edit(createAddConnectionCommand({ id: 'tap', from: { instanceId: 'load', portId: 'p' },
      to: { instanceId: 'Scope_9', portId: 'in1' } }, undefined, { x: 560, y: 100 }));
    const before = raw();
    const pair = { p: 'out', n: '0' };
    expect(voltagePair(diagram(), 'MeasurementProbe_1')).toEqual(pair);
    edit(createRemoveSelectionCommand(['load'], []));
    const after = raw();
    expect(after.components).toEqual(before.components!.filter(c => c.id !== 'load'));
    expect(after.experiment?.step).toBeUndefined();
    for (const current of [{ raw, diagram }, reopen()]) {
      const expanded = current.diagram();
      expect(voltagePair(expanded, 'MeasurementProbe_1')).toEqual(pair);
      expect(current.raw().experiment?.feedback).toEqual(pair);
      expect(incompleteWiring(current.raw())).toBeUndefined();
      expect(scopeSignalIds(current.raw(), 'Scope_9')).toEqual(['V["out","0"]']);
      expect(current.raw().view?.wires.tap.tap).toEqual({ x: 560, y: 100 });
      expect(expanded.connections?.some(w => [w.from, w.to].some(p => p.instanceId === 'load'))).toBe(false);
      expect(validateSchematic(expanded).diagnostics).toEqual([]);
    }
    history.undo();
    expect(raw()).toEqual(before);
    history.redo();
    expect(raw()).toEqual(after);
  });

  it('批量删除不恢复明确删除的表笔线，也不跨接已失去全部端子的节点', () => {
    const { diagram, edit } = setup();
    const negative = diagram().connections!.find(w => w.to.instanceId === 'MeasurementProbe_1' && w.to.portId === 'n')!;
    edit(createRemoveSelectionCommand(['C1', 'load'], [negative.id!]));
    const probe = () => diagram().connections!.filter(w => w.to.instanceId === 'MeasurementProbe_1');
    expect(probe().map(w => w.from)).toEqual([{ instanceId: 'L1', portId: 'n' }]);
    edit(createRemoveComponentCommand('L1'));
    expect(probe()).toEqual([]);
  });

  it('手动从负载两端引出的并联支路保留节点和接点，明确选中的线仍会删除', () => {
    const { edit, history, add, raw, reopen } = setup();
    add('R2', 'R', { value: 10 });
    for (const portId of ['p', 'n']) {
      edit(createAddConnectionCommand({ id: portId, from: { instanceId: 'load', portId },
        to: { instanceId: 'R2', portId } }, undefined, { x: 600, y: portId === 'p' ? 100 : 260 }));
    }
    const before = raw();
    edit(createRemoveComponentCommand('load'));
    const saved = reopen();
    expect(saved.raw().components?.find(c => c.id === 'R2')).toMatchObject({ p: 'out', n: '0' });
    expect(saved.raw().view?.wires).toEqual(before.view?.wires);
    expect(saved.raw().view?.terminalLinks?.map(w => w.id)).toEqual(['p', 'n']);
    expect(voltagePair(saved.diagram(), 'MeasurementProbe_1')).toEqual({ p: 'out', n: '0' });
    expect(validateSchematic(saved.diagram()).diagnostics).toEqual([]);
    history.undo();
    edit(createRemoveSelectionCommand(['load'], ['n']));
    const branch = raw().components?.find(c => c.id === 'R2');
    expect(branch?.p).toBe('out');
    expect(branch?.n).toBeUndefined();
    expect(voltagePair(reopen().diagram(), 'MeasurementProbe_1')).toEqual({ p: 'out', n: '0' });
  });

  it('删除手工布线的起点后，余下的两个端子和表笔仍然同网', () => {
    const { edit, add, connect, raw, reopen } = setup();
    for (const id of ['R2', 'R3']) {
      add(id, 'R', { value: 20 });
      connect('load', 'p', id, 'p');
      connect('C1', 'n', id, 'n');
    }
    edit(createRemoveSelectionCommand(['load', 'C1', 'L1'], []));
    expect(raw().components?.filter(c => ['R2', 'R3'].includes(c.id)).map(c => c.p)).toEqual(['out', 'out']);
    const links = raw().view?.terminalLinks?.filter(w => w.to.portId === 'p');
    expect(links).toHaveLength(1);
    expect(links![0].from.instanceId).not.toBe(links![0].to.instanceId);
    expect(voltagePair(reopen().diagram(), 'MeasurementProbe_1')).toEqual({ p: 'out', n: '0' });
  });
});

describe('旧独立开环的首次导入', () => {
  it('原占空比转成普通数值源和 PWM，不改动原件、资源或器件模型', () => {
    const doc = JSON.parse(openFixture);
    const { raw, diagram, edit, reopen, disconnect } = setup(doc);
    expect(doc).toEqual(JSON.parse(openFixture));
    expect(raw().ports).toEqual([]);
    expect(raw().experiment).toMatchObject({
      workload: { kind: 'circuit-l1' }, samplePeriod: 1e-7, maxStep: 1e-7, endTime: 0.005,
      drives: [{ id: 'PWM_1', frequency: 100000, duty: 0.5 }],
    });
    expect(raw().experiment?.workload).toEqual({ kind: 'circuit-l1' });
    expect(raw().experiment?.switchFrequency).toBeUndefined();
    expect(raw().resources).toEqual(doc.resources);
    expect(raw().components).toEqual(doc.components.map((c: { id: string }) =>
      c.id === 'Q1' ? { ...c, drive: 'PWM_1' } : c));
    expect(diagram().components?.slice(-2)).toMatchObject([
      { id: 'Constant_1', type: 'Constant', value: 0.5 }, { id: 'PWM_1', type: 'PWM' }]);
    expect(diagram().connections).toHaveLength(3);
    expect(validateSchematic(diagram()).diagnostics).toEqual([]);
    expect(incompleteWiring(raw())).toBeUndefined();
    edit(createUpdateComponentPropsCommand('Constant_1', { value: 0.35 }));
    expect(reopen().raw().experiment?.drives).toMatchObject([{ id: 'PWM_1', duty: 0.35 }]);
    disconnect('PWM_1', 'in');
    expect(incompleteWiring(reopen().raw())).toContain('占空比');
  });

  it('保留额外端口，示波器改接真实电压表，奇数个时钟的载波保留原脉宽', () => {
    const doc = JSON.parse(openFixture);
    doc.experiment.switchFrequency = 1e7 / 101;
    const extra = { ...doc.ports[1], portId: 'sense' };
    doc.ports.push(extra);
    doc.view = { instruments: { components: [{ id: 'S', type: 'Scope' }], connections: [
      { from: { instanceId: 'self', portId: 'vout' }, to: { instanceId: 'S', portId: 'in1' } },
      { from: { instanceId: 'self', portId: 'duty' }, to: { instanceId: 'S', portId: 'in2' } },
    ] } };
    const { raw, diagram } = setup(doc);
    expect(raw().ports).toEqual([extra]);
    expect(raw().experiment?.drives).toMatchObject([{ duty: 51 / 101 }]);
    expect(scopeSignalIds(raw())).toEqual(['V["out","0"]', 'Constant_1.out']);
    expect(diagram().connections?.find(w => w.to.portId === 'in1')?.from.instanceId).toBe('MeasurementProbe_1');
    expect(diagram().connections?.find(w => w.to.portId === 'in2')?.from.instanceId).toBe('Constant_1');
    expect(incompleteWiring(raw())).toBeUndefined();
  });

  it('旧长记录满足通用采样预算，保留显式设置', () => {
    const doc = JSON.parse(openFixture);
    doc.experiment.endTime = 1;
    const restored = resolveCircuitDocument(doc);
    expect(restored.experiment?.maxStep).toBe(1e-7);
    expect((Math.ceil(1 / Number(restored.experiment?.samplePeriod)) + 1) * 10).toBeLessThanOrEqual(8e6);
    doc.experiment.samplePeriod = 4e-6;
    doc.experiment.maxStep = 2e-7;
    expect(resolveCircuitDocument(doc).experiment).toMatchObject({ samplePeriod: 4e-6, maxStep: 2e-7 });
  });

  it('保留通用工程和真实参与端口依赖的同名接口', () => {
    const doc = JSON.parse(openFixture);
    doc.experiment.workload = { kind: 'circuit-l1' };
    const opened = resolveCircuitDocument(doc);
    expect(opened).toEqual({ ...doc, experiment: { ...doc.experiment, measurementPlan: { version: 1, channels: [], analysis: false } } });
    expect(resolveCircuitDocument(opened)).toBe(opened);
    doc.experiment.workload = { kind: 'buck-g1', mode: 'open' };
    doc.ports.push({ ...doc.ports[1], portId: 'sense', directInputs: ['duty'] });
    expect(resolveCircuitDocument(doc)).toBe(doc);
  });
});

describe('控制器与标准表计、调制器的实际接线', () => {
  it('实例和两侧接口可独立更名，测量与 PWM 均按声明绑定', () => {
    const doc = JSON.parse(fixture);
    doc.instances[0].instanceId = 'regulator';
    doc.instances[0].targetProjectId = 'custom';
    doc.ports[0].portId = 'command';
    doc.ports[1].portId = 'sense';
    doc.connections = [
      { from: { instanceId: 'self', portId: 'sense' }, to: { instanceId: 'regulator', portId: 'sample' } },
      { from: { instanceId: 'regulator', portId: 'ratio' }, to: { instanceId: 'self', portId: 'command' } },
    ];
    doc.components[1].drive = 'command';
    doc.experiment.feedback = { p: 'in', n: 'sw' };
    const { raw, add, connect, diagram, disconnect, reopen } = setup(doc);
    expect(diagram().ports).toHaveLength(0);
    expect(validateSchematic(diagram()).diagnostics).toEqual([]);
    expect(incompleteWiring(raw())).toBeUndefined();
    expect(controllerPwmId(raw())).toBe('PWM_1');
    expect(controllerPwmId(diagram())).toBe('PWM_1');
    add('S', 'Scope');
    connect('MeasurementProbe_1', 'out', 'S', 'in1');
    connect('regulator', 'ratio', 'S', 'in2');
    connect('PWM_1', 'out', 'S', 'in3');
    expect(scopeSignalIds(raw())).toEqual(['V["in","sw"]', 'Y["command"]', 'G["command"]']);
    disconnect('regulator', 'sample');
    expect(incompleteWiring(raw())).toContain('电压表输出');
    expect(raw().view?.controllerWiring).toBe(1);
    const digest = computeModelDigest(raw());
    const draft = restoreEditorDraft(serializeEditorDraft(raw(), digest), raw(), digest);
    expect(incompleteWiring(draft)).toContain('电压表输出');
    connect('MeasurementProbe_1', 'out', 'regulator', 'sample');
    expect(incompleteWiring(reopen().raw())).toBeUndefined();
    expect(incompleteWiring(restoreEditorDraft(serializeEditorDraft(raw(), digest), raw(), digest))).toBeUndefined();
    expect(reopen().raw().connections).toEqual(doc.connections);
  });

  it('仅同步控制器的载波受硬件时基约束，停止时间与普通 PWM 频率不受限', () => {
    for (const hz of [10000, 100000, 500000, 1e7 / 77]) expect(controllerFrequencyIssue(hz)).toBeUndefined();
    for (const hz of [0, 9000, 500001, 120000]) expect(controllerFrequencyIssue(hz)).toContain('100 ns');
    const { raw, edit } = setup();
    edit(createUpdateComponentPropsCommand('PWM_1', { switchFrequency: 120000 }));
    expect(incompleteWiring(raw())).toContain('100 ns');
    const independent = setup(circuitTarget(createEmptyDocument('circuit')));
    independent.add('Q', 'IGBT', { p: 'a', n: 'b' });
    independent.add('P', 'PWM', { switchFrequency: 120000 });
    independent.add('K', 'Constant', { value: 0.5 });
    independent.connect('K', 'out', 'P');
    independent.connect('P', 'out', 'Q', 'drive');
    independent.connect('P', 'ref', 'Q', 'n');
    expect(controllerPwmId(independent.raw())).toBeUndefined();
    expect(incompleteWiring(independent.raw())).toBeUndefined();
  });

  it('额外工程端口保持独立，旧接线布局和断口草稿移入新图且不改原文件', () => {
    const doc = JSON.parse(fixture);
    doc.ports.push({ ...doc.ports[1], portId: 'aux' });
    doc.view.wires = { 'buck:gate': { waypoints: [{ x: 199, y: 188 }] } };
    const a = { x: 200, y: 308 }, b = { x: 200, y: 134 };
    doc.view.openNets = [{ netId: 'cut', pins: [{ key: 'term:BuckPWM.out', point: a }, { key: 'term:Q1.drive', point: b }],
      segments: [{ key: 'cut_1', path: [a, b], wireId: 'buck:gate' }], removed: ['cut_1'] }];
    const before = JSON.stringify(doc);
    const { raw, diagram, add, reopen } = setup(doc);
    expect(driveError(raw())).toContain('已断开');
    expect(diagram().ports.map(p => p.portId)).toEqual(['aux']);
    expect(controllerPwmId(diagram())).toBe('PWM_1');
    const gate = diagram().connections!.find(w => w.to.portId === 'drive')!;
    expect(diagram().view?.wires[gate.id!]).toEqual(doc.view.wires['buck:gate']);
    add('S', 'Scope');
    expect(JSON.stringify(doc)).toBe(before);
    expect(reopen().raw().view?.openNets?.[0]).toEqual({ netId: 'cut', removed: ['cut_1'],
      pins: [{ key: 'term:PWM_1.out', point: a }, { key: 'term:Q1.drive', point: b }],
      segments: [{ key: 'cut_1', path: [a, b], wireId: gate.id }] });
    expect(reopen().raw().ports).toEqual(doc.ports);
  });

  it('手工修改旧电压表的显示接线不能覆盖实际反馈或装作已完成', () => {
    const { raw } = setup();
    const doc = JSON.parse(JSON.stringify(raw())) as SchematicDocument;
    const probe = doc.view!.instruments!.connections.find(w => w.to.portId === 'p')!;
    probe.from = { instanceId: 'Vin', portId: 'p' };
    expect(incompleteWiring(doc)).toContain('取样端与模型不一致');
    expect(doc.experiment?.feedback).toEqual({ p: 'out', n: '0' });
    doc.view!.instruments!.connections.splice(doc.view!.instruments!.connections.indexOf(probe), 1);
    expect(incompleteWiring(doc)).toContain('正端');
  });
  it.each([false, true])('打开旧工程仅转换一次并保留原接口，已使用通用实验 %s', generic => {
    const doc = JSON.parse(fixture);
    doc.connections[1].id = 'c_duty';
    const { raw, diagram, edit, disconnect, connect, history, reopen } = setup(generic ? circuitTarget(doc) : doc);
    const before = computeModelDigest(raw());
    expect(raw().experiment?.workload).toEqual({ kind: 'circuit-l1', mode: 'pi' });
    expect(raw().ports).toEqual(doc.ports);
    expect(raw().connections).toEqual(doc.connections);
    expect(resolveCircuitDocument(raw())).toBe(raw());
    const check = (d: SchematicDocument) => {
      expect(d.ports).toEqual([]);
      expect(d.view?.ports).toEqual({});
      expect(d.components?.filter(c => c.type === 'MeasurementProbe')).toEqual([{ id: 'MeasurementProbe_1', type: 'MeasurementProbe' }]);
      expect(d.components?.filter(c => c.type === 'PWM')).toMatchObject([{ id: 'PWM_1', switchFrequency: 100000 }]);
      expect(d.connections?.filter(w => w.from.instanceId === 'self' || w.to.instanceId === 'self')).toEqual([]);
      expect(d.connections?.find(w => w.to.instanceId === 'ctrl_pi')?.from).toEqual({ instanceId: 'MeasurementProbe_1', portId: 'out' });
      expect(d.connections?.find(w => w.to.instanceId === 'PWM_1')?.from).toEqual({ instanceId: 'ctrl_pi', portId: 'duty' });
      expect(validateSchematic(d).diagnostics).toEqual([]);
    };
    check(diagram());
    for (const id of ['PWM_1', 'MeasurementProbe_1']) {
      const target = { x: id === 'PWM_1' ? 200 : 900, y: 300 };
      edit(createMoveNodeCommand('component', id, diagram().view!.components[id], target));
      expect(reopen().diagram().view?.components[id]).toMatchObject(target);
    }
    disconnect('PWM_1', 'in');
    expect(driveError(raw())).toContain('未接');
    history.undo();
    check(diagram());
    history.redo();
    expect(driveError(reopen().raw())).toContain('未接');
    connect('ctrl_pi', 'duty');
    expect(incompleteWiring(raw())).toBeUndefined();
    expect(computeModelDigest(raw())).toEqual(before);
    check(reopen().diagram());
  });

  it('改接正负表笔后从新测点反馈，示波器独立分支与撤销重做均有效', () => {
    const { raw, diagram, add, connect, disconnect, history, reopen } = setup();
    add('S', 'Scope');
    connect('MeasurementProbe_1', 'out', 'S', 'in1');
    connect('ctrl_pi', 'duty', 'S', 'in2');
    connect('PWM_1', 'out', 'S', 'in3');
    expect(scopeSignalIds(raw())).toEqual(['V["out","0"]', 'Y["duty"]', 'G["duty"]']);
    disconnect('MeasurementProbe_1', 'p');
    expect(raw().experiment?.feedback).toBeUndefined();
    expect(incompleteWiring(raw())).toContain('正端');
    connect('Vin', 'p', 'MeasurementProbe_1', 'p');
    disconnect('MeasurementProbe_1', 'n');
    expect(incompleteWiring(raw())).toContain('负端');
    connect('MeasurementProbe_1', 'n', 'Q1', 'n');
    expect(incompleteWiring(raw())).toBeUndefined();
    expect(reopen().raw().experiment?.feedback).toEqual({ p: 'in', n: 'sw' });
    expect(scopeSignalIds(raw())[0]).toBe('V["in","sw"]');
    expect(validateSchematic(diagram()).diagnostics).toEqual([]);
    history.undo();
    expect(incompleteWiring(raw())).toContain('负端');
    history.redo();
    disconnect('ctrl_pi', 'vout');
    expect(incompleteWiring(raw())).toContain('电压表输出');
    expect(scopeSignalIds(raw())[0]).toBe('V["in","sw"]');
    connect('MeasurementProbe_1', 'out', 'ctrl_pi', 'vout');
    expect(incompleteWiring(raw())).toBeUndefined();
  });

  it('断开或删除旧表计后不会重建，允许另一只表计接管和替换输入', () => {
    const { raw, diagram, edit, connect, add, reopen } = setup();
    edit(createRemoveComponentCommand('MeasurementProbe_1'));
    expect(incompleteWiring(raw())).toContain('电压表输出');
    expect(reopen().diagram().components?.some(c => c.type === 'MeasurementProbe')).toBe(false);
    for (const id of ['A', 'B']) {
      add(id, 'MeasurementProbe');
      connect(id, 'p', id === 'A' ? 'Vin' : 'load', 'p');
      connect(id, 'n', 'D1', 'p');
      connect(id, 'out', 'ctrl_pi', 'vout');
      expect(raw().experiment?.feedback).toEqual({ p: id === 'A' ? 'in' : 'out', n: '0' });
      expect(diagram().connections?.filter(w => w.to.instanceId === 'ctrl_pi')).toHaveLength(1);
      expect(incompleteWiring(raw())).toBeUndefined();
    }
  });

  it('删除调制器后不会重建，新的普通 PWM 可改频率、电压、门极及参考端', () => {
    const { raw, edit, connect, add, disconnect, reopen } = setup();
    edit(createRemoveComponentCommand('PWM_1'));
    expect(incompleteWiring(raw())).toContain('门极');
    expect(reopen().diagram().components?.some(c => c.type === 'PWM')).toBe(false);
    add('P', 'PWM', { switchFrequency: 50000, gateVoltage: 12 });
    connect('ctrl_pi', 'duty', 'P');
    connect('Q1', 'drive', 'P', 'out');
    expect(driveError(raw())).toContain('负端');
    connect('P', 'ref', 'load', 'n');
    expect(incompleteWiring(raw())).toContain('负端');
    disconnect('load', 'n');
    connect('L1', 'p', 'P', 'ref');
    expect(incompleteWiring(raw())).toBeUndefined();
    expect(raw().experiment).toMatchObject({ switchFrequency: 50000, gateVoltage: 12 });
    edit(createUpdateComponentPropsCommand('P', { switchFrequency: 100000, gateVoltage: 0 }));
    expect(reopen().raw().experiment).toMatchObject({ switchFrequency: 100000, gateVoltage: 0 });
    edit(createRemoveComponentCommand('Q1'));
    expect(incompleteWiring(raw())).toContain('门极');
    add('Q2', 'IGBT', { p: 'in', n: 'sw' });
    connect('P', 'out', 'Q2', 'drive');
    expect(incompleteWiring(raw())).toBeUndefined();
  });

  it('旧断线草稿保留断口，原边界测量改接表计或控制器，已有同名元件不被覆盖', () => {
    const doc = JSON.parse(fixture);
    doc.view.buckDrive = { command: false, source: 'self' };
    doc.view.instruments = { components: [{ id: 'S', type: 'Scope' }, { id: 'MeasurementProbe_1', type: 'Clock' }],
      connections: ['vout', 'duty'].map((portId, i) => ({ from: { instanceId: 'self', portId },
        to: { instanceId: 'S', portId: 'in' + (i + 1) } })) };
    const { diagram, raw, connect } = setup(doc);
    expect(diagram().connections?.some(w => w.to.instanceId === 'PWM_1')).toBe(false);
    expect(driveError(raw())).toContain('未接');
    connect('ctrl_pi', 'duty');
    expect(diagram().connections?.find(w => w.to.portId === 'in1')?.from.instanceId).toBe('MeasurementProbe_2');
    expect(scopeSignalIds(raw())).toEqual(['V["out","0"]', 'Y["duty"]']);
    expect(validateSchematic(diagram()).diagnostics).toEqual([]);
  });

  it('新增调制器继承高电平电压，修改任一路共用电压可一次撤销，频率独立', () => {
    const { raw, add, edit, diagram, history, reopen } = setup();
    edit(createUpdateComponentPropsCommand('PWM_1', { gateVoltage: 12 }));
    add('P', 'PWM', { gateVoltage: 15, switchFrequency: 32100 });
    const voltages = () => diagram().components!.filter(c => c.type === 'PWM').map(c => c.gateVoltage);
    expect(voltages()).toEqual([12, 12]);
    expect(raw().experiment?.gateVoltage).toBe(12);
    edit(createUpdateComponentPropsCommand('P', { gateVoltage: 0 }));
    expect(voltages()).toEqual([0, 0]);
    expect(reopen().raw().experiment?.gateVoltage).toBe(0);
    expect(raw().experiment?.switchFrequency).toBe(100000);
    expect(raw().experiment?.drives).toMatchObject([{ id: 'P', frequency: 32100 }]);
    history.undo();
    expect(voltages()).toEqual([12, 12]);
    expect(raw().experiment?.gateVoltage).toBe(12);
  });

  it('多路 PWM 按各自的实际接线保留独立驱动', () => {
    const doc = circuitTarget(JSON.parse(fixture));
    doc.components!.push({ id: 'Q2', type: 'Switch', p: 'in', n: '0' });
    const { raw, add, connect, edit, reopen } = setup(doc);
    add('P', 'PWM', { switchFrequency: 50000 });
    add('K', 'Constant', { value: 0.35 });
    connect('K', 'out', 'P');
    connect('P', 'out', 'Q2', 'drive');
    connect('P', 'ref', 'Q2', 'n');
    connect('K');
    expect(raw().experiment?.fixedDuty).toBe(0.35);
    connect('ctrl_pi', 'duty');
    expect(incompleteWiring(raw())).toBeUndefined();
    expect(raw().experiment?.fixedDuty).toBeUndefined();
    expect(raw().experiment?.drives).toMatchObject([{ id: 'P', duty: 0.35 }]);
    edit(createRemoveComponentCommand('PWM_1'));
    expect(reopen().diagram().connections?.filter(w => w.from.instanceId === 'P')).toHaveLength(2);
    expect(raw().components?.find(c => c.id === 'Q2')?.drive).toBe('P');
  });

  it.each(['Step', 'Ramp', 'SineWave', 'TriangleWave', 'Sawtooth', 'PulseGenerator', 'Clock'])(
    '%s 可用于独立和原控制器的 PWM，断线后清理旧信号', type => {
      const source = { id: 'X', type, ...signalDefaults(type) };
      const { raw, edit, connect, add, disconnect, history, reopen } = setup();
      add('X', type, source);
      connect('X');
      expect(raw().experiment?.dutySource).toEqual(source);
      expect(reopen().diagram().connections?.find(w => w.to.instanceId === 'PWM_1')?.from.instanceId).toBe('X');
      disconnect('PWM_1', 'in');
      expect(raw().experiment).not.toHaveProperty('dutySource');
      expect(driveError(raw())).toContain('未接');
      history.undo();
      connect('ctrl_pi', 'duty');
      expect(raw().experiment).not.toHaveProperty('dutySource');
      edit(createRemoveComponentCommand('X'));
      const independent = setup(circuitTarget(createEmptyDocument('circuit')));
      independent.add('P', 'PWM', { switchFrequency: 12000 });
      independent.add('X', type, source);
      independent.connect('X', 'out', 'P');
      expect(independent.raw().experiment?.drives).toMatchObject([{ id: 'P', dutySource: source }]);
      independent.disconnect('P', 'in');
      expect((independent.raw().experiment?.drives as unknown[])[0]).not.toHaveProperty('dutySource');
    });

  it('开环 PWM 的实际占空比和门极可分别送入示波器，断开门极测量不改变驱动', () => {
    const doc = JSON.parse(fixture);
    doc.experiment.fixedDuty = 0.4;
    const { raw, add, connect, disconnect, reopen } = setup(doc);
    add('S', 'Scope');
    connect('PWM_1', 'appliedDuty', 'S', 'in2');
    connect('PWM_1', 'out', 'S', 'in3');
    expect(scopeSignalIds(raw(), 'S')).toEqual(['Y["duty"]', 'G["duty"]']);
    expect(reopen().raw().experiment?.measurementPlan).toEqual(raw().experiment?.measurementPlan);
    disconnect('S', 'in3');
    expect(scopeSignalIds(raw())).toEqual(['Y["duty"]']);
    expect(raw().experiment?.fixedDuty).toBe(0.4);
    expect(incompleteWiring(raw())).toBeUndefined();
  });

  it('从无布局的开环工程导入准确参数，数值输入替换后仍能撤销', () => {
    const doc = JSON.parse(fixture);
    delete doc.view;
    doc.experiment.fixedDuty = 0.4;
    const { raw, diagram, edit, add, connect, history } = setup(doc);
    expect(diagram().components?.find(c => c.type === 'Constant')?.value).toBe(0.4);
    add('K', 'Constant', { value: 0.35 });
    connect('K');
    expect(raw().experiment?.fixedDuty).toBe(0.35);
    expect(() => edit(createUpdateComponentPropsCommand('K', { value: 1.1 }))).toThrow('0 至 1');
    edit(createUpdateComponentPropsCommand('K', { value: 0 }));
    expect(raw().experiment?.fixedDuty).toBe(0);
    history.undo();
    expect(raw().experiment?.fixedDuty).toBe(0.35);
    add('S', 'Scope');
    connect('ctrl_pi', 'duty', 'S', 'in1');
    expect(() => scopeSignalIds(raw())).toThrow('PI 不输出');
    connect('ctrl_pi', 'duty');
    expect(raw().experiment).not.toHaveProperty('fixedDuty');
  });

  it('删除控制器后原 PWM 转为普通驱动，不保留子工程接口或反馈', () => {
    const { raw, edit, diagram, add, connect } = setup();
    add('K', 'Constant', { value: 0.2 });
    connect('K');
    edit(createRemoveSelectionCommand(['ctrl_pi'], []));
    expect(raw().instances ?? []).toEqual([]);
    expect(raw().ports).toEqual([]);
    expect(raw().experiment?.workload).toEqual({ kind: 'circuit-l1' });
    expect(raw().experiment?.drives).toMatchObject([{ id: 'PWM_1', duty: 0.2 }]);
    expect(raw().experiment).not.toHaveProperty('feedback');
    expect(diagram().components?.some(c => c.id === 'PWM_1')).toBe(true);
    expect(incompleteWiring(raw())).toBeUndefined();
  });

  it('不改动无控制器的同名工程端口', () => {
    const doc = JSON.parse(fixture);
    delete doc.instances;
    delete doc.connections;
    expect(projectDrive(doc)).toBe(doc);
    expect(resolveCircuitDocument(doc)).toBe(doc);
  });
});
