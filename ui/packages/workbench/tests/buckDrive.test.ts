/// <reference types="vite/client" />
import { describe, expect, it } from 'vitest';
import {
  CommandHistory, computeModelDigest, createAddComponentCommand, createAddConnectionCommand,
  createMoveNodeCommand, createRemoveComponentCommand, createRemoveConnectionCommand,
  createUpdateComponentPropsCommand, getConnectionId, validateSchematic, type CanvasCommand,
} from '@ddea/canvas';
import fixture from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import { driveError, projectDrive, restorePi } from '../src/buckDrive.js';
import { instrumentCommand, instrumentDiagram, scopeSignalIds } from '../src/measurements.js';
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
    expect(driveError(raw())).toMatch(/开关驱动/);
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
    expect(scopeSignalIds(raw())).toEqual(['gate', 'K.out']);
    connect('ctrl_pi', 'duty', 'S', 'in3');
    expect(() => scopeSignalIds(raw())).toThrow('PI 不输出');
  });
});
