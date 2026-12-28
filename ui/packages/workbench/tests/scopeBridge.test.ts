import { afterEach, describe, expect, it, vi } from 'vitest';
import { WorkbenchBridge, type ScopeEnvelopeBufferMeta } from '../src/bridge.js';

function setup() {
  const postMessage = vi.fn(), releaseBuffer = vi.fn(), onEnvelopeReceived = vi.fn();
  const onRunError = vi.fn(), onRunLoaded = vi.fn(), onExportError = vi.fn();
  let receive!: (event: { additionalData: ScopeEnvelopeBufferMeta; getBuffer(): ArrayBuffer }) => void;
  const webview = {
    postMessage, releaseBuffer, removeEventListener: vi.fn(),
    addEventListener(type: string, fn: typeof receive) {
      if (type === 'sharedbufferreceived') receive = fn;
    },
  };
  vi.stubGlobal('window', { chrome: { webview } });
  const bridge = new WorkbenchBridge({
    onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError,
    onRunLoaded, onEnvelopeReceived, onRunError,
  });
  bridge.connect('circuit');
  const load = (runId: string, verifiedPrefixD: number, extra = {}) => bridge.dispatchIncoming({
    protocolVersion: '1.0', type: 'run.loaded',
    payload: { runId, verifiedPrefixD, status: 'running', envelopeMode: 'shared_buffer', ...extra },
  });
  const send = (meta: ScopeEnvelopeBufferMeta) => {
    const buffer = new ArrayBuffer(64);
    new Uint8Array(buffer).set(new TextEncoder().encode('DDEAENV1'));
    const view = new DataView(buffer);
    view.setUint32(8, 1, true);
    view.setFloat64(24, meta.generation ?? 1, true);
    receive({ additionalData: meta, getBuffer: () => buffer });
    return buffer;
  };
  return { bridge, load, send, postMessage, releaseBuffer, onEnvelopeReceived, onRunLoaded, onRunError, onExportError };
}

describe('多台示波器共享缓冲', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('按台保留缓冲，逆序到达及停靠关闭时只释放对应台的帧', () => {
    const { bridge, load, send, postMessage, releaseBuffer, onEnvelopeReceived } = setup();
    const runId = '仿真一';
    load(runId, 3);
    const global = send({ runId, generation: 1 });
    bridge.requestEnvelope(0, 4, 320, '甲', 1, ['a.out', 'a.out', 'b.out']);
    expect(postMessage.mock.calls.at(-1)?.[0]).toMatchObject({
      type: 'scope.requestEnvelope',
      payload: { runId, scopeId: '甲', requestSeq: 1, signalIds: ['a.out', 'b.out'], viewStart: 0, viewEnd: 4, pixelWidth: 320 },
    });
    bridge.requestEnvelope(6, 10, 400, '乙', 2);
    const b = send({ runId, generation: 3, scopeId: '乙', requestSeq: 2 });
    const a = send({ runId, generation: 2, scopeId: '甲', requestSeq: 1 });
    load(runId, 4);
    expect(releaseBuffer).not.toHaveBeenCalled();
    bridge.requestEnvelope(1, 2, 320, '甲', 3);
    const late = send({ runId, generation: 4, scopeId: '甲', requestSeq: 1 });
    const a2 = send({ runId, generation: 5, scopeId: '甲', requestSeq: 3 });
    expect(onEnvelopeReceived).toHaveBeenCalledTimes(4);
    expect(releaseBuffer.mock.calls.map(([buf]) => buf)).toEqual([late, a]);
    bridge.releaseScopeBuffer('乙');
    const closed = send({ runId, generation: 6, scopeId: '乙', requestSeq: 2 });
    expect(onEnvelopeReceived).toHaveBeenCalledTimes(4);
    expect(releaseBuffer.mock.calls.map(([buf]) => buf)).toEqual([late, a, b, closed]);
    bridge.disconnect();
    expect(releaseBuffer.mock.calls.map(([buf]) => buf)).toEqual([late, a, b, closed, global, a2]);
  });

  it('拒绝旧作业、旧进度和已过期的绘制帧，保留无示波器标识的初始化路径', () => {
    const { load, send, onEnvelopeReceived, releaseBuffer } = setup();
    load('旧', 4);
    send({ runId: '旧', generation: 8 });
    load('新', 2);
    send({ runId: '旧', generation: 9 });
    send({ runId: '新', generation: 11, verifiedPrefixD: 2 });
    send({ runId: '新', generation: 10 });
    send({ runId: '新', generation: 12, verifiedPrefixD: 1 });
    expect(onEnvelopeReceived).toHaveBeenCalledTimes(2);
    expect(releaseBuffer).toHaveBeenCalledTimes(4);
  });

  it('同一次运行增量合并事件，暂停和完成时的快照覆盖预览', () => {
    const { load, onRunLoaded, onRunError } = setup();
    load('甲', 1, { events: [{ sequence: 0, source: 'A' }], eventOffset: 0 });
    load('甲', 2, { events: [{ sequence: 1, source: 'B' }], eventOffset: 1 });
    expect(onRunLoaded.mock.calls.at(-1)?.[0].events).toMatchObject([{ source: 'A' }, { source: 'B' }]);
    load('甲', 3, { eventOffset: 5 });
    expect(onRunError).toHaveBeenCalledTimes(1);
    load('甲', 3, { status: 'paused', events: [{ sequence: 0, source: 'C' }] });
    expect(onRunLoaded.mock.calls.at(-1)?.[0].events).toMatchObject([{ source: 'C' }]);
    load('甲', 4, { status: 'completed', events: [] });
    expect(onRunLoaded.mock.calls.at(-1)?.[0].events).toEqual([]);
  });

  it('按端口顺序导出原生通道和反接电压，历史查看器仍导出全记录', () => {
    const { bridge, load, postMessage, onRunLoaded } = setup();
    load('实验', 20, { signals: [{ id: 'vout', unit: 'V' }, { id: 'gate' }, { id: 'duty' }] });
    const dataset = onRunLoaded.mock.calls.at(-1)?.[0];
    dataset.signals.push({ descriptor: { id: '表.out' }, voltageSource: 'vout', voltageFactor: -1, samples: [] });
    const range = { startTime: 0, endTime: 1 };
    const sources = new Map([['表.out', '表.out'], ['gate', 'gate'], ['gate · 通道 3', 'gate']]);
    bridge.exportRaw('json', range, dataset, undefined, false, { id: '示波器', sources });
    expect(postMessage.mock.calls.at(-1)?.[0].payload).toEqual({
      format: 'json', window: range, runId: '实验', scopeId: '示波器',
      channels: [{ id: '表.out', source: 'vout', factor: -1 },
        { id: 'gate', source: 'gate', factor: 1 }, { id: 'gate · 通道 3', source: 'gate', factor: 1 }],
    });
    bridge.exportRaw('csv', range, dataset);
    expect(postMessage.mock.calls.at(-1)?.[0].payload).toEqual({ format: 'csv', window: range });
  });

  it('混合导出仅附加接入本台的本地测量，按信号源去重', () => {
    const { bridge, load, postMessage, onRunLoaded } = setup();
    load('实验', 20, { signals: [{ id: 'vout', unit: 'V' }] });
    const native = onRunLoaded.mock.calls.at(-1)?.[0];
    const samples = [{ time: 0, side: 'continuous', value: 0 }, { time: 1, side: 'continuous', value: 2 }];
    const descriptor = { id: 'pwm.out', name: '脉冲', unit: 'V', quantity: 'voltage', kind: 'discrete' };
    const dataset = { ...native, signals: [...native.signals, { descriptor, samples }] };
    const sources = new Map([['vout', 'vout'], ['pwm.out', 'pwm.out'], ['重复通道', 'pwm.out']]);
    bridge.exportRaw('json', { startTime: 0, endTime: 1 }, dataset, undefined, false, { id: '甲', sources });
    const payload = postMessage.mock.calls.at(-1)?.[0].payload;
    expect(payload.channels).toHaveLength(3);
    expect(payload.instruments).toEqual([{ ...descriptor, samples }]);
  });

  it('原生与本地混合导出缺少原始数据时给出提示，不回退导出其他通道', () => {
    const { bridge, load, postMessage, onRunLoaded, onExportError } = setup();
    load('实验', 20, { signals: [{ id: 'vout', unit: 'V' }] });
    const native = onRunLoaded.mock.calls.at(-1)?.[0];
    const dataset = { ...native, signals: [...native.signals, { descriptor: { id: 'pwm.out' }, samples: [] }] };
    postMessage.mockClear();
    const scope = { id: '甲', sources: new Map([['vout', 'vout'], ['pwm.out', 'pwm.out']]) };
    bridge.exportRaw('csv', { startTime: 0, endTime: 1 }, dataset, undefined, false, scope);
    expect(postMessage).not.toHaveBeenCalled();
    expect(onExportError.mock.calls.at(-1)?.[0].code).toBe('export.local_measurement');
    load('第二次实验', 30, { signals: [{ id: 'vout' }] });
    bridge.exportRaw('json', { startTime: 0, endTime: 1 }, dataset, undefined, false, scope);
    expect(postMessage).not.toHaveBeenCalled();
    expect(onExportError.mock.calls.at(-1)?.[0].code).toBe('export.run_changed');
  });
});
