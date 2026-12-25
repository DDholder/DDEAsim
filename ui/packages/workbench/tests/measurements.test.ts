import {
  CommandHistory, computeModelDigest, createAddComponentCommand, createAddConnectionCommand,
  createEmptyDocument, createMoveNodeCommand, createRemoveComponentCommand, createRemoveConnectionCommand,
  createUpdateComponentPropsCommand, ensureDocumentView, stripView,
  type CanvasCommand, type ConnectionDecl, type SchematicDocument,
} from '@ddea/canvas';
import { describe, expect, it } from 'vitest';
import type { EnvelopeSignalTrace, SignalSeries } from '@ddea/scope';
import {
  instrumentCommand, instrumentDiagram, isLocalSignalDiagram, localInstrumentSignals, scopeSignalIds,
  voltageObservations, voltageProbeEnvelope,
} from '../src/measurements.js';
import { createDemoCircuitDocument } from './exampleDocuments.js';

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

// 仅比较本例中新增的元件与连线。旧文件的控制回路已经有一只普通电压表和一只 PWM。
function added(doc: SchematicDocument) {
  const original = ['PWM_1', 'MeasurementProbe_1'];
  const components = doc.view?.instruments?.components.filter(c => !original.includes(c.id)) ?? [];
  const connections = doc.view?.instruments?.connections.filter(w =>
    components.some(c => w.to.instanceId === c.id || w.from.instanceId === c.id)) ?? [];
  return { components, connections };
}

describe('旧记录的电压表测量', () => {
  const probe = { id: 'VM', type: 'MeasurementProbe' };
  const native: SignalSeries = {
    descriptor: { id: 'vout', name: '输出电压', kind: 'analog', quantity: 'voltage', unit: 'V' },
    samples: [{ time: 0, side: 'continuous', value: 12 }, { time: 0.01, side: 'left', value: 13 },
      { time: 0.01, side: 'right', value: 11 }],
  };
  function attach(doc = createDemoCircuitDocument()) {
    const editor = setup(doc);
    editor.edit(createAddComponentCommand(scope));
    editor.edit(createAddComponentCommand(probe));
    editor.connect('VM', 'out');
    return editor;
  }

  it.each([
    ['load', 'p', 'C1', 'n', [12, 13, 11]],
    ['L1', 'n', 'Vin', 'n', [12, 13, 11]],
    ['load', 'n', 'C1', 'p', [-12, -13, -11]],
    ['Q1', 'n', 'L1', 'p', [0, 0, 0]],
  ] as const)('正端接 %s.%s，负端接 %s.%s，保存重开与撤销均保留被测电路', (a, ap, b, bp, values) => {
    const original = createDemoCircuitDocument();
    const { connect, raw, history, edit } = attach(original);
    connect('VM', 'p', a, ap);
    connect(b, bp, 'VM', 'n');
    const reopened = ensureDocumentView(JSON.parse(JSON.stringify(raw())) as SchematicDocument);
    expect(stripView(reopened)).toEqual(stripView(original));
    expect(computeModelDigest(reopened)).toBe(computeModelDigest(original));
    expect(scopeSignalIds(reopened)).toEqual(['VM.out']);
    expect(voltageObservations(reopened)).toBeUndefined();
    const [signal] = localInstrumentSignals(reopened, 0.02, [native]);
    expect(signal.descriptor).toMatchObject({ id: 'VM.out', name: '电压表 VM', unit: 'V' });
    expect(signal.samples).toEqual(native.samples.map((s, i) => ({ ...s, value: values[i] })));
    expect(native.samples.map(s => s.value)).toEqual([12, 13, 11]);
    const positive = raw().view!.instruments!.connections.find(w => w.to.instanceId === 'VM' && w.to.portId === 'p')!;
    edit(createRemoveConnectionCommand(positive.id!));
    expect(() => scopeSignalIds(raw())).toThrow(/正端/);
    history.undo();
    expect(scopeSignalIds(raw())).toEqual(['VM.out']);
    history.redo();
    expect(() => scopeSignalIds(raw())).toThrow(/正端/);
    expect(computeModelDigest(raw())).toBe(computeModelDigest(original));
  });

  it('拒绝缺端、未知通道、重复绑定和观察反馈，不给原生模型增加支路', () => {
    const doc = createDemoCircuitDocument();
    const { raw, connect } = attach(doc);
    expect(() => scopeSignalIds(raw())).toThrow(/正端/);
    connect('Q1', 'n', 'VM', 'p');
    expect(() => scopeSignalIds(raw())).toThrow(/负端/);
    expect(() => connect('VM', 'p', 'C1', 'p')).toThrow(/已接线/);
    expect(() => connect('VM', 'out', 'PWM_1', 'in')).toThrow(/只能接示波器/);
    expect(() => connect('VM', 'out', 'load', 'resistance')).toThrow(/只能接示波器/);
    expect(() => connect('VM', 'n', 'Q1', 'drive')).toThrow(/已有电气节点/);
    connect('VM', 'n', 'load', 'n');
    expect(voltageObservations(raw())).toEqual({ version: 1, pairs: [{ p: 'sw', n: '0' }] });
    expect(() => localInstrumentSignals(raw(), 0.02, [native])).toThrow(/缺少节点 sw 与 0/);
    expect(stripView(raw())).toEqual(stripView(doc));
  });

  it('共用非参考点的直接差分记录，反接不重复申请，缺失与过期均拒绝', () => {
    const { raw, edit, connect } = attach();
    edit(createAddComponentCommand({ ...probe, id: 'VM2' }));
    connect('VM', 'p', 'L1', 'p');
    connect('VM', 'n', 'L1', 'n');
    connect('VM2', 'n', 'L1', 'p');
    connect('VM2', 'p', 'L1', 'n');
    connect('VM2', 'out', 'S', 'in2');
    expect(voltageObservations(raw())).toEqual({ version: 1, pairs: [{ p: 'sw', n: 'out' }] });
    const direct = { ...native, descriptor: { ...native.descriptor, id: 'V["sw","out"]' } };
    expect(() => localInstrumentSignals(raw(), 0.02, [native])).toThrow(/缺少节点 sw 与 out/);
    expect(() => localInstrumentSignals(raw(), 0.02, [direct], { runId: 'X', expectedRunId: 'Y' })).toThrow(/作业不匹配/);
    const traces = localInstrumentSignals(raw(), 0.02, [direct], { runId: 'X', expectedRunId: 'X' });
    expect(traces.map(s => s.samples.map(pt => pt.value))).toEqual([[12, 13, 11], [-12, -13, -11]]);
    const trace = voltageProbeEnvelope(traces[1], [{
      descriptor: direct.descriptor, bucketCount: 1, bucketFloats: new Float64Array([0, 0.01, 11, 13, 12, 11]),
      jumpCount: 0, jumpFloats: new Float64Array(),
    }]);
    expect([...(trace?.bucketFloats ?? [])]).toEqual([0, 0.01, -13, -11, -12, -11]);
  });

  it('同参考电位按原始时刻和采样侧逐点相减，禁止直接相减两份降采样包络', () => {
    const { raw, connect } = attach();
    connect('VM', 'p', 'L1', 'p');
    connect('VM', 'n', 'L1', 'n');
    const sw: SignalSeries = { ...native, descriptor: { ...native.descriptor, id: 'V["sw","0"]' },
      samples: native.samples.map((s, i) => ({ ...s, value: i * 10 })) };
    const sample = (extra: SignalSeries, base: SignalSeries = native) => localInstrumentSignals(raw(), 0.02, [extra, base]);
    expect(sample(sw)[0].samples.map(s => s.value)).toEqual([-12, -3, 9]);
    expect(() => sample({ ...sw, samples: sw.samples.slice(1) })).toThrow(/数量不一致/);
    expect(() => sample({ ...sw, samples: sw.samples.map(s => ({ ...s, side: 'continuous' })) })).toThrow(/采样侧/);
    expect(() => sample({ ...sw, samples: sw.samples.map(s => ({ ...s, time: 0 })) })).toThrow(/时间/);
    expect(() => sample({ ...sw, samples: [], rawSampleCount: 3 })).toThrow(/缺少节点/);
    const other = { ...sw, descriptor: { ...sw.descriptor, id: 'V["sw","in"]' } };
    expect(() => sample(other)).toThrow(/缺少节点/);
    const base = { ...native, descriptor: { ...native.descriptor, id: 'V["out","in"]' } };
    expect(sample(other, base)[0].samples.map(s => s.value)).toEqual([-12, -3, 9]);
  });

  it('不接收外部视图伪造的探针端口、节点、反馈、跨域驱动或同名原生器件', () => {
    const doc = createDemoCircuitDocument();
    doc.view!.instruments = {
      components: [scope, { ...probe, p: 'in', n: 'out', ports: [] }, { ...probe, id: 'Q1' }],
      connections: [wire('VM', 'out'), wire('VM', 'out', 'Q1', 'drive'), wire('VM', 'out', 'load', 'resistance'),
        wire('VM', 'out', 'self', 'duty'), wire('self', 'vout', 'VM', 'p'), wire('load', 'n', 'VM', 'n')],
    };
    const { raw, connect } = setup(doc);
    expect(() => scopeSignalIds(raw())).toThrow(/正端/);
    connect('load', 'p', 'VM', 'p');
    expect(added(raw()).components).toEqual([scope, probe]);
    expect(added(raw()).connections).toHaveLength(3);
    expect(stripView(raw())).toEqual(stripView(doc));
    expect(scopeSignalIds(raw())).toEqual(['VM.out']);
  });

  it('外部视图同一表笔接到两个不同网络时不合并节点、不猜测读数', () => {
    const doc = createDemoCircuitDocument();
    doc.view!.instruments = {
      components: [scope, probe],
      connections: [wire('VM', 'out'), wire('load', 'p', 'VM', 'p'),
        wire('Vin', 'p', 'VM', 'p'), wire('load', 'n', 'VM', 'n')],
    };
    expect(() => scopeSignalIds(doc)).toThrow(/正端/);
    expect(instrumentDiagram(doc).connections?.some(w => w.to.instanceId === 'VM' && w.to.portId === 'p')).toBe(false);
  });

  it('反接使用同次原生包络，反转上下界和跳变两侧，不改原始缓冲区', () => {
    const { raw, connect } = attach();
    connect('VM', 'p', 'load', 'n');
    connect('VM', 'n', 'load', 'p');
    expect(() => localInstrumentSignals(raw(), 0.02)).toThrow(/有效输出电压/);
    expect(() => localInstrumentSignals(raw(), 0.02, [{ ...native, descriptor: { ...native.descriptor, unit: 'A' } }])).toThrow(/有效输出电压/);
    const [signal] = localInstrumentSignals(raw(), 0.02, [{ ...native, samples: [], rawSampleCount: 3 }]);
    const source: EnvelopeSignalTrace = {
      descriptor: native.descriptor, bucketCount: 1, bucketFloats: new Float64Array([0, 0.01, 11, 13, 12, 11]),
      jumpCount: 1, jumpFloats: new Float64Array([0.01, 13, 11]),
    };
    const trace = voltageProbeEnvelope(signal, [source])!;
    expect(trace.descriptor).toEqual(signal.descriptor);
    expect([...trace.bucketFloats]).toEqual([0, 0.01, -13, -11, -12, -11]);
    expect([...trace.jumpFloats]).toEqual([0.01, -13, -11]);
    expect([...source.bucketFloats]).toEqual([0, 0.01, 11, 13, 12, 11]);
    expect([...source.jumpFloats]).toEqual([0.01, 13, 11]);
  });
});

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
    connect('MeasurementProbe_1', 'out');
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
    connect('MeasurementProbe_1', 'out');
    connect('D', 'out', 'S', 'in3');
    edit(createUpdateComponentPropsCommand('D', { value: 0.75 }));
    expect(edit(createMoveNodeCommand('component', 'S', position, { x: 710, y: 340 })).modelChanged).toBe(false);
    expect(raw().view?.components.S.x).toBe(710);
    expect(added(raw()).components).toEqual([scope, { ...duty, value: 0.75 }]);
    expect(stripView(raw())).toEqual(stripView(doc));
    expect(computeModelDigest(raw())).toBe(computeModelDigest(doc));
    const reopened = ensureDocumentView(JSON.parse(JSON.stringify(raw())) as SchematicDocument);
    expect(scopeSignalIds(reopened)).toEqual(['vout', 'D.out']);
    edit(createRemoveComponentCommand('S'));
    expect(added(raw()).connections).toEqual([]);
    history.undo();
    expect(raw()).toEqual(reopened);
    history.redo();
    expect(scopeSignalIds(raw())).toEqual([]);
    history.undo();
    edit(createRemoveConnectionCommand(added(raw()).connections.find(w => w.from.instanceId === 'D')!.id!));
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

  it('同一帧的独立删除命令互不覆盖，撤销可逐条还原', () => {
    const { raw, history, edit, connect } = setup();
    edit(createAddComponentCommand(scope));
    edit(createAddComponentCommand(duty));
    connect('D', 'out');
    const commands = ['D', 'S'].map(id => instrumentCommand(raw(), createRemoveComponentCommand(id)));
    commands.forEach(command => history.pushCommand(command));
    expect(added(raw())).toEqual({ components: [], connections: [] });
    history.undo();
    expect(added(raw())).toEqual({ components: [scope], connections: [] });
    history.undo();
    expect(scopeSignalIds(raw())).toEqual(['D.out']);
    history.redo();
    history.redo();
    expect(added(raw())).toEqual({ components: [], connections: [] });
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
    expect(added(raw())).toEqual({ components: [scope, duty], connections: [] });
  });

  it('禁止数值输出直连门极、重复驱动开关或接入不支持的子工程端子', () => {
    const { raw, edit } = setup();
    edit(createAddComponentCommand(duty));
    edit(createAddComponentCommand(pwm));
    for (const connection of [wire('D', 'out', 'self', 'duty'), wire('D', 'out', 'Q1', 'drive'),
      wire('D', 'out', 'ctrl_pi', 'vout')]) {
      expect(() => instrumentCommand(raw(), createAddConnectionCommand(connection))).toThrow(/原生|独立/);
    }
    expect(() => edit(createAddConnectionCommand(wire('P', 'out', 'Q1', 'drive')))).toThrow(/已绑定其它驱动/);
    expect(added(raw()).connections).toEqual([]);
  });

  it('只采样已接入的独立支路，保留明确的截止时刻和零时刻，不生成原生波形', () => {
    const { raw, edit, connect } = setup();
    for (const c of [scope, duty, pwm, { ...pwm, id: 'unused' }, { id: 'T', type: 'Clock' }]) {
      edit(createAddComponentCommand(c));
    }
    connect('D', 'out', 'P', 'in');
    connect('P', 'out');
    connect('MeasurementProbe_1', 'out', 'S', 'in2');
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
