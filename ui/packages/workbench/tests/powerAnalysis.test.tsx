import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { normalizeDatasetPayload } from '../src/bridge.js';
import { PowerReport } from '../src/components/PowerReport.js';
import { powerReport } from '../src/powerAnalysis.js';

function pair(role: string, part: string, power: number, energy: number, time = 2, shared = false) {
  return ['P', 'E'].map(prefix => {
    const lastSample = { time, side: 'right', value: prefix === 'P' ? power : energy };
    return {
      id: prefix + JSON.stringify([role, part]), unit: prefix === 'P' ? 'W' : 'J',
      quantity: prefix === 'P' ? 'power' : 'energy', kind: 'analog',
      ...(shared ? { lastSample, rawSampleCount: 502 }
        : { samples: [{ time: 0, side: 'right', value: 0 }, lastSample] }),
    };
  });
}

describe('电路功率与损耗统计', () => {
  it.each([false, true])('按积分能量和净输入计算，末帧瞬时功率独立显示，使用共享缓冲 %s', shared => {
    const { signals } = normalizeDatasetPayload({ signals: [
      ...pair('input', 'V1', 40, 22, 2, shared),
      ...pair('input', 'V2', -1, -2, 2, shared),
      ...pair('loss', 'V1', 0.5, 1, 2, shared),
      ...pair('loss', 'L"1,2', 1.5, 3, 2, shared),
      ...pair('load', 'R1', 8, 16, 2, shared),
    ] });
    expect(signals.every(s => s.visible === false)).toBe(true);
    expect(signals[0].samples).toHaveLength(shared ? 0 : 2);
    const report = powerReport(signals);
    expect(report).toMatchObject({ totals: { input: 20, loss: 4, load: 16 }, duration: 2, efficiency: 80 });
    expect(report?.rows?.[0]).toMatchObject({ role: 'input', component: 'V1', average: 11, power: 40 });
    expect(report?.rows?.[3]).toMatchObject({ role: 'loss', component: 'L"1,2', energy: 3 });
    const html = renderToStaticMarkup(<PowerReport signals={signals} incomplete={false} />);
    expect(html).toContain('data-testid="power-efficiency"');
    expect(html).toContain('整机效率 80.00%');
    expect(html).toContain('平均损耗 2.000 W');
    expect(html).toContain('data-power-role="loss"');
    expect(html).toContain('data-testid="power-trace"');
    expect(html).not.toContain('<button');
    expect(renderToStaticMarkup(<PowerReport signals={signals} incomplete />)).not.toContain('80.00%');
  });

  it('储能释放时效率可以超过 100%，无负载、零时长或非正净输入不可用', () => {
    const report = (load: boolean, energy: number, time = 2) => powerReport(normalizeDatasetPayload({
      signals: [...pair('input', 'V', 1, energy, time), ...(load ? pair('load', 'R', 2, 5, time) : [])],
    }).signals);
    expect(report(true, 4)?.efficiency).toBe(125);
    expect(report(false, 4)?.reason).toContain('负载');
    expect(report(true, 1, 0)?.reason).toContain('时长');
    expect(report(true, 0)?.reason).toContain('净输入');
    expect(report(true, -1)?.efficiency).toBeUndefined();
  });

  it('残缺、错位的通道不参与汇总，普通功率波形和无效标识不触发统计', () => {
    const paired = pair('loss', 'L1', 1, 1);
    const parse = (signals: unknown[]) => powerReport(normalizeDatasetPayload({ signals }).signals);
    expect(parse([paired[0]])?.issue).toBeTruthy();
    expect(parse([...paired, ...pair('load', 'R', 2, 2, 3)])?.issue).toBeTruthy();
    expect(parse([{ ...paired[0], id: 'P[' }, { ...paired[0], id: 'P' }, ...pair('other', 'Z', 0, 0)])).toBeUndefined();
  });
});
