/// <reference types="vite/client" />
import { computeModelDigest, createUpdateComponentPropsCommand, validateSchematic, type SchematicDocument } from '@ddea/canvas';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import circuitSource from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import source from '../../../../tests/control/unified/independent/second-order.ddea?raw';
import type { HostTuningAnalyzeRequest, TuningAnalyzeResult } from '../src/bridge.js';
import { createCatalogComponent } from '../src/componentCatalog.js';
import { ComponentParameters, parameterChanges, parameterDraft, parseParameters } from '../src/components/ComponentParameters.js';
import { TuningBodePanel } from '../src/components/TuningBodePanel.js';
import { controlDiagram, controlRunProblem } from '../src/controlInspection.js';
import { compileControlLoop, controlLoopGraph, initialLoopSelection, tuningPreview } from '../src/controlTuning.js';
import { scopeSignalIds } from '../src/measurements.js';
import { buckDesign, computeLocalTuningFallback } from '../src/tuningAdapter.js';
import {
  applyCanvasCommand, applyDockLayoutChange, applyExternalDiff, applyProjectLoaded, applyTuningEdit, beginTuning, canApplyPiTuning,
  createInitialWorkbenchState, getJobRunReadiness, prepareJobRun, receiveTuning, undoWorkbench,
} from '../src/workbenchState.js';

const sample = (): SchematicDocument => JSON.parse(source);
const circuit = (): SchematicDocument => JSON.parse(circuitSource);
function open(document: SchematicDocument) {
  return applyProjectLoaded(createInitialWorkbenchState(), {
    sourcePath: document.kind === 'control' ? 'second-order.ddea' : 'buck_coupled.ddec',
    document, tree: null, normalizedPlan: null, probeTree: null,
    readOnly: false, trustGranted: false, knownDigests: {}, diagnostics: [],
  });
}

function requestFor(doc: SchematicDocument, draft?: Record<string, string>) {
  const graph = controlLoopGraph(doc);
  const selection = initialLoopSelection(graph, []);
  const result = compileControlLoop(doc, graph, selection, { requestId: 'a', draft });
  if (!result.request) throw new Error(result.error);
  return result.request;
}

function analyzed(request: HostTuningAnalyzeRequest): TuningAnalyzeResult {
  const curve = { continuous: null, discrete: null };
  return {
    ok: true, requestId: request.requestId, parameterVersion: 'version-1', diagnostics: [],
    ...curve, margins: curve, discretePoles: [], algebraicLoop: null, multirate: null,
    ...(request.loopSelection ? {
      responses: { plant: curve, closedLoop: curve, returnRatio: curve },
      loopSelection: request.loopSelection, pathIds: ['controller', 'error', 'plant'],
    } : {
      buckAnalysis: { design: request.buckDesign }, l1Pi: { kp: 0.0199, ki: 10, bias: 0.5 },
      buckOperatingPoint: { ccm: true, vin: 24, duty: 0.5, rLoad: 12, switchingHz: 100000,
        l: 0.0001, c: 0.00022, voltageV: 12, currentA: 1, valleyCurrentA: 0.7 },
    }),
  };
}

function render(doc: SchematicDocument, request: HostTuningAnalyzeRequest, result: TuningAnalyzeResult) {
  return renderToStaticMarkup(<TuningBodePanel document={doc} selectedIds={[]} request={request} result={result}
    digest={computeModelDigest(doc)} onAnalyze={vi.fn()} onApply={vi.fn()} />);
}

describe('UC13 实际有向环路', () => {
  it('从二阶样例导入工作台、预检、定位示波器、冻结并按真实端口断环', () => {
    const opened = open(sample());
    const doc = opened.history.present;
    expect(controlRunProblem(doc, false)).toBeUndefined();
    expect(getJobRunReadiness(opened).allowed).toBe(true);
    expect(prepareJobRun(opened).frozenDocument.components).toEqual(sample().components);
    expect(validateSchematic(controlDiagram(doc)).diagnostics.filter(d => d.severity === 'error')).toEqual([]);
    expect(scopeSignalIds(doc, 'scope')).toEqual(['plant.out']);
    const request = requestFor(doc);
    expect(request).toMatchObject({
      format: 'ddea.control-loop/1', clockId: 'sample', ts: 1e-5, phaseS: 0, method: { kind: 'zoh' },
      loopSelection: { plantId: 'plant', controllerId: 'controller', injectionId: 'error', returnId: 'plant' },
    });
    expect(request.edges).toHaveLength(4);
    expect(request.edges).toContainEqual({ from: 'plant', fromPort: 'out', to: 'error', toPort: 'in2', gain: -1 });
    expect(request.blocks?.find(b => b.id === 'controller')).toMatchObject({
      kind: 'PID', params: { clockId: 'sample', realization: 'c3', kd: 0.000015, filterRadS: 4000 },
    });
    const html = render(doc, request, analyzed(request));
    for (const field of ['tuning-plant', 'tuning-controller', 'tuning-cut', 'tuning-clock', 'tuning-response', 'tuning-highlight']) {
      expect(html).toContain(`data-testid="${field}"`);
    }
    expect(html).toContain('对象频响');
    expect(html).toContain('闭环响应');
    expect(html).toContain('返回比');
    expect(html).toContain('示例 · V07');
    expect(html).not.toContain('tuning-stale');
  });

  it('重排支路和元件保持不变，改动任务相位、权重和断环点则改变请求', () => {
    const doc = sample(), expected = requestFor(doc);
    doc.components!.reverse();
    (doc.controlLinks as unknown[]).reverse();
    expect(requestFor(doc)).toEqual(expected);
    doc.clocks![0].phase = 2e-6;
    doc.components!.find(c => c.type === 'Sum')!.weights = { in1: 1, in2: -0.8 };
    const next = requestFor(doc);
    expect(next.phaseS).toBe(2e-6);
    expect(next.edges?.find(e => e.from === 'plant')!.gain).toBe(-0.8);
    const graph = controlLoopGraph(doc);
    const cut = { ...next.loopSelection!, injectionId: 'controller', returnId: 'error' };
    expect(compileControlLoop(doc, graph, cut, { requestId: 'b' }).request?.loopSelection).toEqual(cut);
    expect(compileControlLoop(doc, graph, { ...cut, returnId: 'ref' }, { requestId: 'b' }).request).toBeUndefined();
    expect(render(doc, expected, analyzed(expected))).toContain('tuning-stale');
  });

  it('多对象不按数组顺序猜测，缺失对象或接线不替换为示例，宿主诊断可定位', () => {
    const doc = sample();
    doc.components!.push(createCatalogComponent(doc, 'StateSpace', 'inner'));
    const graph = controlLoopGraph(doc);
    expect(initialLoopSelection(graph, []).plantId).toBe('');
    expect(initialLoopSelection(graph, ['plant']).plantId).toBe('plant');
    expect(() => requestFor(doc)).toThrow('明确选择');
    doc.components = doc.components!.filter(part => !['TransferFn', 'StateSpace'].includes(part.type));
    expect(() => requestFor(doc)).toThrow('没有可分析');
    const current = sample(), request = requestFor(current);
    const unavailable = computeLocalTuningFallback(request);
    expect(unavailable.ok).toBe(false);
    expect(unavailable.continuous).toBeNull();
    unavailable.diagnostics = [{ signalId: 'error', code: 'tuning.nonlinear', message: '当前工作点无法线性化。' }];
    const html = render(current, request, unavailable);
    expect(html).toContain('tuning-focus-diagnostic');
    expect(html).not.toContain('波特幅频图');
    (current.controlLinks as unknown[]).splice(2, 1);
    expect(() => requestFor(current)).toThrow('有向路径');
  });

  it('Buck 平均模型的示波器读 vout 通道，不冒用 out', () => {
    const doc = sample();
    doc.components = [createCatalogComponent(doc, 'BuckAveragePlant', 'buck'), createCatalogComponent(doc, 'Scope', 'scope')];
    doc.controlLinks = [{ from: { componentId: 'buck', portId: 'vout' }, to: { componentId: 'scope', portId: 'in1' } }];
    expect(scopeSignalIds(doc, 'scope')).toEqual(['buck.vout']);
  });

  it('内外环并存时分别选择实际接线，并把额外计算和 PWM 延迟绑定到相应请求', () => {
    const doc = sample();
    doc.components!.push(
      createCatalogComponent(doc, 'PI', 'outer'), createCatalogComponent(doc, 'StateSpace', 'outerPlant'),
      { ...createCatalogComponent(doc, 'Sum', 'outerError'), weights: { in1: 1, in2: -1 } });
    const links = doc.controlLinks as { from: { componentId: string; portId: string }; to: { componentId: string; portId: string } }[];
    links[0].to.componentId = 'outerError';
    for (const [from, to, portId] of [['outerError', 'outer', 'in'], ['outer', 'error', 'in1'],
      ['plant', 'outerPlant', 'in'], ['outerPlant', 'outerError', 'in2']]) {
      links.push({ from: { componentId: from, portId: 'out' }, to: { componentId: to, portId } });
    }
    const graph = controlLoopGraph(doc);
    expect(initialLoopSelection(graph, [])).toEqual({ plantId: '', controllerId: '', injectionId: '', returnId: '' });
    for (const [controllerId, plantId, injectionId] of [['outer', 'outerPlant', 'outerError'], ['controller', 'plant', 'error']]) {
      const selection = { ...initialLoopSelection(graph, [controllerId, plantId]), injectionId, returnId: plantId };
      const timing = { computation: { kind: 'equivalent', seconds: 1e-6 }, pwmUpdate: { kind: 'equivalent', seconds: 2e-6 } } as const;
      const { request } = compileControlLoop(doc, graph, selection, { requestId: 'loop', timing });
      expect(request?.loopSelection).toEqual({ controllerId, plantId, injectionId, returnId: plantId });
      expect(request?.timing).toEqual(timing);
      expect(compileControlLoop(doc, graph, selection, {
        requestId: 'bad', timing: { computation: { kind: 'equivalent', seconds: -1 } },
      }).error).toContain('延迟');
    }
  });
});

describe('UC14 参数版本和差异应用', () => {
  it('保留 PID 的微分和滤波参数，仅更新所选控制器并一次撤销，拦截被篡改的目标和版本', () => {
    const doc = sample();
    const request = requestFor(doc, { kp: '0.18', kd: '0.00002', filterRadS: '5000' });
    const result = analyzed(request);
    const analyzedState = receiveTuning(beginTuning(open(doc), request), result);
    const edit = tuningPreview(doc, request, result, computeModelDigest(doc)).edit!;
    expect(edit.patch).toEqual({ kp: 0.18, kd: 0.00002, filterRadS: 5000 });
    expect(render(doc, request, result)).toContain('tuning-diff');
    expect(applyTuningEdit(analyzedState, { ...edit, target: 'plant' })).toBe(analyzedState);
    expect(applyTuningEdit(analyzedState, { ...edit, parameterVersion: 'expired' })).toBe(analyzedState);
    const applied = applyTuningEdit(analyzedState, edit);
    expect(applied.history.present.components!.find(c => c.id === 'controller')).toEqual({
      ...doc.components!.find(c => c.id === 'controller'), ...edit.patch,
    });
    expect(applied.tuningResult).toBeNull();
    expect(applied.tuningStale).toBe(true);
    expect(undoWorkbench(applied).history.present).toEqual(analyzedState.history.present);
  });

  it('视图操作保留分析，参数编辑、迟到结果及重复回包均无法覆盖当前版本', () => {
    const doc = sample(), request = requestFor(doc, { ki: '200' });
    const result = analyzed(request);
    const started = beginTuning(open(doc), request);
    const later = beginTuning(started, { ...request, requestId: 'b' });
    expect(receiveTuning(later, result)).toBe(later);
    const ready = receiveTuning(applyDockLayoutChange(started, { centerTab: 'tuning' }), result);
    expect(ready.tuningResult).toEqual(result);
    expect(receiveTuning(ready, { ...result, parameterVersion: 'old' })).toBe(ready);
    expect(applyExternalDiff(ready, { hasChanges: true, breaking: false, affectedConnections: [], items: [] }).tuningResult).toBeNull();
    const edited = applyCanvasCommand(ready, createUpdateComponentPropsCommand('controller', { bias: 0.45 }));
    expect(edited.tuningSession).toBeUndefined();
    expect(receiveTuning(edited, result)).toBe(edited);
    expect(applyTuningEdit(edited, tuningPreview(doc, request, result, computeModelDigest(doc)).edit!)).toBe(edited);
    expect(tuningPreview(edited.history.present, request, result, computeModelDigest(doc)).edit).toBeUndefined();
  });

  it('G2 未饱和 PI 映射只写目标实例，保留其它覆盖，拒绝 PID、DCM、工作点变化和缺少版本', () => {
    const doc = circuit();
    doc.instances![0].overrides!.target = 12;
    const request = { requestId: 'a', buckDesign: buckDesign({ kp: 0.02, ki: 10, method: 'zoh', windowS: 0.001 }) };
    const result = analyzed(request);
    const ready = receiveTuning(beginTuning(open(doc), request), result);
    const model = ready.history.present;
    expect(canApplyPiTuning(ready)).toBe(true);
    const digest = computeModelDigest(model);
    const preview = tuningPreview(model, request, result, digest);
    expect(preview.error).toBeUndefined();
    expect(render(model, request, result)).toContain('tuning-apply-l1');
    const applied = applyTuningEdit(ready, preview.edit!);
    expect(applied.history.present.instances![0].overrides).toEqual({ kp: 0.0199, ki: 10, bias: 0.5, target: 12 });
    expect(undoWorkbench(applied).history.present.instances).toEqual(model.instances);
    expect(tuningPreview(model, { ...request, buckDesign: buckDesign() }, result, digest).error).toContain('不能截断');
    expect(tuningPreview(model, request, { ...result, parameterVersion: undefined }, digest).edit).toBeUndefined();
    expect(tuningPreview(model, request, { ...result, buckOperatingPoint: { ...result.buckOperatingPoint!, ccm: false } }, digest).error).toContain('DCM');
    const modified = structuredClone(model);
    modified.components!.find(c => c.type === 'Voltage')!.value = 30;
    expect(tuningPreview(modified, request, result, computeModelDigest(modified)).edit).toBeUndefined();
    modified.instances![0].overrides!.kd = 1;
    expect(canApplyPiTuning(open(modified))).toBe(false);
  });
});

describe('独立控制实验的模型编辑', () => {
  it('保留传递函数别名、维度和未改字段，已离散模型移除离散化方法', () => {
    const plant = sample().components!.find(c => c.id === 'plant')!;
    const original = parameterDraft(plant, true);
    const draft = { ...original, domain: 'discrete', numerator: '1, 2', initialState: '[1,2]' };
    const parsed = parseParameters(plant, draft);
    if (parsed.error !== null) throw new Error(parsed.error);
    const patch = parameterChanges(original, draft, parsed.patch);
    expect(patch).toStrictEqual({ numerator: [1, 2], initialState: [1, 2], domain: 'discrete', method: undefined });
    expect(parseParameters(plant, { ...draft, initialState: '[1]' }).error).toContain('初值');
    expect(parseParameters(plant, { ...draft, denominator: '0,1' }).error).toContain('分母');
  });

  it('状态空间检查矩阵与向量维度，Tustin 预畸变必须在奈奎斯特频率以内', () => {
    const block = createCatalogComponent(sample(), 'StateSpace', 'ss');
    const draft = { ...parameterDraft(block, true), a: '[[0,1],[-2,-3]]', b: '[0,1]', c: '[1,0]', method: 'tustin', prewarpRadS: '1000' };
    expect(parseParameters(block, draft, 0.001)).toMatchObject({ patch: { a: [[0, 1], [-2, -3]], b: [0, 1], c: [1, 0],
      method: { kind: 'tustin', prewarpRadS: 1000 } } });
    expect(parseParameters(block, { ...draft, prewarpRadS: '4000' }, 0.001).error).toContain('奈奎斯特');
    expect(parseParameters(block, { ...draft, c: '[1]' }).error).toContain('长度');
    expect(parseParameters(block, { ...draft, a: '[[1,2]]' }).error).toContain('方阵');
  });

  it('C3 控制器可以切回逐拍控制器并清除 method，禁止不兼容的初值或限幅', () => {
    const part = sample().components!.find(c => c.id === 'controller')!;
    const initial = parameterDraft(part, true);
    const draft = { ...initial, realization: 'sampled' };
    const parsed = parseParameters(part, draft);
    if (parsed.error !== null) throw new Error(parsed.error);
    expect(parameterChanges(initial, draft, parsed.patch)).toStrictEqual({ realization: undefined, method: undefined });
    expect(parseParameters(part, { ...initial, initialIntegral: '0.4' }).error).toContain('初值');
    expect(parseParameters(part, { ...initial, bias: '1' }).error).toContain('偏置');
    const html = renderToStaticMarkup(<ComponentParameters independentControl component={part} readOnly={false} onExecuteCommand={vi.fn()} />);
    expect(html).toContain('control-realization');
    expect(html).toContain('control-method');
    expect(html).toContain('data-parameter="filterRadS"');
  });
});
