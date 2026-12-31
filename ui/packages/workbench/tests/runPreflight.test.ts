import { createEmptyDocument, type SchematicDocument } from '@ddea/canvas';
import { describe, expect, it } from 'vitest';
import { driveError } from '../src/controllerWiring.js';
import { resolveCircuitDocument } from '../src/measurements.js';
import { loadError } from '../src/resistance.js';
import { runPreflight, type RunPreflightInput } from '../src/runPreflight.js';
import { defaultDevice, deviceRequest } from '../src/simulation.js';
import { createDemoCircuitDocument } from './exampleDocuments.js';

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
  it('V2 联合短窗仍需保存、授权和有效的原始记录选择，不接受旧时钟换算', () => {
    const doc = createEmptyDocument('circuit', 'test');
    doc.experiment = { wiringVersion: 2, workload: { kind: 'circuit-l1' } };
    const level = 'L2' as const;
    expect(check(doc, { level, dirty: true })).toContain('先保存模型');
    expect(check(doc, { level, trustGranted: false })).toContain('授予原生信任');
    expect(check(doc, { level, deviceSpec: deviceRequest(defaultDevice, 'old') })).toContain('提交区间');
    expect(check(doc, { level, reasons: ['作业冲突'] })).toBe('作业冲突');
  });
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

  it.each([
    ['C', 'sw', '0'], ['C', '0', 'out'], ['L', 'in', 'out'], ['L', 'sw', 'other'],
    ['R', 'sw', '0'], ['Current', 'out', '0'], ['Voltage', 'other', '0'],
    ['MOSFET', 'in', 'sw'], ['IGBT', 'other', 'sw'], ['Diode', 'in', 'sw'],
  ])('新增 %s 支路 %s → %s 后交由通用拓扑编译检查，预检不猜测标准功率级', (type, p, n) => {
    const doc = resolveCircuitDocument(createDemoCircuitDocument());
    doc.components!.unshift({ type, id: 'extra', p, n, value: 1 });
    const before = structuredClone(doc);
    expect(check(doc)).toBeUndefined();
    expect(doc).toEqual(before);
  });

  it('新增支路超过旧模板的数量限制时仍按通用电路校验', () => {
    const doc = resolveCircuitDocument(createDemoCircuitDocument());
    for (let i = 0; i < 65; i++) doc.components!.push({ id: 'R' + i, type: 'R', p: 'in', n: 'out', value: 20 });
    expect(check(doc)).toBeUndefined();
    delete doc.components!.at(-1)!.n;
    expect(check(doc)).toContain('R64');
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
    const doc = resolveCircuitDocument(createDemoCircuitDocument());
    doc.components!.push(
      { id: 'L2', type: 'L', p: 'sw', n: 'out', value: 1e-4 },
      { id: 'C2', type: 'C', p: 'out', n: '0', value: 1e-4, initialVoltage: 0 },
      { id: 'R2', type: 'R', p: '0', n: 'out', value: 12 },
    );
    expect(check(doc)).toBeUndefined();
    const extra = doc.components!.find(c => c.id === 'C2')!;
    extra.initialVoltage = 1;
    expect(check(doc)).toBeUndefined();
    extra.initialVoltage = 0;
    extra.p = 'out_split';
    doc.view!.splitNodes = { out_split: 'out' };
    expect(check(doc)).toBeUndefined();
  });
});
