import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
  decodeEditorGraph, diffEditorGraphs, encodeEditorGraph, planElectricalEdit,
  type EditorGraph, type ElectricalEdit,
} from '../src/editorGraph.js';
import { validateCircuitDomain } from '../src/circuitValidation.js';
import { computeModelDigest, createDefaultView } from '../src/model.js';
import type { SchematicDocument } from '../src/types.js';
import { wireGraph } from '../src/wireSegments.js';

function fixture(file = 'buck_coupled.ddec'): SchematicDocument {
  return JSON.parse(readFileSync(
    new URL('../../../../tests/app/fixtures/a3/v06_buck_coupled/' + file, import.meta.url), 'utf8'));
}

const pin = (instanceId: string, portId = 'p') => ({ instanceId, portId });
const connect = (a: string, b: string): ElectricalEdit => ({ kind: 'connect', from: pin(a), to: pin(b) });
const apply = (g: EditorGraph, edit: ElectricalEdit) => {
  const next = planElectricalEdit(g, edit);
  if (!next.ok) throw new Error(next.error);
  return next.graph;
};
const groups = (g: EditorGraph) =>
  g.nets.map(n => n.terminals.map(t => t.ownerId + '.' + t.portId).sort().join(',')).sort();
const compareLegacy = (g: EditorGraph) => {
  const legacy = validateCircuitDomain(g.document);
  expect(groups(g)).toEqual(legacy.nets.map(n => n.terminals.map(t => t.componentId + '.' + t.pinId).sort().join(',')).sort());
};
const blank = (): SchematicDocument => ({
  schemaVersion: '1.0', interfaceVersion: '1.0', projectId: 'demo', kind: 'circuit', ports: [],
  components: ['A', 'B', 'C', 'D'].map(id => ({ id, type: 'R' })),
});

describe('编辑图读取与旧工程保真', () => {
  it.each(['buck_control_entry.ddea', 'buck_circuit_entry.ddec', 'buck_coupled.ddec', 'buck_pi.ddea'])(
    '两次读取并导出 %s，不补原件中不存在的字段，不共享可写引用', file => {
      const doc = fixture(file);
      doc.extra = { slots: [7, 3] };
      const snapshot = structuredClone(doc);
      const original = decodeEditorGraph(doc);
      const copy = encodeEditorGraph(original);
      const twice = decodeEditorGraph(copy);
      expect(encodeEditorGraph(twice)).toStrictEqual(snapshot);
      expect(diffEditorGraphs(original, twice)).toEqual([]);
      expect(computeModelDigest(copy)).toBe(computeModelDigest(doc));
      (copy.extra as { slots: number[] }).slots.pop();
      expect(doc).toStrictEqual(snapshot);
      expect(encodeEditorGraph(original)).toStrictEqual(snapshot);
    });

  it('原生网络与原有校验器一致，保留 PI 端口的归属与方向', () => {
    const g = decodeEditorGraph(fixture());
    expect(g.diagnostics).toEqual([]);
    expect(groups(g)).toEqual(['C1.n,D1.p,Vin.n,load.n', 'C1.p,L1.n,load.p', 'D1.n,L1.p,Q1.n', 'Q1.p,Vin.p']);
    expect(g.nets.filter(n => n.isGround).map(n => n.nodeNames)).toEqual([['0']]);
    expect(g.signals.map(s => [s.from.ownerKind, s.from.portId, s.to.ownerKind])).toEqual([
      ['projectPort', 'vout', 'instance'], ['instance', 'duty', 'projectPort'],
    ]);
    compareLegacy(g);
    const moved = decodeEditorGraph({ ...g.document, view: createDefaultView() });
    expect(diffEditorGraphs(g, moved)).toEqual(['/view']);
  });

  it('路径、归属种类和带分隔符的端口分别编码，拒绝歧义的旧端子引用', () => {
    const doc = blank();
    doc.instances = [{ instanceId: 'A', targetProjectId: 'child', relativePath: 'child.ddec', interfaceVersion: '1.0',
      ports: [{ portId: 'p', name: '端口', direction: 'inout', kind: 'physical', dtype: 'double', width: 1, unit: 'V', clockId: 'continuous' }] }];
    doc.connections = [{ from: pin('A'), to: pin('B') }];
    const g = decodeEditorGraph(doc, ['parent.1']);
    expect(g.diagnostics[0].pointer).toBe('/connections/0/from');
    expect(g.edges).toHaveLength(0);
    doc.connections[0].from = { instanceId: 'self', componentId: 'A', portId: 'p' };
    const unambiguous = decodeEditorGraph(doc, ['parent', '1']);
    expect(unambiguous.edges[0].from.ownerKind).toBe('component');
    expect(unambiguous.edges[0].from.key).not.toBe(g.terminals[0].key);
  });

  it('无标识连线的会话键不依赖下标，逆向点击相同，旧字段不受影响', () => {
    const a = { from: pin('A'), to: pin('B') }, b = { from: pin('C'), to: pin('D'), netName: 'out' };
    const g = decodeEditorGraph({ ...blank(), connections: [a, b] });
    const removed = apply(g, { kind: 'disconnect', edgeId: g.edges[0].id });
    expect(removed.edges[0].id).toBe(g.edges[1].id);
    expect(removed.document.connections).toEqual([b]);
    expect(g.document.connections).toEqual([a, b]);
    compareLegacy(removed);
  });

  it('显式地端维持参考语义，物理端与普通信号混接时不创建伪连线', () => {
    const doc = fixture();
    doc.components!.push({ id: 'G', type: 'Ground', gnd: 'earth' });
    doc.connections!.push({ from: pin('load'), to: pin('ctrl_pi', 'vout') });
    const g = decodeEditorGraph(doc);
    expect(g.nets.find(n => n.nodeNames.includes('earth'))?.isGround).toBe(true);
    expect(g.diagnostics[0].code).toBe('connection.kind');
    expect(g.signals).toHaveLength(2);
    expect(g.edges).toHaveLength(0);
  });
});

describe('电气编辑候选事务', () => {
  it('正反接等价，重复接线无副作用，分支删除后母线仍在', () => {
    const before = decodeEditorGraph(blank());
    const one = apply(before, connect('A', 'B'));
    expect(apply(before, connect('B', 'A'))).toEqual(one);
    expect(apply(one, connect('B', 'A'))).toBe(one);
    const branch = apply(one, { kind: 'branch', edgeId: one.edges[0].id, to: pin('C'), tap: { x: 4, y: 6 } });
    expect(groups(branch)).toContain('A.p,B.p,C.p');
    expect(branch.document.view!.wires[branch.edges[1].id].tap).toEqual({ x: 4, y: 6 });
    const after = apply(branch, { kind: 'disconnect', edgeId: branch.edges[1].id });
    expect(groups(after)).toEqual(groups(one));
    expect(before.document).toEqual(blank());
    compareLegacy(branch);
  });

  it('旁路未删时不拆网，物理端拒绝信号、未知端点及隐式合网', () => {
    const g = [connect('A', 'B'), connect('B', 'C'), connect('A', 'C')].reduce(apply, decodeEditorGraph(blank()));
    expect(groups(apply(g, { kind: 'disconnect', edgeId: g.edges[1].id }))).toEqual(groups(g));
    const v = decodeEditorGraph(fixture());
    expect(planElectricalEdit(v, connect('Vin', 'load')).ok).toBe(false);
    expect(planElectricalEdit(v, connect('Vin', 'unknown')).ok).toBe(false);
    expect(planElectricalEdit(v, { kind: 'connect', from: pin('Vin'), to: pin('self', 'duty') }).ok).toBe(false);
    expect(v.document).toStrictEqual(fixture());
  });

  it('探针只观察两侧，接入两个端子后功率网络不短接', () => {
    const doc = fixture();
    doc.components!.push({ id: 'M', type: 'MeasurementProbe' });
    const p = apply(decodeEditorGraph(doc), connect('M', 'load'));
    const m = apply(p, { kind: 'connect', from: pin('M', 'n'), to: pin('C1', 'n') });
    expect(groups(m)).toContain('C1.p,L1.n,M.p,load.p');
    expect(groups(m)).toContain('C1.n,D1.p,M.n,Vin.n,load.n');
    expect(m.nets).toHaveLength(4);
    compareLegacy(m);
  });

  const a = { x: 0, y: 0 }, b = { x: 80, y: 0 };
  const segment = wireGraph('in', [{ key: 'term:Vin.p', point: a }, { key: 'term:Q1.p', point: b }],
    [{ path: [a, b] }], []);
  const key = segment.segments[0].key;
  const cut: ElectricalEdit = { kind: 'cut', graph: segment, key };

  it('先断后接正确还原，剪断后插入电阻不能通过旧节点旁路', () => {
    const doc = fixture();
    doc.components!.push({ id: 'Rin', type: 'R', value: 1 });
    const g = decodeEditorGraph(doc);
    const gap = apply(g, cut);
    expect(gap.nets).toHaveLength(g.nets.length + 1);
    expect(gap.openNets[0].removed).toEqual([key]);
    expect(computeModelDigest(gap.document)).toBe(computeModelDigest(g.document));
    expect(diffEditorGraphs(g, gap)).toContain('断口');
    compareLegacy(gap);
    const reopened = decodeEditorGraph(encodeEditorGraph(gap));
    expect(groups(apply(reopened, { kind: 'reconnect', key, netId: 'in' }))).toEqual(groups(g));
    const half = apply(gap, connect('Rin', 'Vin'));
    const complete = apply(half, { kind: 'connect', from: pin('Rin', 'n'), to: pin('Q1') });
    expect(groups(complete)).toContain('Rin.p,Vin.p');
    expect(groups(complete)).toContain('Q1.p,Rin.n');
    expect(complete.openNets).toHaveLength(0);
    compareLegacy(complete);
  });

  it('拒绝已过期的线段或残缺断口，不静默删除未知字段', () => {
    const doc = fixture();
    doc.view = { ...createDefaultView(), openNets: [{ ...segment, removed: ['unknown'] }] };
    const g = decodeEditorGraph(doc);
    expect(g.diagnostics[0].pointer).toBe('/view/openNets/0');
    expect(planElectricalEdit(g, cut).ok).toBe(false);
    expect(encodeEditorGraph(g)).toStrictEqual(doc);
    expect(planElectricalEdit(decodeEditorGraph(blank()), cut).ok).toBe(false);
  });
});
