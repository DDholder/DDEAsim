import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  computeModelDigest, createAddConnectionCommand, createEmptyDocument, createMoveNodeCommand,
  createRemoveConnectionCommand, createUpdateComponentPropsCommand, getComponentTypeDescriptor,
  resolveComponentPorts, validateControlDomain,
} from '@ddea/canvas';
import { WorkbenchBridge, type ControlInspection, type ProjectTreeValidatedPayload } from '../src/bridge.js';
import { ComponentLibrary } from '../src/components/ComponentLibrary.js';
import { ControlInspectionPanel } from '../src/components/ControlInspectionPanel.js';
import { canPlaceComponent, createCatalogComponent, filterCatalog } from '../src/componentCatalog.js';
import { checkControlWiring, controlCapability, controlDraft, controlRunProblem, controlTargets } from '../src/controlInspection.js';
import { instrumentCommand, instrumentDiagram, isLocalSignalDiagram } from '../src/measurements.js';
import { runPreflight } from '../src/runPreflight.js';
import {
  applyCanvasCommand, applyProjectLoaded, applyProjectTreeValidated, createInitialWorkbenchState,
  redoWorkbench, undoWorkbench,
} from '../src/workbenchState.js';

const settings = { step: '0.00001', stop: '0.001' };
const wire = { from: { instanceId: 'src', portId: 'out' }, to: { instanceId: 'amp', portId: 'in' } };
const link = { from: { componentId: 'src', portId: 'out' }, to: { componentId: 'amp', portId: 'in' } };
const report: ControlInspection = {
  ok: true, mode: 'draft', requiresTrust: true, diagnostics: [],
  migration: { readOnly: true, changes: ['请复核积分限幅。'] },
  plan: {
    version: 'ddea.control-plan/1', digest: 'digest-1',
    blocks: [{ path: [], id: 'amp', type: 'Gain', clockId: 'sample' }],
    tasks: [{ path: [], clockId: 'sample', period: 0.00001, phase: 0, priority: 1, microstep: 0 }],
    routes: [{ ...link, transfer: { kind: 'hold' } }],
    sources: [{ path: [], projectId: '草稿', pointer: '/components/1' }],
  },
};
const diagnostic = {
  code: 'connection.port', message: '控制端口不存在。', path: [], source: '示例.ddea',
  portId: 'wrong', pointer: '/controlLinks/0/to/portId', suggestion: '请重新连接端口。',
};
const reply: ProjectTreeValidatedPayload = {
  requestId: 'current', tree: null, normalizedPlan: null, probeTree: null, valid: true,
  diagnostics: [], controlInspection: report,
};

function graph() {
  const doc = createEmptyDocument('control', 'test');
  doc.components = [createCatalogComponent(doc, 'Constant', 'src'), createCatalogComponent(doc, 'Gain', 'amp')];
  doc.connections = [structuredClone(wire)];
  return doc;
}

describe('统一控制图静态预检', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('控制库逐项读取能力目录，区分预览、统一运行和原生授权', () => {
    const html = renderToStaticMarkup(<ComponentLibrary kind="control" activeType={null} onSelect={vi.fn()} />);
    for (const { type } of filterCatalog('control').flatMap(group => group.items)) {
      const capability = controlCapability(type)!;
      expect(capability.place).toBe(canPlaceComponent('control', type));
      const tile = html.split(`data-testid="library-${type}"`)[1].split('</button>')[0];
      expect(tile).toContain(`data-requires-trust="${capability.requiresTrust}"`);
      for (const target of ['preview', 'wire', 'standalone', 'l0', 'l1'] as const) {
        expect(tile).toContain(`data-${target}="${capability[target]}"`);
      }
    }
    expect(html).toContain('本地预览');
    expect(html).toContain('执行需授权');
    expect(html).toContain('运行未开放');
    expect(getComponentTypeDescriptor('Limit')).toBe(getComponentTypeDescriptor('Saturation'));
    expect(getComponentTypeDescriptor('TransferFunction')).toBe(getComponentTypeDescriptor('TransferFn'));
  });

  it.each(['MissingBlock', '__proto__', 'constructor'])('保留未登记的 %s 供检查，禁止放置、接线和误运行', type => {
    const doc = graph();
    doc.components![1].type = type;
    expect(controlCapability(type)).toBeUndefined();
    expect(getComponentTypeDescriptor(type)).toBeUndefined();
    expect(() => resolveComponentPorts(doc.components![1])).not.toThrow();
    expect(canPlaceComponent('control', type)).toBe(false);
    expect(controlDraft(doc, settings).components?.[1].type).toBe(type);
    expect(controlRunProblem(doc, true)).toContain(type);
    expect(() => checkControlWiring({ ...doc, connections: [] }, doc)).toThrow('暂不支持接线');
    expect(() => checkControlWiring(doc, structuredClone(doc))).not.toThrow();
    expect(() => checkControlWiring(doc, { ...doc, connections: [] })).not.toThrow();
  });

  it('从空白画布构造副本，补齐时钟与接线，不更改模型摘要或旧预览', () => {
    const doc = graph();
    const before = structuredClone(doc);
    const digest = computeModelDigest(doc);
    const projected = controlDraft(doc, settings);
    expect(projected).toMatchObject({
      components: [{ clockId: 'sample' }, { clockId: 'sample' }], connections: [], controlLinks: [link],
      experiment: { workload: { kind: 'control-unified' }, samplePeriod: 1e-5, endTime: 0.001 },
    });
    expect(controlDraft(projected, settings)).toBe(projected);
    expect(isLocalSignalDiagram(doc)).toBe(true);
    expect(controlRunProblem(doc, true)).toBeUndefined();
    expect(doc).toEqual(before);
    expect(computeModelDigest(doc)).toBe(digest);
    expect(isLocalSignalDiagram(projected)).toBe(false);
    expect(runPreflight({
      doc: projected, local: false, level: 'L1', deviceKind: 'shortWindow', deviceSpec: '',
      hostAvailable: true, projectLoaded: true, trustGranted: true, dirty: false, reasons: [],
    })).toBeUndefined();
    doc.components!.push({ id: 'pi', type: 'PI' });
    expect(controlRunProblem(doc, true)).toContain('不支持本地预览');
    doc.experiment = { workload: { kind: 'pi-samples' } };
    expect(controlDraft(doc, settings)).toBe(doc);
    expect(controlRunProblem(doc, false)).toBeUndefined();
  });

  it('空白图的常量可接 PI，统一图显示复位和使能，投影不写入旧工程', () => {
    const doc = graph();
    doc.components![1] = createCatalogComponent(doc, 'PI', 'amp');
    const draft = controlDraft(doc, settings);
    for (const model of [doc, draft]) {
      const diagram = instrumentDiagram(model);
      expect(validateControlDomain(diagram).diagnostics.map(d => d.code)).not.toContain('connection.unit');
      expect(diagram.components![1].ports?.map(p => p.portId)).toEqual(['in', 'reset', 'enable', 'out']);
      const updated = instrumentCommand(model, createUpdateComponentPropsCommand('amp', { kp: 3 })).apply(model);
      expect(updated.components![1].ports).toBeUndefined();
    }
    doc.experiment = { workload: { kind: 'pi-samples' } };
    expect(instrumentDiagram(doc)).toBe(doc);
    expect(resolveComponentPorts(doc.components![1])[0].port.unit).toBe('V');
  });

  it('区分工程端口、组件和子实例，主画布保持原生标识', () => {
    const doc = graph();
    const external = { from: { instanceId: 'child', portId: 'out' }, to: { instanceId: 'self', portId: 'return' } };
    doc.connections = [
      { from: { instanceId: 'self', portId: 'value' }, to: { instanceId: 'self', componentId: 'amp', portId: 'in' } },
      external,
    ];
    expect(controlDraft(doc, settings)).toMatchObject({
      connections: [external], controlLinks: [{ from: { portId: 'value' }, to: link.to }],
    });
    expect(doc.connections[0].from).toHaveProperty('instanceId', 'self');
  });

  it('打开新图后可见跨时钟显式保持，普通修改不丢规则，接线和撤销只操作一次', () => {
    const doc = controlDraft(graph(), settings);
    doc.clocks!.push({ clockId: 'slow', period: 2e-5 });
    doc.components![0].clockId = 'slow';
    doc.controlLinks = [{ ...link, transfer: { kind: 'hold' } }];
    const diagram = instrumentDiagram(doc);
    expect(diagram.connections).toMatchObject([wire]);
    expect(validateControlDomain(diagram).diagnostics.map(d => d.code)).not.toContain('connection.clock');
    const updated = instrumentCommand(doc, createUpdateComponentPropsCommand('amp', { gain: 4 })).apply(doc);
    expect(updated.controlLinks).toEqual(doc.controlLinks);
    const remove = instrumentCommand(doc, createRemoveConnectionCommand(diagram.connections![0].id!));
    const removed = remove.apply(doc);
    expect(removed.controlLinks).toEqual([]);
    expect(remove.revert(removed)).toBe(doc);
    const added = instrumentCommand(removed, createAddConnectionCommand(wire)).apply(removed);
    expect(added.controlLinks).toMatchObject([link]);
    expect(added.connections).toEqual([]);
    expect(instrumentDiagram(added).connections).toHaveLength(1);
  });

  it('主动预检只投递只读副本，普通工程校验不附加字段，也不触发编译或运行', () => {
    const postMessage = vi.fn(), onProjectTreeValidated = vi.fn();
    vi.stubGlobal('window', { chrome: { webview: { postMessage } } });
    const bridge = new WorkbenchBridge({
      onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError: vi.fn(),
      onProjectTreeValidated,
    });
    const doc = graph();
    doc.components!.push(createCatalogComponent(doc, 'CBlock', 'native'));
    const document = controlDraft(doc, settings);
    bridge.validateProjectTree({ document, requestId: 'current' });
    expect(postMessage.mock.calls[0][0]).toMatchObject({ type: 'project.validateTree' });
    expect(postMessage.mock.calls[0][0].payload).toEqual({ document, requestId: 'current', controlPreview: true });
    bridge.dispatchIncoming({ protocolVersion: '1.0', type: 'project.treeValidated', payload: reply });
    expect(onProjectTreeValidated).toHaveBeenCalledWith(reply);
    bridge.validateProjectTree({ document: doc, path: 'local.ddea' });
    expect(postMessage.mock.calls[1][0].payload).toEqual({ document: doc, path: 'local.ddea' });
    expect(postMessage).toHaveBeenCalledTimes(2);
  });

  it('加载与只读预检分离，忽略旧回执，移动保留计划，编辑、撤销和重做清除过期结果', () => {
    const initial = applyProjectLoaded(createInitialWorkbenchState(), {
      sourcePath: 'a.ddea', document: graph(), tree: null, normalizedPlan: null, probeTree: null,
      readOnly: true, trustGranted: false, knownDigests: {}, diagnostics: [{ message: '原诊断' }],
      controlInspection: { ...report, mode: 'file' },
    });
    expect(initial.controlInspection?.mode).toBe('file');
    const waiting = { ...initial, controlRequestId: 'current' };
    expect(applyProjectTreeValidated(waiting, { ...reply, requestId: 'old' })).toBe(waiting);
    const checked = applyProjectTreeValidated(waiting, reply);
    expect(checked.controlInspection).toBe(report);
    expect(checked.trust).toBe(initial.trust);
    expect(checked.projectDiagnostics).toBe(initial.projectDiagnostics);
    expect(checked.history).toBe(initial.history);
    const moved = applyCanvasCommand(checked, createMoveNodeCommand('component', 'amp', { x: 0, y: 0 }, { x: 40, y: 40 }));
    expect(moved.controlInspection).toBe(report);
    const changed = applyCanvasCommand({ ...moved, controlRequestId: 'current' }, createUpdateComponentPropsCommand('amp', { gain: 4 }));
    expect(changed.controlInspection).toBeUndefined();
    expect(applyProjectTreeValidated(changed, reply)).toBe(changed);
    const undone = undoWorkbench({ ...changed, controlInspection: report });
    expect(undone.controlInspection).toBeUndefined();
    expect(redoWorkbench({ ...undone, controlInspection: report }).controlInspection).toBeUndefined();
    expect(applyProjectTreeValidated(waiting, { ...reply, controlInspection: undefined }).controlInspectionError).toContain('未返回');
  });

  it('显示计划、只读迁移和源工程诊断，子工程错误不误选根图的同序号块', () => {
    const doc = controlDraft(graph(), settings);
    const render = (inspection: ControlInspection) => renderToStaticMarkup(
      <ControlInspectionPanel inspection={inspection} document={doc} onFocus={vi.fn()} />);
    const html = render(report);
    expect(html).toContain('data-testid="control-inspection-plan"');
    expect(html).toContain('data-digest="digest-1"');
    expect(html).toContain('执行原生模块前需另行授权');
    expect(html).toContain('src / out');
    expect(html).toContain('迁移差异（只读）');
    expect(html).toContain('请复核积分限幅。');
    expect(html).not.toContain('<button');
    const failure = { ...report, ok: false, diagnostics: [diagnostic], plan: undefined };
    const error = render(failure);
    expect(error).toContain('data-testid="control-diagnostic-focus"');
    expect(error).toContain('示例.ddea');
    expect(error).toContain('端口 wrong');
    expect(error).toContain('请重新连接端口。');
    expect(controlTargets(doc, diagnostic)).toEqual(['src', 'amp']);
    const child = { ...diagnostic, path: ['child'], pointer: '/components/1' };
    expect(controlTargets(doc, child)).toEqual([]);
    doc.instances = [{ instanceId: 'child', targetProjectId: 'child', interfaceVersion: '1.0', relativePath: 'child.ddea' }];
    expect(controlTargets(doc, child)).toEqual(['child']);
    expect(render({ ...failure, mode: 'history' })).not.toContain('control-diagnostic-focus');
  });
});
