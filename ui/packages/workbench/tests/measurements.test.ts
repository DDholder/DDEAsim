import {
  CommandHistory, computeModelDigest, createAddComponentCommand, createAddConnectionCommand,
  createEmptyDocument, createMoveNodeCommand, createRemoveComponentCommand, createRemoveConnectionCommand,
  createUpdateComponentPropsCommand, ensureDocumentView, stripView,
  type CanvasCommand, type ConnectionDecl, type SchematicDocument,
} from '@ddea/canvas';
import { describe, expect, it } from 'vitest';
import {
  instrumentCommand, instrumentDiagram, isLocalSignalDiagram, localInstrumentSignals, scopeSignalIds,
} from '../src/measurements.js';
import { createDemoCircuitDocument } from '../src/workbenchState.js';

const scope = { id: 'S', type: 'Scope' };
const duty = { id: 'D', type: 'Constant', value: 0.25 };
const pwm = { id: 'P', type: 'PWM', switchFrequency: 1000 };

function wire(source: string, portId: string, target = 'S', input = 'in1'): ConnectionDecl {
  return { from: { instanceId: source, portId }, to: { instanceId: target, portId: input } };
}

function setup(doc = createDemoCircuitDocument()) {
  const history = new CommandHistory(doc);
  const raw = () => history.getDocument();
  const edit = (cmd: CanvasCommand) => history.pushCommand(instrumentCommand(raw(), cmd));
  const connect = (...args: Parameters<typeof wire>) => edit(createAddConnectionCommand(wire(...args)));
  return { history, raw, edit, connect };
}

describe('示波器按实际接线选择测量通道', () => {
  it('未添加示波器时保留全通道；控制图和纯信号电路直接编辑模型', () => {
    for (const kind of ['control', 'circuit'] as const) {
      const doc = createEmptyDocument(kind);
      expect(scopeSignalIds(doc)).toEqual([]);
      const add = createAddComponentCommand(scope);
      expect(instrumentCommand(doc, add)).toBe(add);
      const { raw, edit, connect } = setup(doc);
      edit(add);
      edit(createAddComponentCommand(duty));
      connect('D', 'out');
      expect(instrumentDiagram(raw())).toBe(raw());
      expect(isLocalSignalDiagram(raw())).toBe(true);
      expect(scopeSignalIds(raw())).toEqual(['D.out']);
    }
    expect(isLocalSignalDiagram(createDemoCircuitDocument())).toBe(false);
  });

  it('按示波器分别测量，区分反馈、占空比和门极，电感输出端与负载、滤波电容同网去重', () => {
    const { raw, edit, connect } = setup();
    edit(createAddComponentCommand(scope));
    edit(createAddComponentCommand({ ...scope, id: 'S2' }));
    connect('Q1', 'drive', 'S', 'in3');
    connect('ctrl_pi', 'duty', 'S', 'in2');
    connect('self', 'vout');
    expect(scopeSignalIds(raw())).toEqual(['vout', 'duty', 'vge']);
    expect(() => scopeSignalIds(raw(), 'S2')).toThrow(/未接/);
    connect('load', 'p', 'S2');
    connect('L1', 'n', 'S2', 'in2');
    connect('C1', 'p', 'S2', 'in4');
    expect(scopeSignalIds(instrumentDiagram(raw()), 'S2')).toEqual(['vout']);
    expect(scopeSignalIds(raw(), 'S')).toEqual(['vout', 'duty', 'vge']);
    expect(scopeSignalIds(raw())).toEqual(['vout', 'duty', 'vge']);
    expect(localInstrumentSignals(raw(), 0.02)).toEqual([]);
  });

  it('不伪造开关节点、地线、未知实例或未连接的示波器数据', () => {
    for (const [source, pin] of [['Q1', 'n'], ['load', 'n'], ['other', 'duty'], ['Vin', 'p']]) {
      const { raw, edit, connect } = setup();
      edit(createAddComponentCommand(scope));
      expect(() => scopeSignalIds(raw())).toThrow(/未接/);
      connect(source, pin);
      expect(() => scopeSignalIds(raw())).toThrow(/不支持测量/);
    }
  });
});

describe('原生工程仪器隔离', () => {
  it('元件、参数、跨层接线存入视图，保存重开、移动、撤销和重做保留原有模型及其摘要', () => {
    const doc = createDemoCircuitDocument();
    const { raw, history, edit, connect } = setup(doc);
    const position = { x: 700, y: 340 };
    expect(edit(createAddComponentCommand(scope, position)).modelChanged).toBe(true);
    edit(createAddComponentCommand(duty));
    connect('self', 'vout');
    connect('D', 'out', 'S', 'in3');
    edit(createUpdateComponentPropsCommand('D', { value: 0.75 }));
    expect(edit(createMoveNodeCommand('component', 'S', position, { x: 710, y: 340 })).modelChanged).toBe(false);
    expect(raw().view?.components.S.x).toBe(710);
    expect(raw().view?.instruments?.components).toEqual([scope, { ...duty, value: 0.75 }]);
    expect(stripView(raw())).toEqual(stripView(doc));
    expect(computeModelDigest(raw())).toBe(computeModelDigest(doc));
    const reopened = ensureDocumentView(JSON.parse(JSON.stringify(raw())) as SchematicDocument);
    expect(scopeSignalIds(reopened)).toEqual(['vout', 'D.out']);
    edit(createRemoveComponentCommand('S'));
    expect(raw().view?.instruments?.connections).toEqual([]);
    history.undo();
    expect(raw()).toEqual(reopened);
    history.redo();
    expect(scopeSignalIds(raw())).toEqual([]);
    history.undo();
    edit(createRemoveConnectionCommand(raw().view!.instruments!.connections[1].id!));
    expect(scopeSignalIds(raw())).toEqual(['vout']);
    expect(stripView(raw())).toEqual(stripView(doc));
  });

  it('不补写不存在的原生连接数组，普通模型修改不丢仪器', () => {
    const doc = createDemoCircuitDocument();
    delete doc.connections;
    const { raw, edit, connect } = setup(doc);
    edit(createAddComponentCommand(scope));
    connect('load', 'p');
    expect(raw()).not.toHaveProperty('connections');
    expect(computeModelDigest(raw())).toBe(computeModelDigest(doc));
    edit(createUpdateComponentPropsCommand('load', { value: 6 }));
    expect(raw().components?.find(c => c.id === 'load')?.value).toBe(6);
    expect(scopeSignalIds(raw())).toEqual(['vout']);
  });

  it('同一帧框选删除多个模块时不覆盖前一条命令，撤销可逐条还原', () => {
    const { raw, history, edit, connect } = setup();
    edit(createAddComponentCommand(scope));
    edit(createAddComponentCommand(duty));
    connect('D', 'out');
    const commands = ['D', 'S'].map(id => instrumentCommand(raw(), createRemoveComponentCommand(id)));
    commands.forEach(command => history.pushCommand(command));
    expect(raw().view?.instruments).toBeUndefined();
    history.undo();
    expect(raw().view?.instruments).toEqual({ components: [scope], connections: [] });
    history.undo();
    expect(scopeSignalIds(raw())).toEqual(['D.out']);
    history.redo();
    history.redo();
    expect(raw().view?.instruments).toBeUndefined();
  });

  it('外部视图夹带的电气元件和原生接线不能随仪器编辑回写到模型', () => {
    const doc = createDemoCircuitDocument();
    doc.view!.instruments = {
      components: [scope, { id: 'X', type: 'R' }, { id: 'Q1', type: 'Clock' }],
      connections: [wire('X', 'p', 'load', 'p'), wire('Q1', 'out', 'self', 'duty')],
    };
    const { raw, edit } = setup(doc);
    expect(() => edit(createAddComponentCommand({ ...duty, id: 'Q1' }))).toThrow(/重复/);
    edit(createAddComponentCommand(duty));
    expect(stripView(raw())).toEqual(stripView(doc));
    expect(raw().view?.instruments).toEqual({ components: [scope, duty], connections: [] });
  });

  it('禁止数值输出直连门极、越过 PWM 或接入不支持的子工程端子；驱动频率需合法', () => {
    const { raw, edit } = setup();
    edit(createAddComponentCommand(duty));
    edit(createAddComponentCommand(pwm));
    for (const connection of [wire('D', 'out', 'self', 'duty'), wire('D', 'out', 'Q1', 'drive'),
      wire('D', 'out', 'ctrl_pi', 'vout')]) {
      expect(() => instrumentCommand(raw(), createAddConnectionCommand(connection))).toThrow(/原生|独立/);
    }
    expect(() => edit(createAddConnectionCommand(wire('P', 'out', 'Q1', 'drive')))).toThrow(/开关频率/);
    expect(raw().view?.instruments?.connections).toEqual([]);
  });

  it('只采样已接入的独立支路，保留明确的截止时刻和零时刻，不生成原生波形', () => {
    const { raw, edit, connect } = setup();
    for (const c of [scope, duty, pwm, { ...pwm, id: 'unused' }, { id: 'T', type: 'Clock' }]) {
      edit(createAddComponentCommand(c));
    }
    connect('D', 'out', 'P', 'in');
    connect('P', 'out');
    connect('self', 'vout', 'S', 'in2');
    connect('T', 'out', 'S', 'in3');
    expect(scopeSignalIds(raw())).toEqual(['P.out', 'vout', 'T.out']);
    const data = localInstrumentSignals(raw(), 0.02);
    expect(data.map(s => s.descriptor.id)).toEqual(['P.out', 'T.out']);
    expect(data[1].samples.at(-1)).toMatchObject({ time: 0.02, value: 0.02 });
    expect(data[0].descriptor.unit).toBe('V');
    expect(data[0].samples[0].value).toBe(15);
    expect(data[0].samples.some(p => p.value === 0)).toBe(true);
    expect(localInstrumentSignals(raw(), 0).map(s => s.samples.map(p => p.value))).toEqual([[15], [0]]);
    expect(() => localInstrumentSignals(raw(), 100)).toThrow(/采样点不足/);
  });
});
