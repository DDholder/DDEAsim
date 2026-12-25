/// <reference types="vite/client" />
import { describe, expect, it } from 'vitest';
import {
  CommandHistory, computeModelDigest, createAddComponentCommand, createAddConnectionCommand,
  createMoveNodeCommand, createRemoveComponentCommand, createRemoveConnectionCommand,
  createUpdateComponentPropsCommand, getConnectionId, validateSchematic, type CanvasCommand,
} from '@ddea/canvas';
import fixture from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import { driveError, projectDrive, restorePi } from '../src/buckDrive.js';
import { instrumentCommand, instrumentDiagram, localInstrumentSignals, scopeSignalIds } from '../src/measurements.js';
import { signalDefaults } from '../src/signals.js';
import { circuitAnalysis } from '../src/circuitAnalysis.js';

function setup() {
  const history = new CommandHistory(JSON.parse(fixture));
  const raw = () => history.getDocument();
  const diagram = () => projectDrive(instrumentDiagram(raw()));
  const edit = (cmd: CanvasCommand) => history.pushCommand(instrumentCommand(raw(), cmd));
  const connect = (from: string, pin = 'out', to = 'BuckPWM', input = 'in') => edit(createAddConnectionCommand({
    from: { instanceId: from, portId: pin }, to: { instanceId: to, portId: input },
  }));
  const add = (value = 0.35) => edit(createAddComponentCommand({ id: 'K', type: 'Constant', value }));
  return { raw, history, diagram, edit, connect, add };
}

describe('Buck 驱动接线', () => {
  it('理想电压源有正负两个普通电气端子，支持反向点击、同网回接与断线撤销', () => {
    const { raw, diagram, edit, connect, history } = setup();
    edit(createUpdateComponentPropsCommand('Q1', { type: 'IGBT', thresholdVoltage: 6 }));
    expect(diagram().components?.find(c => c.id === 'BuckPWM')?.gateVoltage).toBe(15);
    expect(diagram().connections?.find(w => w.id === 'buck:ref')?.to).toMatchObject({ instanceId: 'Q1', portId: 'n' });
    const topology = validateSchematic(diagram());
    expect(topology.diagnostics).toEqual([]);
    edit(createRemoveConnectionCommand('buck:ref'));
    expect(driveError(raw())).toContain('发射极');
    expect(diagram().connections?.some(w => w.id === 'buck:ref')).toBe(false);
    connect('L1', 'p', 'BuckPWM', 'ref');
    expect(driveError(raw())).toBeUndefined();
    expect(diagram().connections?.find(w => w.id === 'buck:ref')?.to.instanceId).toBe('L1');
    expect(validateSchematic(diagram()).diagnostics).toEqual([]);
    edit(createRemoveConnectionCommand('buck:gate'));
    expect(driveError(raw())).toContain('栅极');
    connect('Q1', 'drive', 'BuckPWM', 'out');
    expect(driveError(raw())).toBeUndefined();
    history.undo();
    expect(driveError(raw())).toContain('栅极');
    history.redo();
    expect(driveError(raw())).toBeUndefined();
    expect(raw().connections).toEqual(JSON.parse(fixture).connections);
  });

  it('可以连接普通电气端子，但不把不支持的功率回路伪装成正常的栅射电压', () => {
    const { raw, diagram, edit, connect, history } = setup();
    edit(createRemoveConnectionCommand('buck:ref'));
    connect('BuckPWM', 'ref', 'load', 'n');
    expect(diagram().connections?.some(w => w.from.portId === 'ref' && w.to.instanceId === 'load')).toBe(true);
    expect(driveError(raw())).toContain('Buck');
    history.undo();
    history.undo();
    expect(driveError(raw())).toBeUndefined();
  });
  it.each(['Step', 'Ramp', 'SineWave', 'TriangleWave', 'Sawtooth', 'PulseGenerator', 'Clock'])(
    '%s 接入占空比后参与原生模型；无布局也可以恢复，断线禁止运行', type => {
      const { raw, diagram, edit, history, connect } = setup();
      const source = { type, id: 'X', ...signalDefaults(type) };
      const before = computeModelDigest(raw());
      edit(createAddComponentCommand(source));
      connect('X');
      expect(raw().experiment?.dutySource).toEqual(source);
      expect(raw().experiment?.fixedDuty).toBeUndefined();
      expect(computeModelDigest(raw())).not.toEqual(before);
      expect(validateSchematic(diagram()).diagnostics).toEqual([]);
      expect(circuitAnalysis(raw()).error).toContain('动态');
      const stripped = { ...raw(), view: undefined };
      const recovered = projectDrive(instrumentDiagram(stripped));
      expect(recovered.components?.filter(c => c.id === 'X')).toEqual([source]);
      expect(recovered.connections?.find(w => w.id === 'buck:input')?.from.instanceId).toBe('X');
      edit(createRemoveConnectionCommand('buck:input'));
      expect(driveError(raw())).toContain('未接');
      expect(raw().experiment).not.toHaveProperty('dutySource');
      history.undo();
      history.pushCommand(restorePi());
      expect(computeModelDigest(raw())).toEqual(before);
      expect(diagram().components?.some(c => c.id === 'X')).toBe(true);
    });

  it('开环阶跃换成斜坡再换成常量，保留原始数值测量，清除过期驱动', () => {
    const { raw, edit, connect, add, diagram } = setup();
    edit(createAddComponentCommand({ id: 'X', type: 'Step', initialValue: 0.2, finalValue: 0.7, stepTime: 0.000407 }));
    connect('X');
    edit(createUpdateComponentPropsCommand('X', { finalValue: 0.65 }));
    expect(raw().experiment?.dutySource).toMatchObject({ finalValue: 0.65 });
    edit(createAddComponentCommand({ id: 'S', type: 'Scope' }));
    connect('X', 'out', 'S', 'in1');
    connect('BuckPWM', 'out', 'S', 'in2');
    expect(scopeSignalIds(raw())).toEqual(['X.out', 'vge']);
    expect(localInstrumentSignals(raw(), 0.02)[0].samples[2]).toMatchObject({ time: 0.000407, value: 0.65 });
    edit(createAddComponentCommand({ id: 'Y', type: 'Ramp', slope: 32 }));
    connect('Y');
    expect(raw().experiment?.dutySource).toEqual({ id: 'Y', type: 'Ramp', initialValue: 0, startTime: 0, slope: 32 });
    expect(diagram().connections?.filter(c => c.to.instanceId === 'BuckPWM')).toHaveLength(1);
    add();
    connect('K');
    expect(raw().experiment?.fixedDuty).toBe(0.35);
    expect(raw().experiment).not.toHaveProperty('dutySource');
    expect(() => connect('BuckPWM')).toThrow(/数值/);
  });

  it('库 PWM 接开关后替换驱动，原生频率与输入跟随新接线，示波器取真实门极', () => {
    const { raw, edit, connect, history, diagram } = setup();
    edit(createAddComponentCommand({ id: 'P', type: 'PWM', switchFrequency: 50000, gateVoltage: 12 }));
    edit(createAddComponentCommand({ id: 'T', type: 'Ramp', ...signalDefaults('Ramp') }));
    connect('T', 'out', 'P');
    connect('P', 'out', 'Q1', 'drive');
    expect(driveError(raw())).toContain('发射极');
    connect('P', 'ref', 'Q1', 'n');
    expect(driveError(raw())).toBeUndefined();
    expect(raw().experiment).toMatchObject({ switchFrequency: 50000, gateVoltage: 12, dutySource: { id: 'T' } });
    expect(diagram().connections?.filter(w => w.to.portId === 'drive').map(w => w.from.instanceId)).toEqual(['P']);
    expect(validateSchematic(diagram()).diagnostics).toEqual([]);
    edit(createAddComponentCommand({ id: 'S', type: 'Scope' }));
    connect('P', 'out', 'S', 'in1');
    expect(scopeSignalIds(raw())).toEqual(['vge']);
    edit(createRemoveComponentCommand('T'));
    expect(driveError(raw())).toContain('未接');
    history.undo();
    history.pushCommand(restorePi());
    expect(diagram().connections?.find(c => c.to.instanceId === 'P')?.from.instanceId).toBe('T');
    expect(diagram().connections?.find(c => c.to.portId === 'drive')?.from.instanceId).toBe('BuckPWM');
    expect(scopeSignalIds(raw())).toEqual(['P.out']);
    expect(raw().experiment).not.toHaveProperty('gateVoltage');
    expect(raw().experiment).not.toHaveProperty('dutySource');
  });
  it('先接负端再接栅极也能接管，恢复闭环时分别保留两只 PWM 的电压', () => {
    const { raw, edit, connect, add } = setup();
    raw().experiment!.gateVoltage = 13;
    edit(createAddComponentCommand({ id: 'P', type: 'PWM', switchFrequency: 50000, gateVoltage: 0 }));
    add();
    connect('K', 'out', 'P');
    connect('Q1', 'n', 'P', 'ref');
    connect('Q1', 'drive', 'P', 'out');
    expect(driveError(raw())).toBeUndefined();
    expect(raw().experiment!.gateVoltage).toBe(0);
    const adjusted = { ...raw(), experiment: { ...raw().experiment, gateVoltage: 10, switchFrequency: 100000 } };
    const restored = restorePi().apply(adjusted);
    expect(restored.experiment!.gateVoltage).toBe(13);
    expect(instrumentDiagram(restored).components?.find(c => c.id === 'P')).toMatchObject({ gateVoltage: 10, switchFrequency: 100000 });
  });
  it('重开时以模型为准：丢弃布局仍能编辑常量，旧布局不覆盖模型中的值', () => {
    const doc = JSON.parse(fixture);
    doc.experiment.fixedDuty = 0.4;
    delete doc.view;
    const editable = instrumentDiagram(doc);
    const id = editable.view!.buckDrive!.source!;
    expect(editable.components?.find(c => c.id === id)?.value).toBe(0.4);
    expect(projectDrive(editable).connections?.find(w => w.id === 'buck:input')?.from.instanceId).toBe(id);
    const edited = instrumentCommand(doc, createUpdateComponentPropsCommand(id, { value: 0.6 })).apply(doc);
    expect(edited.experiment?.fixedDuty).toBe(0.6);
    edited.view!.instruments!.components[0].value = 0.8;
    expect(instrumentDiagram(edited).components?.find(c => c.id === id)?.value).toBe(0.6);
  });

  it('移动内置 PWM 不修改模型，保存重开后保持位置，恢复闭环不丢布局', () => {
    const { raw, diagram, edit, history, connect, add } = setup();
    const digest = computeModelDigest(raw());
    const original = diagram().view!.components.BuckPWM;
    const target = { x: 100, y: 320 };
    edit(createMoveNodeCommand('component', 'BuckPWM', original, target));
    expect(computeModelDigest(raw())).toEqual(digest);
    expect(diagram().view?.components.BuckPWM).toMatchObject(target);
    add();
    connect('K');
    const reopened = JSON.parse(JSON.stringify(raw()));
    expect(projectDrive(instrumentDiagram(reopened)).view?.components.BuckPWM).toMatchObject(target);
    expect(reopened.experiment.fixedDuty).toBe(0.35);
    expect(computeModelDigest(raw())).not.toEqual(digest);
    expect(raw().connections).toEqual(JSON.parse(fixture).connections);
    expect(raw().components).toEqual(JSON.parse(fixture).components);
    history.pushCommand(restorePi());
    expect(computeModelDigest(raw())).toEqual(digest);
    expect(diagram().view?.components.BuckPWM).toMatchObject(target);
    history.undo();
    expect(raw().experiment?.fixedDuty).toBe(0.35);
  });

  it('替换驱动后只有一个占空比输入，修改常量同步到仿真，撤销、重做及删件有效', () => {
    const { raw, edit, diagram, add, connect, history } = setup();
    add();
    connect('K');
    expect(diagram().connections!.filter(w => w.to.instanceId === 'BuckPWM').map(w => w.from.instanceId)).toEqual(['K']);
    expect(validateSchematic(diagram()).diagnostics).toEqual([]);
    expect(circuitAnalysis(raw()).request?.plant).toMatchObject({ duty: 0.35 });
    edit(createUpdateComponentPropsCommand('K', { value: 0 }));
    expect(raw().experiment!.fixedDuty).toBe(0);
    expect(driveError(raw())).toBeUndefined();
    expect(() => edit(createUpdateComponentPropsCommand('K', { value: 2 }))).toThrow('0 至 1');
    edit(createRemoveComponentCommand('K'));
    expect(driveError(raw())).toMatch(/未接/);
    history.undo();
    expect(raw().experiment!.fixedDuty).toBe(0);
    history.undo();
    expect(raw().experiment!.fixedDuty).toBe(0.35);
    history.redo();
    expect(raw().experiment!.fixedDuty).toBe(0);
    connect('self', 'duty');
    expect(raw().experiment).not.toHaveProperty('fixedDuty');
    expect(driveError(raw())).toBeUndefined();
  });

  it('删除无 ID 的 PI 线后不静默运行；常量不依赖反馈，但门极断线禁止运行', () => {
    const { raw, diagram, edit, connect, add } = setup();
    edit(createRemoveConnectionCommand(getConnectionId(diagram().connections![1], 1)));
    expect(driveError(raw())).toMatch(/未接/);
    expect(diagram().connections?.some(w => w.from.instanceId === 'ctrl_pi')).toBeFalsy();
    connect('ctrl_pi', 'duty', 'self', 'duty');
    expect(driveError(raw())).toBeUndefined();
    edit(createRemoveConnectionCommand('buck:input'));
    edit(createRemoveConnectionCommand('buck:sample'));
    add(1);
    connect('K');
    expect(raw().experiment?.fixedDuty).toBe(1);
    expect(driveError(raw())).toBeUndefined();
    edit(createRemoveConnectionCommand('buck:gate'));
    expect(driveError(raw())).toMatch(/栅极/);
    connect('BuckPWM', 'out', 'Q1', 'drive');
    expect(driveError(raw())).toBeUndefined();
    connect('ctrl_pi', 'duty');
    expect(driveError(raw())).toMatch(/反馈/);
    connect('load', 'p', 'self', 'vout');
    expect(driveError(raw())).toBeUndefined();
  });

  it('开环示波器只取真实门极和常量，不用常量冒充 PI 输出', () => {
    const { raw, edit, add, connect } = setup();
    add();
    connect('K');
    edit(createAddComponentCommand({ id: 'S', type: 'Scope' }));
    connect('BuckPWM', 'out', 'S', 'in1');
    connect('K', 'out', 'S', 'in2');
    expect(scopeSignalIds(raw())).toEqual(['vge', 'K.out']);
    connect('ctrl_pi', 'duty', 'S', 'in3');
    expect(() => scopeSignalIds(raw())).toThrow('PI 不输出');
  });
});
