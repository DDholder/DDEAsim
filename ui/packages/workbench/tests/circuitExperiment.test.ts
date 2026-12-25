/// <reference types="vite/client" />
import { describe, expect, it } from 'vitest';
import {
  CommandHistory, createAddComponentCommand, createEmptyDocument, createRemoveConnectionCommand, createUpdateComponentPropsCommand,
  ensureDocumentView, planCanvasConnection, resolveComponentPorts, validateCircuitDomain, type CanvasCommand, type SchematicDocument,
} from '@ddea/canvas';
import circuit from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import { circuitTarget, isCircuitL1 } from '../src/circuitExperiment.js';
import { circuitReviewIssue } from '../src/circuitReview.js';
import { createCatalogComponent } from '../src/componentCatalog.js';
import { parseParameters, parameterDraft } from '../src/components/ComponentParameters.js';
import { incompleteWiring, instrumentCommand, instrumentDiagram, scopeSignalIds } from '../src/measurements.js';
import { runPreflight } from '../src/runPreflight.js';
import { applyCanvasCommand, applyProjectLoaded, redoWorkbench, undoWorkbench, prepareJobRun, createInitialWorkbenchState } from '../src/workbenchState.js';

function editor(doc = circuitTarget(createEmptyDocument('circuit'))) {
  const history = new CommandHistory(doc);
  const raw = () => history.getDocument();
  const edit = (command: CanvasCommand) => history.pushCommand(instrumentCommand(raw(), command));
  function add(type: string, id = type) { edit(createAddComponentCommand(createCatalogComponent(raw(), type, id))); }
  function connect(a: string, p: string, b: string, n: string) {
    const plan = planCanvasConnection(instrumentDiagram(raw()), {
      from: { instanceId: a, portId: p }, to: { instanceId: b, portId: n },
    });
    if (!('command' in plan)) throw new Error('error' in plan ? plan.error : '重复连接');
    edit(plan.command);
  }
  return { history, raw, edit, add, connect };
}

describe('通用 L1 的编辑、预检与冻结', () => {
  it('串联电流表保留独立支路，保存重开后两种仪表分别读取电流和差分电压', () => {
    const { add, connect, raw } = editor();
    for (const type of ['Voltage', 'Ground', 'R', 'Scope', 'MeasurementProbe']) add(type);
    add('Ammeter', 'A1');
    connect('Voltage', 'p', 'A1', 'p');
    expect(incompleteWiring(raw())).toContain('负端');
    connect('A1', 'n', 'R', 'p');
    connect('Ground', 'gnd', 'Voltage', 'n');
    connect('R', 'n', 'Voltage', 'n');
    connect('MeasurementProbe', 'p', 'R', 'p');
    connect('MeasurementProbe', 'n', 'Ground', 'gnd');
    connect('A1', 'out', 'Scope', 'in1');
    connect('MeasurementProbe', 'out', 'Scope', 'in2');
    const saved = JSON.parse(JSON.stringify(raw()));
    expect(saved.components).toContainEqual({ type: 'Ammeter', id: 'A1', p: 'node_1', n: 'node_2' });
    expect(incompleteWiring(saved)).toBeUndefined();
    expect(scopeSignalIds(saved)).toEqual(['I["A1"]', 'V["node_2","0"]']);
    expect(validateCircuitDomain(instrumentDiagram(saved)).diagnostics).toEqual([]);
  });

  it.each([true, false])('从空白电路搭建 RC，接地优先 %s，表笔测量不改变功率拓扑', first => {
    const { add, connect, raw, edit, history } = editor();
    for (const type of ['Voltage', 'Ground', 'R', 'C']) add(type);
    if (first) connect('Ground', 'gnd', 'Voltage', 'n');
    connect('Voltage', 'p', 'R', 'p');
    connect('R', 'n', 'C', 'p');
    connect('C', 'n', 'Voltage', 'n');
    if (!first) connect('Voltage', 'n', 'Ground', 'gnd');
    const power = structuredClone(raw().components);
    expect(power?.find(c => c.id === 'C')).toMatchObject({ p: 'node_2', n: '0' });
    expect(power?.find(c => c.id === 'Voltage')).toMatchObject({ p: 'node_1', n: '0' });
    expect(() => connect('R', 'n', 'Voltage', 'p')).toThrow('合并');
    add('MeasurementProbe', 'M');
    add('Scope', 'S');
    connect('M', 'p', 'C', 'p');
    expect(incompleteWiring(raw())).toContain('负端');
    connect('Ground', 'gnd', 'M', 'n');
    connect('M', 'out', 'S', 'in1');
    expect(raw().components).toEqual(power);
    expect(raw().experiment?.observations).toEqual({ version: 1, pairs: [{ p: 'node_2', n: '0' }] });
    const saved = JSON.parse(JSON.stringify(raw()));
    expect(scopeSignalIds(saved)).toEqual(['V["node_2","0"]']);
    expect(incompleteWiring(saved)).toBeUndefined();
    const ready = { doc: saved, local: false, level: 'L1' as const, deviceKind: 'dpt' as const, deviceSpec: '',
      dirty: true, hostAvailable: true, projectLoaded: false, trustGranted: false, reasons: [] };
    expect(runPreflight(ready)).toBeUndefined();
    expect(runPreflight({ ...ready, hostAvailable: false })).toContain('桌面');
    const signal = raw().view!.instruments!.connections.find(w => w.to.portId === 'p')!;
    edit(createRemoveConnectionCommand(signal.id!));
    expect(raw().experiment?.observations).toBeUndefined();
    history.undo();
    expect(raw().experiment?.observations).toEqual(saved.experiment.observations);
  });

  it('旧电路打开时自动保留新增支路、反馈与原件，原件的信任不能传给转换后的副本', () => {
    const doc = ensureDocumentView(JSON.parse(circuit)) as SchematicDocument;
    doc.components!.push({ id: 'Rf', type: 'R', p: 'out', n: 'node_1', value: 10 },
      { id: 'C_11', type: 'C', p: 'node_1', n: '0', value: 1e-5 });
    const old = structuredClone(doc);
    const opened = applyProjectLoaded(createInitialWorkbenchState(), {
      document: doc, sourcePath: 'v06.ddec', tree: null, probeTree: null, normalizedPlan: null,
      trustGranted: true, readOnly: false, knownDigests: {}, diagnostics: [],
    });
    expect(opened.requiresSaveAs).toBe(true);
    expect(opened.trust.trustGranted).toBe(false);
    const { frozenDocument } = prepareJobRun(opened);
    expect(frozenDocument.experiment).toMatchObject({ workload: { kind: 'circuit-l1', mode: 'pi' }, feedback: { p: 'out', n: '0' } });
    expect(frozenDocument.components).toEqual(old.components);
    expect(incompleteWiring(frozenDocument)).toBeUndefined();
    expect(doc).toStrictEqual(old);
  });

  it('旧工程载入即使用通用电路，增删支路和第二只开关不会切换求解器', () => {
    const doc = ensureDocumentView(JSON.parse(circuit)) as SchematicDocument;
    const state = createInitialWorkbenchState('circuit', doc);
    expect(isCircuitL1(state.history.present)).toBe(true);
    for (const part of [{ id: 'Raux', type: 'R', p: 'sw', n: '0', value: 120 },
      { id: 'Qaux', type: 'IGBT', thresholdVoltage: 5 }]) {
      const edited = applyCanvasCommand(state, instrumentCommand(state.history.present, createAddComponentCommand(part)));
      expect(isCircuitL1(edited.history.present)).toBe(true);
      const undone = undoWorkbench(edited);
      expect(undone.history.present).toEqual(state.history.present);
      expect(redoWorkbench(undone).history.present).toEqual(edited.history.present);
    }
  });

  it('PWM 常量、门极与参考端共同决定驱动，断开后不得沿用旧驱动', () => {
    const { add, connect, raw, edit } = editor();
    for (const type of ['IGBT', 'Ground', 'Voltage', 'PWM', 'Constant']) add(type);
    edit(createUpdateComponentPropsCommand('Constant', { value: 0.4 }));
    connect('Voltage', 'p', 'IGBT', 'p');
    connect('Ground', 'gnd', 'IGBT', 'n');
    connect('Ground', 'gnd', 'Voltage', 'n');
    connect('Constant', 'out', 'PWM', 'in');
    connect('IGBT', 'drive', 'PWM', 'out');
    expect(incompleteWiring(raw())).toContain('负端');
    connect('PWM', 'ref', 'IGBT', 'n');
    expect(raw().experiment?.drives).toMatchObject([{ id: 'PWM', duty: 0.4, frequency: 100000 }]);
    expect(incompleteWiring(raw())).toBeUndefined();
    edit(createRemoveConnectionCommand(raw().view!.voltageLinks!.find(w => w.from.portId === 'out')!.id!));
    expect(raw().components?.find(c => c.id === 'IGBT')?.drive).toBeUndefined();
    expect(incompleteWiring(raw())).toContain('门极');
  });

  it('不接受旧修订、缺少计划摘要、缺少测点或包含错误的回执', () => {
    const report = { requestId: 'req', frozenRevision: 2, ok: true, diagnostics: [], channels: [], planDigest: 'plan' };
    expect(circuitReviewIssue(report, 1, [])).toContain('修订');
    expect(circuitReviewIssue({ ...report, planDigest: '' }, 2, [])).toContain('未通过');
    expect(circuitReviewIssue(report, 2, ['V["x","0"]'])).toContain('不可用');
    expect(circuitReviewIssue({ ...report, diagnostics: [{ severity: 'error', message: '断路' }] }, 2, [])).toBe('断路');
    expect(circuitReviewIssue(report, 2, [])).toBeUndefined();
  });

  it.each(['VCVS', 'VCCS', 'StateSpace'])('%s 将四个物理端子写入模型，控制电压不短接输入输出', type => {
    const { add, connect, raw, edit } = editor();
    for (const part of ['Voltage', 'Ground', 'R', type]) add(part);
    connect('Voltage', 'n', 'Ground', 'gnd');
    connect('Ground', 'gnd', 'R', 'n');
    connect('R', 'p', type, 'p');
    connect('Ground', 'gnd', type, 'n');
    connect('Voltage', 'p', type, 'controlP');
    expect(incompleteWiring(raw())).toContain('controlN');
    connect(type, 'controlN', 'Voltage', 'n');
    expect(incompleteWiring(raw())).toBeUndefined();
    const part = raw().components!.find(c => c.id === type)!;
    expect(part).toMatchObject({ p: 'node_1', n: '0', controlP: 'node_2', controlN: '0' });
    expect(raw().connections).toEqual([]);
    const reloaded = instrumentDiagram(JSON.parse(JSON.stringify(raw())));
    expect(resolveComponentPorts(part).map(p => p.role)).toEqual(['terminal', 'terminal', 'terminal', 'terminal']);
    expect(validateCircuitDomain(reloaded).diagnostics).toEqual([]);
    if (type === 'StateSpace') {
      expect(parseParameters(part, { ...parameterDraft(part), c: '-1' })).toMatchObject({ error: null, patch: { c: -1 } });
      const block = createCatalogComponent(createEmptyDocument('control'), type, 'block');
      expect(resolveComponentPorts(block).map(p => p.role)).toEqual(['signal', 'signal']);
    }
    edit(createRemoveConnectionCommand(raw().view!.terminalLinks!.find(link => link.to.portId === 'controlN')!.id!));
    expect(incompleteWiring(raw())).toContain('controlN');
  });

  it.each(['CCCS', 'CCVS'])('%s 仅允许绑定具有独立电流未知量的支路', type => {
    const { add, connect, raw, edit } = editor();
    for (const part of ['Voltage', 'Ground', 'R', type]) add(part);
    connect('Voltage', 'n', 'Ground', 'gnd');
    connect('Voltage', 'p', 'R', 'p');
    connect('R', 'n', type, 'p');
    connect('Ground', 'gnd', type, 'n');
    edit(createUpdateComponentPropsCommand(type, { controlBranch: 'R' }));
    expect(incompleteWiring(raw())).toContain('控制支路');
    edit(createUpdateComponentPropsCommand(type, { controlBranch: 'Voltage' }));
    expect(incompleteWiring(raw())).toBeUndefined();
    expect(validateCircuitDomain(instrumentDiagram(raw())).diagnostics).toEqual([]);
  });

  it('互感引用两个独立电感标识，拒绝自耦或超限耦合，且不增加任何物理节点', () => {
    const { add, connect, raw, edit } = editor();
    add('L', 'L1');
    add('L', 'L2');
    add('Ground');
    connect('L1', 'p', 'L2', 'p');
    connect('L1', 'n', 'Ground', 'gnd');
    connect('L2', 'n', 'Ground', 'gnd');
    const nets = validateCircuitDomain(raw()).nets;
    add('Mutual', 'M');
    expect(raw().components?.at(-1)).toMatchObject({ p: 'L1', n: 'L2' });
    expect(validateCircuitDomain(raw()).nets).toEqual(nets);
    expect(incompleteWiring(raw())).toBeUndefined();
    edit(createUpdateComponentPropsCommand('M', { p: 'L2' }));
    expect(incompleteWiring(raw())).toContain('不同的电感');
    edit(createUpdateComponentPropsCommand('M', { p: 'L1', value: -0.0001 }));
    expect(incompleteWiring(raw())).toContain('互感 M');
  });
});
