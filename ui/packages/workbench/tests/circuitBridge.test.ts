import { afterEach, describe, expect, it, vi } from 'vitest';
import { WorkbenchBridge } from '../src/bridge.js';
import { createDemoCircuitDocument } from './exampleDocuments.js';

function setup() {
  const postMessage = vi.fn();
  vi.stubGlobal('window', { chrome: { webview: { postMessage } } });
  const bridge = new WorkbenchBridge({
    onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError: vi.fn(),
  });
  const last = () => postMessage.mock.calls.at(-1)![0];
  const reply = (payload: object, type = 'circuit.compiled.v1') => bridge.dispatchIncoming({
    protocolVersion: '1.0', type, payload: { requestId: last().payload.requestId, ...payload },
  });
  const input = { frozenRevision: 3, frozenDocument: createDemoCircuitDocument() };
  const report = { frozenRevision: 3, ok: true, planDigest: 'd1', channels: [
    { id: 'v', unit: 'V', side: 'right' },
  ], diagnostics: [] };
  return { bridge, input, report, last, reply };
}

describe('通用电路预检、作业与另存', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('仅接受当前请求和修订，内存电路不携带旧路径', async () => {
    const { bridge, input, report, last, reply } = setup();
    const old = bridge.compileCircuit({ ...input, sourcePath: 'old.ddec' });
    const requestId = last().payload.requestId;
    const current = bridge.compileCircuit(input);
    await expect(old).rejects.toThrow('新版');
    expect(last()).toMatchObject({ type: 'circuit.compile.v1', payload: input });
    expect(last().payload).not.toHaveProperty('sourcePath');
    reply({ ...report, requestId, planDigest: 'old' });
    reply(report);
    await expect(current).resolves.toMatchObject(report);
    bridge.runJob({ ...input, circuitPlanDigest: report.planDigest });
    expect(last().payload).toEqual({ ...input, circuitPlanDigest: 'd1' });
    bridge.stepCircuit('job');
    expect(last()).toMatchObject({ type: 'circuit.step.v1', payload: { runId: 'job' } });
  });

  it('拒绝修订错位或通道残缺，正常转交可定位诊断', async () => {
    const { bridge, input, report, reply } = setup();
    for (const changed of [{ frozenRevision: 4 }, { channels: [{}] }, { planDigest: '' }]) {
      const pending = bridge.compileCircuit(input);
      reply({ ...report, ...changed });
      await expect(pending).rejects.toThrow('预检回执');
    }
    const pending = bridge.compileCircuit(input);
    const failure = { ok: false, frozenRevision: 3, diagnostics: [{ message: '断口', pointer: '/components/2/n' }] };
    reply(failure);
    await expect(pending).resolves.toMatchObject(failure);
  });

  it('仅转交当前预检的有效模型清单，兼容不含清单的旧回执', async () => {
    const { bridge, input, report, reply, last } = setup();
    const param = { name: '导通电阻', value: 0.01, unit: 'Ω', source: '元件工程参数' };
    const device = { id: 'Q1', type: 'IGBT', parameters: [param], limitations: [] };
    const modelAudit = { devices: [device], limitations: ['未计开关损耗'] };
    const pending = bridge.compileCircuit(input);
    const requestId = last().payload.requestId;
    reply({ ...report, modelAudit });
    await expect(pending).resolves.toMatchObject({ modelAudit });
    const next = bridge.compileCircuit(input);
    reply({ ...report, modelAudit, requestId });
    reply(report);
    await expect(next).resolves.not.toHaveProperty('modelAudit');
    for (const changed of [
      { devices: [null], limitations: [] },
      { devices: [device], limitations: [1] },
      { devices: [{ ...device, parameters: [{ ...param, value: null }] }], limitations: [] },
    ]) {
      const invalid = bridge.compileCircuit(input);
      reply({ ...report, modelAudit: changed });
      await expect(invalid).rejects.toThrow('预检回执');
    }
  });

  it('另存为仅发送文档，宿主返回路径或取消', async () => {
    const { bridge, input, reply, last } = setup();
    const pending = bridge.saveCircuitAs(input.frozenDocument);
    expect(last().payload).toEqual({ requestId: expect.any(String), document: input.frozenDocument });
    reply({ path: 'old.ddraft' }, 'editorDraft.result.v1');
    reply({ path: 'new.ddec' }, 'circuit.saved.v1');
    await expect(pending).resolves.toBe('new.ddec');
    const cancelled = bridge.saveCircuitAs(input.frozenDocument);
    reply({ cancelled: true }, 'circuit.saved.v1');
    await expect(cancelled).resolves.toBeUndefined();
    const migrated = bridge.saveCircuitAs(input.frozenDocument, 'old.ddec');
    expect(last().payload).toEqual({ requestId: expect.any(String), document: input.frozenDocument, sourcePath: 'old.ddec' });
    reply({ path: 'old.circuit-l1.ddec' }, 'circuit.saved.v1');
    await expect(migrated).resolves.toBe('old.circuit-l1.ddec');
  });

  it('取消只影响当前预检，迟到的回执不能唤醒新请求', async () => {
    const { bridge, input, last, reply, report } = setup();
    const pending = bridge.compileCircuit(input);
    const requestId = last().payload.requestId;
    bridge.cancelCircuitCompile();
    await expect(pending).rejects.toThrow('取消');
    expect(last()).toMatchObject({ type: 'circuit.cancel.v1', payload: { requestId } });
    const retry = bridge.compileCircuit(input);
    reply({ ...report, requestId, planDigest: 'late' });
    reply(report);
    await expect(retry).resolves.toMatchObject(report);
  });

  it('导出模板仅发送文档，不切换工程，也不接收普通另存回执', async () => {
    const { bridge, input, last, reply } = setup();
    const request = bridge.exportCircuitTemplate({ document: input.frozenDocument });
    expect(last()).toMatchObject({ type: 'circuit.exportTemplate.v1', payload: { document: input.frozenDocument } });
    expect(last().payload).not.toHaveProperty('path');
    reply({ path: 'old.ddec' }, 'circuit.saved.v1');
    reply({ path: 'child.ddec' }, 'circuit.templateExported.v1');
    await expect(request).resolves.toBe('child.ddec');
  });
});
