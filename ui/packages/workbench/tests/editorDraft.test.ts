import { afterEach, describe, expect, it, vi } from 'vitest';
import { computeModelDigest, decodeEditorGraph, ensureDocumentView, type SchematicDocument } from '@ddea/canvas';
import circuit from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import control from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_pi.ddea?raw';
import { editorDraftMaxBytes, inspectEditorDraft, serializeEditorDraft, restoreEditorDraft } from '../src/editorDraft.js';
import { WorkbenchBridge } from '../src/bridge.js';
import { createDemoCircuitDocument, createDemoControlDocument } from './exampleDocuments.js';
import { driveError } from '../src/controllerWiring.js';

function brokenCircuit(): SchematicDocument {
  const doc = ensureDocumentView(JSON.parse(circuit));
  const a = { x: 25, y: 60 }, b = { x: 150, y: 60 };
  doc.view!.openNets = [{
    netId: 'in', pins: [{ key: 'term:Vin.p', point: a }, { key: 'term:Q1.p', point: b }],
    segments: [{ key: 'g1', path: [a, b] }], removed: ['g1'],
  }];
  doc.view!.instruments = {
    components: [{ id: 'VM', type: 'MeasurementProbe' }, { id: 'S', type: 'Scope' }],
    connections: [
      { id: 'VM+', from: { instanceId: 'load', portId: 'p' }, to: { instanceId: 'VM', portId: 'p' } },
      { id: 'VMout', from: { instanceId: 'VM', portId: 'out' }, to: { instanceId: 'S', portId: 'in1' } },
    ],
  };
  doc.view!.wires.VMout = { waypoints: [{ x: 110, y: 88 }], tap: { x: 90, y: 88 } };
  doc.view!.components.VM = { x: 140, y: 88, width: 68, height: 48, rotation: 90 };
  doc.components!.push({ id: 'Rin', type: 'R', value: 2 });
  doc.extension = { keep: [1, false] };
  return doc;
}

describe('独立工程草稿', () => {
  const base: SchematicDocument = JSON.parse(circuit);
  const digest = computeModelDigest(base);
  const text = () => serializeEditorDraft(brokenCircuit(), digest);

  it('合法冲突草稿只返回独立副本，伪造标识、非法基准与超限内容仍被拒绝', () => {
    expect(inspectEditorDraft(text(), base, digest).conflict).toBe(false);
    const copy = inspectEditorDraft(text(), base, 'changed');
    expect(copy.conflict).toBe(true);
    expect(copy.document.view?.openNets?.[0].removed).toEqual(['g1']);
    expect(copy.document).not.toBe(base);
    expect(inspectEditorDraft(text(), { ...base, projectId: 'other' }, digest).conflict).toBe(true);
    const invalid = JSON.parse(text());
    invalid.base.projectId = 'forged';
    expect(() => inspectEditorDraft(JSON.stringify(invalid), base, 'changed')).toThrow('工程标识');
    invalid.base.digest = '';
    expect(() => inspectEditorDraft(JSON.stringify(invalid), base, 'changed')).toThrow('基准工程');
    expect(() => inspectEditorDraft('电'.repeat(Math.ceil(editorDraftMaxBytes / 3)), base, digest)).toThrow('16 MiB');
  });

  it.each([base, JSON.parse(control), createDemoCircuitDocument(), createDemoControlDocument()])(
    '旧项目与内置样例 $projectId 可无损恢复', doc => {
      const token = computeModelDigest(doc);
      const copy = restoreEditorDraft(serializeEditorDraft(doc, token), doc, token);
      expect(copy).toEqual(JSON.parse(JSON.stringify(doc)));
      expect(copy).not.toBe(doc);
    });

  it('断线、半接电压表、折点和扩展属性均保留，原工程不变，断口继续阻断运行', () => {
    const source = brokenCircuit(), snapshot = structuredClone(source);
    const draft = serializeEditorDraft(source, digest);
    expect(source).toStrictEqual(snapshot);
    expect(computeModelDigest(source)).not.toBe(digest);
    const restored = restoreEditorDraft(draft, base, digest);
    expect(restored).toEqual(JSON.parse(JSON.stringify(snapshot)));
    expect(driveError(restored)).toContain('断开');
    // 未接入的 Rin 还有两个独立端子，直接检查断口两侧成员，避免靠总数判断连通性。
    const pins = decodeEditorGraph(restored).nets.map(n => n.terminals.map(t => t.ownerId + '.' + t.portId));
    expect(pins).toContainEqual(['Vin.p']);
    expect(pins).toContainEqual(['Q1.p']);
    restored.components!.pop();
    expect(source).toStrictEqual(snapshot);
    expect(base).toStrictEqual(JSON.parse(circuit));
  });

  it('拒绝非草稿、未知版本、已变化的基准和伪造的内部工程身份', () => {
    expect(() => restoreEditorDraft(circuit, base, digest)).toThrow('版本');
    expect(() => restoreEditorDraft('{', base, digest)).toThrow('解析');
    expect(() => restoreEditorDraft(text(), base, 'changed')).toThrow('基准工程');
    expect(() => restoreEditorDraft(text(), { ...base, kind: 'control' }, digest)).toThrow('基准工程');
    expect(() => restoreEditorDraft(text(), { ...base, projectId: 'other' }, digest)).toThrow('基准工程');
    const draft = JSON.parse(text());
    expect(() => restoreEditorDraft(JSON.stringify({ ...draft, version: 2 }), base, digest)).toThrow('版本');
    draft.document.projectId = 'other';
    expect(() => restoreEditorDraft(JSON.stringify(draft), base, digest)).toThrow('工程标识');
  });

  it.each(['constructor', 'prototype', '__proto__'])('拒绝任意嵌套层级的危险键 %s', key => {
    const draft = JSON.parse(text());
    draft.document.extension = { [key]: { polluted: 1 } };
    expect(() => restoreEditorDraft(JSON.stringify(draft), base, digest)).toThrow('不安全');
    expect(Object.hasOwn(Object.prototype, 'polluted')).toBe(false);
  });

  it('无效形状、损坏断口和视图夹带原生器件均拒绝恢复', () => {
    const edits: ((doc: SchematicDocument) => void)[] = [
      doc => { doc.ports = {} as never; },
      doc => { doc.components!.push(doc.components![0]); },
      doc => { doc.view!.wires.VMout.waypoints = [null as never]; },
      doc => { doc.view!.gridSize = 0; },
      doc => { doc.view!.components.VM.height = -1; },
      doc => { doc.view!.viewport.panX = Number.MAX_VALUE; },
      doc => { doc.view!.buckDrive = { gate: 'false' as never }; },
      doc => { doc.view!.openNets![0].removed = ['不存在']; },
      doc => { doc.view!.openNets![0].pins[0].key = 'term:missing.p'; },
      doc => { doc.view!.openNets![0].pins[0].key = 'term:load.p'; },
      doc => { doc.view!.openNets![0].segments[0].path = []; },
      doc => { doc.view!.instruments!.components[0].type = 'Voltage'; },
      doc => { doc.view!.instruments!.components[0].p = 'in'; },
      doc => { doc.view!.instruments!.connections[0].to.instanceId = 'load'; },
    ];
    for (const edit of edits) {
      const draft = JSON.parse(text());
      edit(draft.document);
      expect(() => restoreEditorDraft(JSON.stringify(draft), base, digest)).toThrow('草稿');
    }
    expect(base).toStrictEqual(JSON.parse(circuit));
  });
});

describe('桌面草稿 IPC', () => {
  afterEach(() => vi.unstubAllGlobals());
  function setup() {
    const postMessage = vi.fn();
    vi.stubGlobal('window', { chrome: { webview: { postMessage } } });
    const bridge = new WorkbenchBridge({
      onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError: vi.fn(),
    });
    const reply = (payload: object) => bridge.dispatchIncoming({
      protocolVersion: '1.0', type: 'editorDraft.result.v1',
      payload: { requestId: postMessage.mock.calls.at(-1)![0].payload.requestId, ...payload },
    });
    return { bridge, postMessage, reply };
  }

  it('宿主决定路径，按请求标识关联回执，忽略过期消息', async () => {
    const { bridge, postMessage, reply } = setup();
    const saved = bridge.saveEditorDraft('data');
    const save = postMessage.mock.calls[0][0];
    expect(save.type).toBe('editorDraft.save.v1');
    expect(save.payload).toEqual({ requestId: expect.any(String), text: 'data' });
    await expect(bridge.openEditorDraft()).rejects.toThrow('当前的草稿操作');
    reply({ path: 'first.ddraft' });
    await expect(saved).resolves.toBe('first.ddraft');
    const pending = bridge.openEditorDraft();
    const open = postMessage.mock.calls[1][0];
    expect(open.type).toBe('editorDraft.open.v1');
    expect(open.payload).toEqual({ requestId: expect.any(String) });
    reply({ requestId: save.payload.requestId, error: '过期消息' });
    const result = { path: 'second.ddraft', conflict: true, text: 'data' };
    reply(result);
    await expect(pending).resolves.toEqual(result);
  });

  it('取消、失败和断开连接均释放待处理请求，缺少冲突标记不执行恢复', async () => {
    const { bridge, reply } = setup();
    const cancelled = bridge.openEditorDraft();
    reply({ cancelled: true });
    await expect(cancelled).resolves.toBeUndefined();
    const failed = bridge.saveEditorDraft('data');
    reply({ error: '同名草稿已存在' });
    await expect(failed).rejects.toThrow('同名草稿');
    const invalid = bridge.openEditorDraft();
    reply({ path: 'first.ddraft', text: 'data' });
    await expect(invalid).rejects.toThrow('不完整');
    const disconnected = bridge.openEditorDraft();
    bridge.disconnect();
    await expect(disconnected).rejects.toThrow('连接已断开');
  });

  it('作业请求仅在显式选择时附带版本化电压测点', () => {
    const { bridge, postMessage } = setup();
    const job = { frozenDocument: createDemoCircuitDocument(), frozenRevision: 1 };
    bridge.runJob(job);
    expect(postMessage.mock.calls[0][0].payload).toEqual(job);
    const voltageObservations = { version: 1 as const, pairs: [{ p: 'sw', n: '0' }] };
    bridge.runJob({ ...job, voltageObservations });
    expect(postMessage.mock.calls[1][0].payload).toEqual({ ...job, voltageObservations });
  });
});
