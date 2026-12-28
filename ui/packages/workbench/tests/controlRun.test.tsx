import { createEmptyDocument, createUpdateComponentPropsCommand, type SchematicDocument } from '@ddea/canvas';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { normalizeDatasetPayload, WorkbenchBridge } from '../src/bridge.js';
import { createCatalogComponent } from '../src/componentCatalog.js';
import { ControlEventDetails } from '../src/components/ControlEventDetails.js';
import { parameterDraft, parseParameters } from '../src/components/ComponentParameters.js';
import { defaultRun, settingsError, SimulationSettings } from '../src/components/SimulationSettings.js';
import { canCreateControlExperiment, controlRunProblem, createControlExperiment } from '../src/controlInspection.js';
import { instrumentCommand, isLocalSignalDiagram, scopeSignalIds } from '../src/measurements.js';
import { runPreflight } from '../src/runPreflight.js';
import {
  applyCanvasCommand, applyProjectLoaded, createInitialWorkbenchState, prepareJobRun, undoWorkbench,
} from '../src/workbenchState.js';

function blankGraph() {
  const doc = createEmptyDocument('control', 'independent');
  doc.components = ['Constant', 'Constant', 'Sum', 'Gain', 'UnitDelay', 'Saturation', 'Scope']
    .map((type, i) => createCatalogComponent(doc, type, ['a', 'b', 'sum', 'gain', 'delay', 'limit', 'scope'][i]));
  doc.components[2].signs = [1, -1];
  doc.components[4].initialValue = -0.5;
  doc.connections = [
    ['a', 'sum', 'in1'], ['b', 'sum', 'in2'], ['sum', 'gain', 'in'], ['gain', 'delay', 'in'],
    ['delay', 'limit', 'in'], ['delay', 'scope', 'in1'], ['limit', 'scope', 'in2'],
  ].map(([source, target, portId], index) => ({
    id: `wire_${index}`, from: { instanceId: source, portId: 'out' }, to: { instanceId: target, portId },
  }));
  return doc;
}

function ready(doc: SchematicDocument, hostAvailable = true) {
  return runPreflight({
    doc, local: false, level: 'L1', deviceKind: 'shortWindow', deviceSpec: '',
    hostAvailable, projectLoaded: false, trustGranted: false, dirty: true, reasons: [],
  });
}

describe('UC09 独立控制实验', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('空白图可转为显式单根实验，旧图仍能本地预览，示波器通道沿用工作进程标识', () => {
    const local = blankGraph();
    const original = structuredClone(local);
    const model = createControlExperiment(local, defaultRun);
    expect(model.experiment).toEqual({ workload: { kind: 'control-unified' }, samplePeriod: 0.001, endTime: 1 });
    expect(model.clocks).toEqual([{ clockId: 'sample', period: 0.001 }]);
    expect(model.components?.every(part => part.clockId === 'sample')).toBe(true);
    expect(model.components![4].initialValue).toBe(-0.5);
    expect(model.connections).toEqual([]);
    expect(model.controlLinks).toHaveLength(7);
    expect(scopeSignalIds(model, 'scope')).toEqual(['delay.out', 'limit.out']);
    expect(isLocalSignalDiagram(model)).toBe(false);
    expect(isLocalSignalDiagram(local)).toBe(true);
    expect(local).toStrictEqual(original);
    expect(ready(model)).toBeUndefined();
    expect(ready(model, false)).toContain('桌面工作台');
    expect(canCreateControlExperiment(model)).toBe(false);
    expect(() => createControlExperiment(model, defaultRun)).toThrow('独立控制图');
    const sum = model.components![2];
    expect(parameterDraft(sum)).toMatchObject({ weights: '1, -1' });
    expect(parseParameters(sum, { weights: '2, -1, 0.25, 5' })).toMatchObject({
      patch: { weights: { in1: 2, in2: -1, in3: 0.25, in4: 5 } },
    });
  });

  it('拒绝空实验、外部依赖及未开放的模块，旧实验不经独立作业分派', () => {
    const empty = createControlExperiment(createEmptyDocument('control'), defaultRun);
    expect(ready(empty)).toContain('添加控制块');
    const model = createControlExperiment(blankGraph(), defaultRun);
    for (const type of ['CBlock', 'PWM', 'Missing']) {
      expect(ready({ ...model, components: [{ id: 'part', type }] })).toContain('part');
    }
    expect(ready({ ...model, module: {} })).toContain('仅支持独立');
    expect(ready({ ...model, kind: 'circuit' })).toContain('仅支持独立');
    const old = { ...blankGraph(), experiment: { workload: { kind: 'pi-samples' } } };
    expect(canCreateControlExperiment(old)).toBe(false);
    expect(controlRunProblem(old, false)).toBeUndefined();
  });

  it('仅在独立实验提供控制器限幅、积分、滤波与保持初值，原图的参数名保持不变', () => {
    const pid = { id: 'pid', type: 'PID', lowerLimit: 0.1, upperLimit: 0.9, initial: 0.4 };
    expect(parameterDraft(pid, true)).toMatchObject({
      lowerLimit: '0.1', upperLimit: '0.9', initial: '0.4', bias: '0.5', initialFilter: '0',
    });
    expect(parameterDraft(pid, true)).not.toHaveProperty('initialIntegral');
    expect(parameterDraft(pid)).not.toHaveProperty('bias');
    expect(parameterDraft({ id: 'pi', type: 'PI' }, true)).toMatchObject({
      initialIntegral: '0', min: '0.05', max: '0.95',
    });
    expect(parameterDraft({ id: 'hold', type: 'Hold' }, true)).toEqual({ initialValue: '0' });
  });

  it('从旧文件创建副本后不能覆盖原件，暂停编辑下一版不改变冻结输入，撤销可回到本地预览', () => {
    const local = blankGraph();
    const original = applyProjectLoaded(createInitialWorkbenchState(), {
      sourcePath: 'local.ddea', document: local, tree: null, normalizedPlan: null, probeTree: null,
      readOnly: true, trustGranted: false, knownDigests: {}, diagnostics: [],
    });
    const converted = applyCanvasCommand(original, {
      label: '创建独立控制实验', category: 'model',
      apply: doc => createControlExperiment(doc, defaultRun), revert: () => local,
    });
    expect(converted.requiresSaveAs).toBe(true);
    expect(isLocalSignalDiagram(undoWorkbench(converted).history.present)).toBe(true);
    const { state, frozenDocument, frozenRevision } = prepareJobRun(converted);
    const model = state.history.present;
    const edited = applyCanvasCommand({ ...state, job: { ...state.job, status: 'paused' } },
      instrumentCommand(model, createUpdateComponentPropsCommand('gain', { gain: 17 })));
    expect(edited.history.modelRevision).toBeGreaterThan(frozenRevision);
    expect(edited.history.present.components![3].gain).toBe(17);
    expect(edited.job.frozenDocument).toEqual(frozenDocument);
    expect(edited.job.frozenDocument!.components![3].gain).toBe(1);
    expect(edited.job.frozenDocument!.components![2]).not.toHaveProperty('ports');
  });

  it('记录间隔、任务周期和断点独立显示，读取已保存模型的数值', () => {
    const doc = createControlExperiment(blankGraph(), defaultRun);
    doc.experiment!.samplePeriod = 0.00005;
    doc.experiment!.endTime = 0.01;
    const html = renderToStaticMarkup(<SimulationSettings document={doc} local={false} settings={defaultRun}
      selection={null} onClose={vi.fn()} onApply={vi.fn()} />);
    expect(html).toContain('data-testid="control-task-period"');
    expect(html).toContain('data-testid="job-breakpoint-input"');
    expect(html).toContain('value="0.00005"');
    expect(html).toContain('value="0.001"');
    expect(settingsError({ ...defaultRun, step: '0' }, false, 7, doc)).toContain('记录间隔');
    expect(settingsError({ ...defaultRun, breakpoint: '0.5' }, false, 7, doc)).toContain('正整数');
  });

  it('另存由宿主选址，作业传递冻结文档与断点，单步、暂停、恢复和取消均绑定原运行标识', async () => {
    const postMessage = vi.fn();
    vi.stubGlobal('window', { chrome: { webview: { postMessage } } });
    const bridge = new WorkbenchBridge({
      onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError: vi.fn(),
    });
    const doc = createControlExperiment(blankGraph(), defaultRun);
    const saved = bridge.saveControlAs(doc);
    const { type, payload } = postMessage.mock.calls[0][0];
    expect(type).toBe('control.saveAs.v1');
    expect(payload).toEqual({ requestId: expect.any(String), document: doc });
    bridge.dispatchIncoming({ protocolVersion: '1.0', type: 'control.saved.v1',
      payload: { requestId: payload.requestId, path: 'saved.ddea' } });
    await expect(saved).resolves.toBe('saved.ddea');
    bridge.runJob({ frozenRevision: 8, frozenDocument: doc, breakpoints: [2] });
    expect(postMessage.mock.calls[1][0]).toMatchObject({ type: 'job.run' });
    expect(postMessage.mock.calls[1][0].payload).toEqual({ frozenRevision: 8, frozenDocument: doc, breakpoints: [2] });
    bridge.pauseJob('job');
    bridge.stepControl('job');
    bridge.resumeJob('job');
    bridge.cancelJob('job', false);
    expect(postMessage.mock.calls.slice(2).map(([message]) => [message.type, message.payload.runId]))
      .toEqual(['job.pause', 'control.step.v1', 'job.resume', 'job.cancel'].map(kind => [kind, 'job']));
  });

  it('导出控制模板只提交文档，拒绝把独立实验另存回复当作模板导出', async () => {
    const postMessage = vi.fn();
    vi.stubGlobal('window', { chrome: { webview: { postMessage } } });
    const bridge = new WorkbenchBridge({
      onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError: vi.fn(),
    });
    const doc = blankGraph();
    const result = bridge.exportControlTemplate(doc);
    const { type, payload } = postMessage.mock.calls[0][0];
    expect(type).toBe('control.exportTemplate.v1');
    expect(payload).toEqual({ requestId: expect.any(String), document: doc });
    for (const [kind, path] of [['control.saved.v1', 'old.ddea'], ['control.templateExported.v1', 'new.ddea']]) {
      bridge.dispatchIncoming({ protocolVersion: '1.0', type: kind, payload: { requestId: payload.requestId, path } });
    }
    await expect(result).resolves.toBe('new.ddea');
  });

  it('逐拍观察保留任务内序号、全局事件序号、输入、状态与发布前后值', () => {
    const stateChanges = { left: -0.5, right: 1.5, inputs: { in: 1.5 }, state: { stored: 1.5, frozen: false },
      clockId: 'sample', sequence: 1, tick: 10000000, microstep: 0 };
    const event = normalizeDatasetPayload({ runId: 'job', signals: [], events: [{
      source: 'delay.out', time: 1e-5, sequence: 8, tick: 10000000, microstep: 0, stateChanges,
    }] }).events[0];
    expect(event.stateChanges).toEqual(stateChanges);
    const html = renderToStaticMarkup(<ControlEventDetails event={event} />);
    expect(html).toContain('data-testid="control-event-details"');
    expect(html).toContain('data-source="delay.out"');
    expect(html).toContain('data-sequence="8"');
    expect(html).toContain('data-task-sequence="1"');
    expect(html).toContain('t⁻ -0.5 → t⁺ 1.5');
    expect(html).toContain('存储值=1.5');
    expect(html).toContain('输入 in=1.5');
  });
});
