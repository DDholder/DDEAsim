import { describe, expect, it } from 'vitest';
import type { SchematicDocument } from '@ddea/canvas';
import { attachCircuit, makeCircuitTemplate } from '../src/components/CircuitHierarchy.js';

const base: SchematicDocument = {
  kind: 'circuit', schemaVersion: '1.0', interfaceVersion: '1.0', projectId: 'demo', ports: [],
  components: [{ id: 'R', type: 'R', p: 'src', n: 'tap', value: 1000 },
    { id: 'C', type: 'C', p: 'tap', n: '0', value: 1e-6 }],
  experiment: { workload: { kind: 'circuit-l1' } },
};
const config = { instanceId: 'first', projectId: 'filter', file: 'sub/filter.ddec', bindings: 'line=src, ref=0', parameters: 'ohms=1000' };

describe('子电路模板与实例隔离', () => {
  it('只在副本中把显式选择的单支路悬空端子变为边界节点', () => {
    const branch = { ...base, components: [{ id: 'R', type: 'R', n: '0', value: 33 }] };
    expect(() => makeCircuitTemplate(branch, 'r', 'ref=0', '')).toThrow('R.p');
    const template = makeCircuitTemplate(branch, 'r', 'line=R.p,ref=0', '');
    expect(template.components?.[0].p).toBe('R.p');
    expect(template.netBindings).toContainEqual({ instanceId: 'self', portId: 'line', node: 'R.p' });
    expect(branch.components[0]).not.toHaveProperty('p');
  });
  it('导出显式边界和参数并保留原始电路', () => {
    const template = makeCircuitTemplate(base, 'filter', config.bindings, 'ohms=R');
    expect(template.components?.[0]).toEqual({ id: 'R', type: 'R', p: 'src', n: 'tap', parameter: 'ohms' });
    expect(template.experiment).toBeUndefined();
    expect(template.ports.map(p => p.portId)).toEqual(['line', 'ref']);
    expect(template.parameters?.[0]).toMatchObject({ parameterId: 'ohms', default: 1000, unit: 'ohm' });
    expect(base.components?.[0].value).toBe(1000);
  });
  it('同一模板使用独立的参数和端口绑定，修改其中一个实例时保留另一个', () => {
    const doc = attachCircuit(attachCircuit(base, config), { ...config, instanceId: 'other', parameters: 'ohms=2000' });
    const edited = attachCircuit(doc, { ...config, bindings: 'line=tap, ref=0' }, config.instanceId);
    expect(edited.instances?.map(i => i.overrides?.ohms)).toEqual([1000, 2000]);
    expect(edited.netBindings).toContainEqual({ instanceId: 'first', portId: 'line', node: 'tap' });
    expect(edited.netBindings).toContainEqual({ instanceId: 'other', portId: 'line', node: 'src' });
    expect(base.instances).toBeUndefined();
  });
  it('拒绝越界、缺失和重复绑定', () => {
    for (const invalid of [{ file: '../escape.ddec' }, { bindings: 'x=bad' }, { parameters: 'ohms=NaN' },
      { bindings: 'p=src,p=tap' }]) expect(() => attachCircuit(base, { ...config, ...invalid })).toThrow();
    expect(() => makeCircuitTemplate(base, 'filter', 'line=src', 'a=R,b=R')).toThrow();
    expect(() => attachCircuit(attachCircuit(base, config), config)).toThrow();
  });
});
