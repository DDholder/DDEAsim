/// <reference types="vite/client" />
import type { SchematicDocument } from '@ddea/canvas';
import type { DiscreteEventRecord } from '@ddea/scope';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, it, expect, vi } from 'vitest';
import native from '../../../../tests/control/unified/joint/native.ddea?raw';
import rows from '../../../../tests/control/unified/joint/vectors.json?raw';
import joint from '../../../../tests/control/unified/joint/native-dual.json?raw';
import { WorkbenchBridge, type CBlockHeaderSpec, type RunLoadedMetadata } from '../src/bridge.js';
import { captureControlRecord, validateVectors } from '../src/cblockVectors.js';
import { CBlockInputs, legacyInput, prepareDebugInput, recordDraft } from '../src/components/CBlockInputs.js';
import { CBlockComparison, outputComparison } from '../src/components/CBlockComparison.js';

const document: SchematicDocument = JSON.parse(native);
const component = document.components![0];
const spec = component.cblock!;
const meta: RunLoadedMetadata = {
  engine: 'circuit-l1/1', runId: 'ctrl', format: 'ddea.run/1', sourcePath: 'ctrl',
  status: 'completed', isComplete: true, hasGap: false, lastCommitS: 7, verifiedPrefixD: 7,
  diagnostics: [], envelopeMode: 'inline',
};
function key(tick: number, sequence: number) {
  return { sequence, tick, time: tick * 1e-12, microstep: 0, priority: 0, stableId: 'A' };
}
function sample(id: string, tick: number, sequence: number, current = 1): DiscreteEventRecord {
  return { source: 'control.sample', key: key(tick, sequence), stateChanges: {
    tick, path: ['站', id], inputs: { reference: 7, voltage: 4, current, reset: current < 0 ? 1 : 0 },
    outputs: { duty: 0.25 },
  } };
}

describe('逐端口调试来源和参数校验', () => {
  it('保持工程夹具中的数组、布尔、单实例复位和异步边沿间隔', () => {
    const input = JSON.parse(rows);
    input.rows[0].dtTicks = 10000000;
    input.rows[1].dtTicks = 0;
    input.rows[1].inputs.fault = 1;
    input.rows[3].dtTicks = 10100000;
    expect(validateVectors(input, spec)).toEqual(input);
    expect(validateVectors(JSON.parse(joint), spec)).toEqual(JSON.parse(joint));
    expect(() => validateVectors(input, { ...spec, reentrant: false })).toThrow(/可重入/);
    expect(prepareDebugInput({ mode: 'rows', text: joint }, spec).error).toContain('来源');
    expect(prepareDebugInput({ mode: 'circuit', text: joint }, spec).value?.origin.label).toContain('dual.ddec');
    expect(prepareDebugInput({ mode: 'rows', text: rows.replace('/1', '/2') }, spec).error).toContain('/1');
    const html = renderToStaticMarkup(<CBlockInputs draft={{ mode: 'rows', text: rows }} locked component={component}
      prepared={prepareDebugInput({ mode: 'rows', text: rows }, spec)} update={vi.fn()} />);
    expect(html).toContain('<fieldset disabled=""');
    expect(html).toContain('2 个实例');
  });

  it('拒绝错宽、非法布尔、未知输入、漏拍、混用来源和越界相对路径', () => {
    const invalid = (change: (data: ReturnType<typeof JSON.parse>) => void, text = rows) => {
      const data = JSON.parse(text);
      change(data);
      expect(() => validateVectors(data, spec)).toThrow();
    };
    invalid(v => { v.rows[0].inputs.feedback = [42]; });
    invalid(v => { v.rows[0].inputs.fault = 2; });
    invalid(v => { v.rows[0].inputs.missing = 1; });
    invalid(v => { v.rows[0].reset = 1; });
    invalid(v => { v.rows[1].dtTicks = 10000000; });
    invalid(v => { v.rows[2].tick = 0; });
    invalid(v => { v.rows[2].sequence = 3; });
    invalid(v => { v.rows = v.rows.slice(0, 1); });
    invalid(v => { v.instances[0].periodTicks = 0; });
    invalid(v => { v.instances[0].params = {}; });
    invalid(v => { v.circuit = { relativePath: 'dual.ddec' }; });
    invalid(v => { v.circuit.relativePath = '..\\other.ddec'; }, joint);
    invalid(v => { v.instances[0].bindings.outputs = { missing: 'duty' }; }, joint);
    invalid(v => { v.instances[0].bindings.outputs.enable = 'duty'; }, joint);
  });

  it('显式选择完整记录，逐次映射数组元素，保留物理时间并重排实例序号', () => {
    const events = [sample('A', 3, 14), sample('B', 3, 19), sample('A', 104, 37, -2)];
    for (const partial of [{ hasGap: true }, { hasPartialTail: true }, { isComplete: false }, { engine: 'cblock-runner/1' }]) {
      expect(captureControlRecord(events, { ...meta, ...partial })).toBeUndefined();
    }
    expect(captureControlRecord([...events, events[2]], meta)).toBeUndefined();
    const record = captureControlRecord(events, meta)!;
    expect(record.groups).toHaveLength(2);
    const draft = recordDraft(component, record, 0);
    expect(prepareDebugInput(draft, spec, record).error).toContain('feedback');
    const config = JSON.parse(draft.text);
    config.inputs.feedback = ['voltage', 'current'];
    config.inputs.fault = 'reset';
    draft.text = JSON.stringify(config);
    const { value } = prepareDebugInput(draft, spec, record);
    expect(value?.vectors?.instances).toEqual([{ path: ['站', 'A'], periodTicks: 101, side: 'left', trigger: 'periodic', params: { gain: 0.05 } }]);
    expect(value?.vectors?.rows?.[1]).toEqual({ path: ['站', 'A'], tick: 104, sequence: 1, reset: false,
      inputs: { reference: 7, feedback: [4, -2], fault: 1 } });
    const step = { sequence: 1, tick: 104, path: ['站', 'A'], outputs: { duty: 0.5 } };
    expect(outputComparison(step, value!.origin)[0].difference).toBe(0.25);
    expect(outputComparison({ ...step, tick: 105 }, value!.origin)[0].expected).toBeUndefined();
    expect(outputComparison({ ...step, path: ['站', 'B'] }, value!.origin)[0].expected).toBeUndefined();
    expect(prepareDebugInput(draft, spec, { ...record, runId: 'new' }).error).toContain('明确选择');
    delete record.groups[0].samples[1].inputs.current;
    expect(prepareDebugInput(draft, spec, record).error).toContain('第 1 拍缺少输入 current');
  });

  it('使用同拍内置映射，逐实例显示原生调用与首差，不给未绑定端口虚构参考', () => {
    const events: DiscreteEventRecord[] = [0, 1, 2].map(i => ({ key: key(3 + i * 10, 2 + i), source: 'cblock.step', stateChanges: {
      path: ['ctrlA'], tick: 3 + i * 10, dtTicks: 10, sequence: i, side: 'right', reset: false, callCount: i + 1,
      inputs: { reference: 1 }, outputs: { cmd: 0.5, calls: i + 1 },
      referencePorts: { cmd: 'duty' }, referenceOutputs: { cmd: i === 0 ? 0.5 : 0.25 },
    } }));
    const compared = outputComparison(events[1].stateChanges!);
    expect(compared[0]).toMatchObject({ name: 'cmd', port: 'duty', difference: 0.25 });
    expect(compared[1].expected).toBeUndefined();
    const text = renderToStaticMarkup(<CBlockComparison result={{ meta: { ...meta, engine: 'cblock-runner/1' }, events }} />);
    for (const label of ['ctrlA', 't⁺', '首个差异 · 第 1 拍', '3 ps', 'duty', '同拍比较']) expect(text).toContain(label);
  });

  it('旧样本及旧生成消息保持原样，向量和严格接口仅在显式选择后发送', () => {
    const postMessage = vi.fn();
    vi.stubGlobal('window', { chrome: { webview: { postMessage } } });
    try {
      const bridge = new WorkbenchBridge({ onFixtureLoaded: vi.fn(), onFixtureError: vi.fn(), onExportCompleted: vi.fn(), onExportError: vi.fn() });
      const vectors = validateVectors(JSON.parse(rows), spec);
      const params: Parameters<WorkbenchBridge['debugRunCBlock']>[0] = { document, componentId: 'CB1', config: {
        sources: ['native.c'], includeDirs: [], defines: [], extraOptions: [], toolchain: 'auto', profile: 'debug',
      } };
      const { blockName, inputs, outputs, params: fields, state } = spec as CBlockHeaderSpec;
      const hdr = { blockName, inputs, outputs, params: fields, state };
      bridge.generateCBlockHeader(hdr);
      bridge.generateCBlockHeader({ ...hdr, reentrant: true }, true);
      expect(prepareDebugInput(legacyInput).value?.samples).toBeUndefined();
      const samples = prepareDebugInput({ mode: 'samples', text: '0 1，-2' }).value?.samples;
      expect(samples).toEqual([0, 1, -2]);
      bridge.debugRunCBlock({ ...params, samples });
      bridge.debugRunCBlock({ ...params, vectors, frozenRevision: 19 });
      expect(postMessage.mock.calls.map(([m]) => m.payload)).toEqual([
        { spec: hdr }, { spec: { ...hdr, reentrant: true }, vectors: true },
        { ...params, samples }, { ...params, vectors, frozenRevision: 19 },
      ]);
    } finally { vi.unstubAllGlobals(); }
  });
});
