/// <reference types="vite/client" />
import { describe, expect, it } from 'vitest';
import {
  buckStage, CommandHistory, createAddComponentCommand, createAddConnectionCommand, createRemoveComponentCommand,
  createRemoveConnectionCommand, createUpdateComponentPropsCommand, stripView, validateSchematic,
  type CanvasCommand, type SchematicDocument,
} from '@ddea/canvas';
import fixture from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import { incompleteWiring, instrumentCommand, instrumentDiagram, localInstrumentSignals, resolveCircuitDocument } from '../src/measurements.js';
import { changeResistance, loadError } from '../src/resistance.js';
import { circuitAnalysis } from '../src/circuitAnalysis.js';
import { driveError, projectDrive } from '../src/controllerWiring.js';
import { editSegment, wireGraph } from '../../canvas/src/wireSegments.js';

function setup(legacy = false) {
  const model: SchematicDocument = JSON.parse(fixture);
  if (!legacy) delete model.experiment!.step;
  const history = new CommandHistory(model);
  const raw = () => history.getDocument();
  const diagram = () => instrumentDiagram(raw());
  const edit = (cmd: CanvasCommand) => history.pushCommand(instrumentCommand(raw(), cmd));
  const connect = (from: string, to: string, out = 'out', port = 'resistance') => edit(createAddConnectionCommand({
    from: { instanceId: from, portId: out }, to: { instanceId: to, portId: port },
  }));
  const load = () => raw().components!.find(c => c.id === 'load');
  return { raw, diagram, edit, connect, load, history };
}

describe('按实际阻值输入驱动电气支路', () => {
  it.each([true, false])('断开输入后插入普通电阻，先接 Vin：%s，删线重接和撤销均保留实际节点', vinFirst => {
    const { raw, edit, connect, history } = setup(true);
    const part = (id: string) => raw().components!.find(c => c.id === id)!;
    const a = { x: 80, y: 145 }, b = { x: 152, y: 100 };
    const graph = wireGraph('in', [{ key: 'term:Vin.p', point: a }, { key: 'term:Q1.p', point: b }],
      [{ path: [a, { x: 80, y: 100 }, b] }], []);
    edit(createAddComponentCommand({ id: 'R_7', type: 'R', value: 10 }));
    edit(editSegment(graph, graph.segments[0].key));
    const cut = raw();
    const first = vinFirst ? 'Vin' : 'Q1', second = vinFirst ? 'Q1' : 'Vin';
    connect('R_7', first, 'n', 'p');
    expect(part(first).p).toBe(part('R_7').n);
    expect(part(first).p).not.toBe(part(second).p);
    expect(incompleteWiring(raw())).toContain('R_7');
    expect(projectDrive(instrumentDiagram(raw())).connections?.some(c => c.from.instanceId === 'PWM_1' && c.to.portId === 'drive')).toBe(true);
    history.undo();
    expect(raw()).toEqual(cut);
    history.redo();
    connect(second, 'R_7', 'p', 'p');
    const done = raw();
    expect(part(second).p).toBe(part('R_7').p);
    expect(part('Vin').p).toBe('in');
    expect(part('Q1').p).not.toBe('in');
    expect(buckStage({ ...done, view: undefined })?.inputResistors).toEqual([part('R_7')]);
    expect(driveError(done)).toBeUndefined();
    expect(circuitAnalysis(done).error).toContain('输入串联电阻');
    const reopened = projectDrive(instrumentDiagram(JSON.parse(JSON.stringify(done))));
    expect(validateSchematic(reopened).diagnostics).toEqual([]);
    expect(() => connect('Vin', 'Q1', 'p', 'p')).toThrow(/短接/);
    edit(createRemoveConnectionCommand(done.view!.terminalLinks![0].id!));
    expect(part('R_7').n).toBeUndefined();
    expect(loadError(raw())).toBeTruthy();
    connect(first, 'R_7', 'p', 'n');
    expect(stripView(raw())).toEqual(stripView(done));
    edit(createRemoveComponentCommand('R_7'));
    expect(part('Vin').p).not.toBe(part('Q1').p);
    expect(raw().view?.splitNodes).toBeDefined();
    connect('Q1', 'Vin', 'p', 'p');
    expect(part('Vin').p).toBe(part('Q1').p);
    expect(driveError(raw())).toBeUndefined();
    expect(raw().view?.splitNodes).toBeUndefined();
  });

  it('并联电阻从已有导线分支，保存重开保留接点，删除分支只断开对应一端', () => {
    const { raw, edit, history } = setup();
    edit(createAddComponentCommand({ id: 'R2', type: 'R', value: 10 }));
    for (const [id, from, pin, y] of [['upper', 'L1', 'p', 100], ['lower', 'Vin', 'n', 260]] as const) {
      edit(createAddConnectionCommand({ id, from: { instanceId: from, portId: 'n' },
        to: { instanceId: 'R2', portId: pin } }, undefined, { x: 600, y }));
    }
    const reopened = instrumentDiagram(JSON.parse(JSON.stringify(raw())));
    expect(reopened.components!.find(c => c.id === 'R2')).toMatchObject({ p: 'out', n: '0' });
    expect(reopened.view?.wires.upper.tap).toEqual({ x: 600, y: 100 });
    expect(reopened.view?.wires.lower.tap).toEqual({ x: 600, y: 260 });
    expect(validateSchematic(reopened).diagnostics).toEqual([]);
    edit(createRemoveConnectionCommand('upper'));
    expect(raw().components!.find(c => c.id === 'R2')).toEqual({ id: 'R2', type: 'R', value: 10, n: '0' });
    expect(raw().view!.wires.upper).toBeUndefined();
    expect(loadError(raw())).toBeTruthy();
    history.undo();
    expect(loadError(raw())).toBeUndefined();
    expect(raw().view!.wires.upper.tap).toEqual({ x: 600, y: 100 });
  });

  it('斜坡先接后改，阻值始终为正，同一数值源可同时驱动 PWM、负载及示波器', () => {
    const { raw, diagram, edit, connect } = setup();
    edit(changeResistance('load', 'variable', 0));
    const ramp = { id: 'X', type: 'Ramp', startTime: 0, initialValue: 0, slope: 2 };
    edit(createAddComponentCommand(ramp));
    connect('X', 'load');
    expect(loadError(raw())).toContain('0 Ω');
    edit(createUpdateComponentPropsCommand('X', { initialValue: 0.4 }));
    expect(loadError(raw())).toBeUndefined();
    connect('X', 'PWM_1', 'out', 'in');
    edit(createAddComponentCommand({ id: 'S', type: 'Scope' }));
    connect('X', 'S', 'out', 'in1');
    edit(createUpdateComponentPropsCommand('X', { slope: 8 }));
    const frozen = { ...ramp, initialValue: 0.4, slope: 8 };
    expect(raw().experiment).toMatchObject({ signals: [frozen], dutySource: frozen });
    expect(diagram().components?.filter(c => c.id === 'X')).toEqual([frozen]);
    expect(localInstrumentSignals(raw(), 0.01)[0].samples.at(-1)?.value).toBeCloseTo(0.48);
    edit(createRemoveConnectionCommand('resistance:load'));
    expect(raw().experiment).not.toHaveProperty('signals');
    expect(raw().experiment?.dutySource).toEqual(frozen);
    expect(diagram().components?.filter(c => c.id === 'X')).toEqual([frozen]);
  });

  it('旧实验只在编辑图展开，旁路编辑不迁移；改时刻后用源和端子关系替代旧字段', () => {
    const { raw, diagram, load, edit, connect, history } = setup(true);
    const original = stripView(raw());
    expect(diagram().components?.find(c => c.id === 'load')).toMatchObject({ type: 'VariableResistor', resistanceSource: 'Step_load' });
    expect(diagram().components?.find(c => c.id === 'Step_load')).toMatchObject({ stepTime: 0.005, initialValue: 12, finalValue: 6 });
    expect(validateSchematic(diagram()).diagnostics).toEqual([]);
    edit(createAddComponentCommand({ id: 'S', type: 'Scope' }));
    connect('Step_load', 'S', 'out', 'in1');
    expect(stripView(raw())).toEqual(original);
    edit(createUpdateComponentPropsCommand('Step_load', { stepTime: 0.002, finalValue: 17 }));
    expect(raw().experiment).not.toHaveProperty('step');
    expect(load()).toMatchObject({ type: 'VariableResistor', resistanceSource: 'Step_load' });
    expect(load()).not.toHaveProperty('value');
    expect(raw().experiment!.signals).toEqual([{ id: 'Step_load', type: 'Step', stepTime: 0.002, initialValue: 12, finalValue: 17 }]);
    expect(localInstrumentSignals(raw(), 0.004)[0].samples.at(-1)?.value).toBe(17);
    const measured = localInstrumentSignals(raw(), 0.037)[0];
    expect(measured.descriptor.unit).toBe('Ω');
    expect(measured.samples.filter(p => p.time === 0.002)).toEqual([
      { time: 0.002, side: 'left', value: 12 }, { time: 0.002, side: 'right', value: 17 },
    ]);
    expect(circuitAnalysis(raw()).request?.plant).toMatchObject({ rLoad: 12 });
    history.undo();
    expect(stripView(raw())).toEqual(original);
  });

  it('普通电阻无阶跃。改为受控、断线、常量重接和恢复恒阻均保留两端节点', () => {
    const { raw, diagram, edit, connect, load, history } = setup();
    expect(diagram().components?.some(c => c.type === 'Step')).toBe(false);
    edit(changeResistance('load', 'step', 12));
    expect(raw().experiment!.signals).toHaveLength(1);
    edit(createRemoveConnectionCommand('resistance:load'));
    expect(loadError(raw())).toContain('接到');
    expect(raw().experiment).not.toHaveProperty('signals');
    edit(createAddComponentCommand({ id: 'K', type: 'Constant', value: 15 }));
    connect('K', 'load');
    expect(loadError(raw())).toBeUndefined();
    expect(load()?.resistanceSource).toBe('K');
    expect(() => edit(createUpdateComponentPropsCommand('K', { value: -1 }))).toThrow(/正/);
    edit(changeResistance('load', 'fixed', 20));
    expect(load()).toEqual({ id: 'load', type: 'R', p: 'out', n: '0', value: 20 });
    expect(raw().experiment).not.toHaveProperty('signals');
    expect(diagram().components?.find(c => c.id === 'K')?.value).toBe(15);
    history.undo();
    edit(createRemoveComponentCommand('K'));
    expect(loadError(raw())).toContain('接到');
  });

  it('并联电阻显式连端子后写入原生节点，删除接线或信号会阻止运行，撤销与重开保持一致', () => {
    const { raw, edit, connect, history } = setup();
    edit(createAddComponentCommand({ id: 'R2', type: 'VariableResistor' }));
    edit(createAddComponentCommand({ id: 'Rs', type: 'Constant', value: 8 }));
    connect('Rs', 'R2');
    connect('R2', 'C1', 'p', 'p');
    expect(loadError(raw())).toContain('电气端子');
    connect('load', 'R2', 'n', 'n');
    expect(loadError(raw())).toBeUndefined();
    expect(raw().components!.at(-1)).toEqual({ id: 'R2', type: 'VariableResistor', p: 'out', n: '0', resistanceSource: 'Rs' });
    expect(raw().connections).toHaveLength(2);
    const saved = JSON.parse(JSON.stringify(raw()));
    expect(validateSchematic(instrumentDiagram(saved)).diagnostics).toEqual([]);
    edit(createRemoveConnectionCommand(saved.view.terminalLinks[0].id));
    expect(loadError(raw())).toContain('电气端子');
    history.undo();
    expect(loadError(raw())).toBeUndefined();
    edit(changeResistance('load', 'variable', 0));
    connect('Rs', 'load');
    expect(raw().experiment!.signals).toHaveLength(1);
    edit(createRemoveComponentCommand('Rs'));
    expect(raw().components?.some(c => c.resistanceSource)).toBe(false);
    expect(loadError(raw())).toBeTruthy();
  });

  it('仅旧版记录时基校验对齐，允许零时刻和停止时间后阶跃', () => {
    const { raw, edit } = setup(true);
    for (const patch of [{ stepTime: 1.5e-7 }, { initialValue: 0 }, { finalValue: -1 }]) {
      expect(() => edit(createUpdateComponentPropsCommand('Step_load', patch))).toThrow(/100 ns|0 Ω/);
    }
    edit(createUpdateComponentPropsCommand('Step_load', { stepTime: 0 }));
    expect(circuitAnalysis(raw()).request?.plant).toMatchObject({ rLoad: 6 });
    edit(createUpdateComponentPropsCommand('Step_load', { stepTime: 2 }));
    expect(circuitAnalysis(raw()).request?.plant).toMatchObject({ rLoad: 12 });
  });

  it('旧阶跃投影为可变电阻后，功率统计用途可编辑且保留原始阶跃', () => {
    const model = resolveCircuitDocument(JSON.parse(fixture));
    expect(instrumentDiagram(model).components!.find(c => c.id === 'load')?.type).toBe('VariableResistor');
    const set = instrumentCommand(model, createUpdateComponentPropsCommand('load', { powerRole: 'loss' }));
    const after = set.apply(model);
    expect(after.components!.find(c => c.id === 'load')).toMatchObject({ type: 'R', powerRole: 'loss' });
    expect(after.experiment?.step).toEqual(model.experiment?.step);
    const clear = instrumentCommand(after, createUpdateComponentPropsCommand('load', { powerRole: undefined }));
    expect(clear.apply(after).components).toEqual(model.components);
  });

  it('通用电路允许非整拍阻值阶跃，旧阶跃与其它可变电阻独立共存', () => {
    const model = JSON.parse(fixture);
    model.components.push({ id: 'R2', type: 'VariableResistor', p: 'sw', n: '0', resistanceSource: 'Step_2' });
    const source = { id: 'Step_2', type: 'Step', initialValue: 11, finalValue: 12, stepTime: 1.5e-7 };
    model.experiment.signals = [source];
    const doc = resolveCircuitDocument(model);
    const diagram = instrumentDiagram(doc);
    expect(diagram.connections?.filter(w => w.to.portId === 'resistance')).toHaveLength(2);
    expect(loadError(doc)).toBeUndefined();
    const other = instrumentCommand(doc, createAddComponentCommand({ id: 'S', type: 'Scope' })).apply(doc);
    expect(other.experiment?.step).toEqual(model.experiment.step);
    expect(other.experiment?.signals).toEqual([source]);
    const update = (stepTime: number) => instrumentCommand(other,
      createUpdateComponentPropsCommand('Step_load', { stepTime })).apply(other);
    const edited = update(3.125e-7);
    expect(edited.experiment?.step).toBeUndefined();
    expect(edited.experiment?.signals).toEqual(expect.arrayContaining([source, expect.objectContaining({
      id: 'Step_load', stepTime: 3.125e-7,
    })]));
    expect(loadError(edited)).toBeUndefined();
    expect(() => update(-0.0001)).toThrow(/不能为负/);
  });
});
