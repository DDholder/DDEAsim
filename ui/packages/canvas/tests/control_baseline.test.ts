import { writeFileSync } from 'node:fs';
import { expect, it } from 'vitest';
import { compileControlSubgraphToTuningRequest, type SchematicDocument } from '../src/index.js';
import fixture from '../../../../tests/control/unified/tuning-selection.json';

// UC01-D 只锁定旧版选择器，正式整定必须另测歧义拒绝与回路追踪。
it('冻结旧版整定按数组顺序选对象、缺少对象时使用示例的行为', () => {
  const doc = fixture as SchematicDocument;
  const components = fixture.components;
  const cases = [
    { name: '顺序', nodes: components, ids: ['piA', 'piB', 'plantA', 'plantB'] },
    { name: '逆序', nodes: [...components].reverse(), ids: ['piA', 'piB', 'plantA', 'plantB'] },
    { name: '仅控制器', nodes: components, ids: ['piB'] },
  ];
  const observed = cases.map(({ name, nodes, ids }) => {
    const result = compileControlSubgraphToTuningRequest({ ...doc, components: nodes }, ids);
    const { controller, firstOrder } = result.request ?? {};
    const ctrl = nodes.find(c => c.type === 'PI' && c.kp === controller?.kp && c.ki === controller?.ki);
    const plant = nodes.find(c => c.type === 'TransferFn' &&
      c.num?.[0] === firstOrder?.gain && c.den?.[0] === firstOrder?.tau);
    return {
      name, ids, order: nodes.map(c => c.id), result,
      controllerId: ctrl?.id,
      plantId: plant?.id ?? 'V07',
      expectedUnified: name === '仅控制器' ? '缺少对象' : '存在多个候选',
    };
  });
  const output = process.env.DDEA_U0_TUNING_RESULT;
  if (output) writeFileSync(output, JSON.stringify(observed, null, 2), { flag: 'wx' });
  expect(observed.map(c => [c.controllerId, c.plantId])).toEqual([
    ['piA', 'plantA'], ['piB', 'plantB'], ['piB', 'V07'],
  ]);
  for (const entry of observed) {
    expect(entry.result.diagnostics).toEqual([]);
    expect(entry.result.request?.plantKind).toBe('first_order');
  }
  expect(observed[2].result.request?.firstOrder).toEqual({ gain: 1, tau: 0.001 });
});
