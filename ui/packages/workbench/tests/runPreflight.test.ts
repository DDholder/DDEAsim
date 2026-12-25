import { createEmptyDocument, type SchematicDocument } from '@ddea/canvas';
import { describe, expect, it } from 'vitest';
import { driveError } from '../src/buckDrive.js';
import { loadError } from '../src/resistance.js';
import { buckBranchIssue, runPreflight, type RunPreflightInput } from '../src/runPreflight.js';
import { defaultDevice, deviceRequest } from '../src/simulation.js';
import { createDemoCircuitDocument } from '../src/workbenchState.js';

function check(doc: SchematicDocument, options: Partial<RunPreflightInput> = {}) {
  const deviceKind = options.deviceKind ?? 'shortWindow';
  return runPreflight({
    doc, level: 'L1', local: false, deviceKind, hostAvailable: true, projectLoaded: true,
    deviceSpec: deviceRequest({ ...defaultDevice, kind: deviceKind }, 'preview', doc),
    trustGranted: true, dirty: false, driveProblem: driveError(doc), loadProblem: loadError(doc), reasons: [],
    ...options,
  });
}

describe('按运行目标预检', () => {
  it('本地信号无需宿主，工程模板和未加载的工程仍需满足运行条件', () => {
    const control = createEmptyDocument('control', 'test');
    expect(check(control, { local: true, hostAvailable: false, projectLoaded: false })).toBeUndefined();
    expect(check(control)).toContain('这是工程模板');
    expect(check(createEmptyDocument('circuit', 'test'))).toContain('当前模板不含实验');
    expect(check(createDemoCircuitDocument(), { hostAvailable: false })).toContain('桌面工作台');
  });

  it('L0 沿用分析入口，L1 和短窗保留作业及模板拦截', () => {
    const doc = createDemoCircuitDocument();
    const reasons = ['外部端口变化', '工程诊断'];
    expect(check(doc, { level: 'L0', reasons, analysisError: '分析条件不满足' })).toBe('分析条件不满足');
    expect(check(doc, { level: 'L0', reasons })).toBeUndefined();
    for (const level of ['L1', 'L2'] as const) {
      expect(check(doc, { level, reasons })).toBe('外部端口变化；工程诊断');
      expect(check(doc, { level, driveProblem: '驱动错误', loadProblem: '负载错误' })).toBe('驱动错误');
      expect(check(doc, { level, loadProblem: '负载错误' })).toBe('负载错误');
    }
  });

  it('独立 DPT 不依赖 Buck 回路，仍检查宿主、未保存修改、信任和请求', () => {
    const doc = createDemoCircuitDocument();
    doc.view!.openNets = [{ netId: 'out', pins: [], segments: [], removed: [] }];
    doc.components!.push({ id: 'C2', type: 'C', p: 'sw', n: '0' });
    const dpt = { level: 'L2', deviceKind: 'dpt', loadProblem: '负载错误' } as const;
    expect(check(doc, dpt)).toBeUndefined();
    expect(check(doc, { ...dpt, projectLoaded: false })).toContain('桌面工作台');
    expect(check(doc, { ...dpt, dirty: true, trustGranted: false })).toContain('先保存模型');
    expect(check(doc, { ...dpt, trustGranted: false })).toContain('授予原生信任');
    expect(check(doc, { ...dpt, deviceSpec: '器件参数无效' })).toBe('器件参数无效');
    for (const level of ['L0', 'L1', 'L2'] as const) {
      expect(check(doc, { level })).toContain('电气线已断开');
    }
  });

  it('输入串阻仅阻断短窗，非 Buck 模型不套用 Buck 支路限制', () => {
    const doc = createDemoCircuitDocument();
    doc.components!.find(c => c.id === 'Q1')!.p = 'series';
    doc.components!.push({ id: 'Rin', type: 'R', p: 'series', n: 'in', value: 2 });
    expect(check(doc)).toBeUndefined();
    expect(check(doc, { level: 'L2' })).toContain('L2 短窗不支持输入串联电阻');
    doc.experiment!.workload = { kind: 'instance-samples' };
    doc.components!.push({ id: 'C2', type: 'C', p: 'sw', n: '0' });
    expect(check(doc)).toBeUndefined();
  });
});

describe('Buck 支路与冻结输入的拓扑约束', () => {
  it.each([['Voltage', 'Vin'], ['Switch', 'Q1'], ['IGBT', 'Q1'], ['Diode', 'D1']])(
    '重复的 %s 同时定位两个冲突元件，开关和 IGBT 共用一个位置', (type, original) => {
      const doc = createDemoCircuitDocument();
      doc.components!.push({ type, id: 'extra' });
      expect(check(doc)).toContain(`${original} 和 extra`);
    },
  );

  it.each([
    ['C', 'sw', '0', '电容正端应接输出节点 out'],
    ['C', '0', 'out', '负端应接地'],
    ['L', 'in', 'out', '电感正端应接开关节点 sw'],
    ['L', 'sw', 'other', '负端应接输出节点 out'],
    ['R', 'sw', '0', '负载须跨接'],
    ['Current', 'out', '0', '不支持该类型'],
    ['MOSFET', 'in', 'sw', '不支持该类型'],
    ['Mosfet', 'in', 'sw', '不支持该类型'],
    ['Unlisted', 'in', 'sw', '不支持该类型'],
    ['MeasurementProbe', 'in', 'out', '不支持该类型'],
  ])('定位 %s 的额外支路 %s → %s，不修改原文档', (type, p, n, expected) => {
    const doc = createDemoCircuitDocument();
    doc.components!.unshift({ type, id: 'extra', p, n, value: 1 });
    const before = structuredClone(doc);
    expect(buckBranchIssue(doc)).toMatchObject({ componentId: 'extra', pointer: '/components/0' });
    for (const level of ['L1', 'L2'] as const) {
      expect(check(doc, { level })).toContain('extra');
      expect(check(doc, { level })).toContain(expected);
    }
    expect(doc).toEqual(before);
  });

  it('拒绝输入串阻分叉、二极管极性错误、断开输入以及无负载的功率回路', () => {
    const doc = createDemoCircuitDocument();
    const gate = doc.components!.find(c => c.id === 'Q1')!;
    gate.p = 'series';
    expect(check(doc)).toContain('无分支');
    doc.components!.push({ id: 'Rin1', type: 'R', p: 'series', n: 'in', value: 1 });
    expect(check(doc)).toBeUndefined();
    doc.components!.push({ id: 'Rin2', type: 'R', p: 'in', n: 'series', value: 2 });
    expect(check(doc)).toContain('无分支');
    doc.components!.pop();
    const diode = doc.components!.find(c => c.id === 'D1')!;
    diode.n = 'out';
    expect(check(doc)).toContain('D1');
    diode.n = 'sw';
    doc.components = doc.components!.filter(c => c.id !== 'load');
    expect(check(doc)).toContain('缺少对地输出负载');
  });

  it('只在依赖电压测点的 L1 运行前检查表笔，不把限制施加给 L0 或 DPT', () => {
    const doc = createDemoCircuitDocument();
    doc.view!.instruments = {
      components: [{ id: 'VM', type: 'MeasurementProbe' }, { id: 'S', type: 'Scope' }],
      connections: [{ from: { instanceId: 'VM', portId: 'out' }, to: { instanceId: 'S', portId: 'in1' } }],
    };
    expect(check(doc)).toContain('电压表 VM 的正端');
    expect(check(doc, { level: 'L0' })).toBeUndefined();
    expect(check(doc, { level: 'L2', deviceKind: 'dpt' })).toBeUndefined();
    doc.view!.instruments.connections = [
      { from: { instanceId: 'load', portId: 'p' }, to: { instanceId: 'VM', portId: 'p' } },
    ];
    expect(check(doc)).toContain('电压表 VM 的负端');
  });

  it('保留并联电感、同初值电容与反接负载，实际节点优先于编辑别名', () => {
    const doc = createDemoCircuitDocument();
    doc.components!.push(
      { id: 'L2', type: 'L', p: 'sw', n: 'out', value: 1e-4 },
      { id: 'C2', type: 'C', p: 'out', n: '0', value: 1e-4, initialVoltage: 0 },
      { id: 'R2', type: 'R', p: '0', n: 'out', value: 12 },
    );
    expect(check(doc)).toBeUndefined();
    const extra = doc.components!.find(c => c.id === 'C2')!;
    extra.initialVoltage = 1;
    expect(check(doc)).toContain('并联电容的初始电压须一致');
    extra.initialVoltage = 0;
    extra.p = 'out_split';
    doc.view!.splitNodes = { out_split: 'out' };
    expect(check(doc)).toContain('C2（out_split → 0）');
  });
});
