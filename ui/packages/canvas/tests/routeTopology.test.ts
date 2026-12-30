import { describe, expect, it } from 'vitest';
import { normalizeRouteGraph, topologyWirePaths, validTopology } from '../src/routeTopology.js';
import type { RouteEdge, RouteGraph, RouteNode } from '../src/routeGraph.js';
import type { Point } from '../src/types.js';
import { inspectConductors } from './routeTopologyOracle.js';

const p = (x: number, y = 0) => ({ x, y });
type Path = Omit<RouteEdge, 'from' | 'to'>;
const wire = (id: string, ...path: Point[]): Path => ({ id, wireId: id, path });

// 独立构造尚未分割的老图，不能让被测函数预先修好输入。
function raw(...paths: Path[]): RouteGraph {
  const nodes: RouteNode[] = [];
  const at = (point: Point) => {
    const id = `节点(${point.x},${point.y})`;
    if (!nodes.some(n => n.id === id)) nodes.push({ id, point: { ...point }, pins: [] });
    return id;
  };
  const edges = paths.map(w => ({ ...w, from: at(w.path[0]), to: at(w.path.at(-1)!) }));
  return { key: '测试网', signature: '几何', version: 1, pins: [], taps: {}, edges, nodes };
}

const degree = (g: RouteGraph, point: Point) => {
  const node = g.nodes.find(n => n.point.x === point.x && n.point.y === point.y);
  return node && g.edges.reduce((d, e) => d + Number(e.from === node.id) + Number(e.to === node.id), 0);
};
const length = (g: RouteGraph) => g.edges.reduce((total, e) => total + e.path.slice(1).reduce((sum, b, i) =>
  sum + Math.abs(b.x - e.path[i].x) + Math.abs(b.y - e.path[i].y), 0), 0);

describe('导体原子区间与有向归属', () => {
  it('W0 独立检查器指出重叠、漏接、误接和可避免短折中的具体线段', () => {
    const overlap = raw(wire('A', p(0), p(100)), wire('B', p(140), p(40)));
    expect(inspectConductors(overlap)).toContain('重复覆盖 A[0]、B[0]');
    const missed = raw(wire('干线', p(0), p(200)), wire('支路', p(100), p(100, 50)));
    expect(inspectConductors(missed)).toContain('接点未分割 干线[0]、节点(100,0)');
    const joined = raw(wire('左', p(-10), p(0)), wire('右', p(10), p(0)),
      wire('上', p(0, -10), p(0)), wire('下', p(0, 10), p(0)));
    expect(inspectConductors(joined, { crossings: [p(0)] })).toContain('跨线误接 左、右、上、下');
    const jog = raw(wire('折线', p(0), p(0, 2), p(2, 2), p(2, 100)));
    expect(inspectConductors(jog, { freeJog: true })).toEqual(['可避免短折 折线[1]']);
    const fixed = raw(wire('固定端', p(10.25), p(10.25, 20), p(10.375, 20), p(10.375, 40)));
    fixed.pins = fixed.nodes.map((n, i) => ({ id: n.id, point: n.point, side: i ? 'top' : 'bottom' }));
    fixed.nodes.forEach(n => n.pins.push(n.id));
    expect(inspectConductors(fixed, { freeJog: true })).toEqual([]);
  });

  it('G01 同网反向重合只保存一次，两个逻辑方向均可重放', () => {
    const input = raw(wire('甲', p(0), p(100)), wire('乙', p(140), p(40)));
    const before = structuredClone(input);
    const g = normalizeRouteGraph(input);
    expect(input).toEqual(before);
    expect(g.version).toBe(2);
    expect(g.edges).toHaveLength(3);
    expect(length(g)).toBe(140);
    expect(inspectConductors(g)).toEqual([]);
    expect(g.edges.find(e => e.wireIds?.length === 2)!.wireIds).toEqual(['乙', '甲']);
    expect(validTopology(g)).toBe(true);
    expect(topologyWirePaths(g).get('乙')).toEqual([p(140), p(100), p(40)]);
    expect(topologyWirePaths(g).get('甲')).toEqual([p(0), p(40), p(100)]);
    expect(normalizeRouteGraph(g)).toEqual(g);
    expect(normalizeRouteGraph({ ...input, edges: [...input.edges].reverse() })).toEqual(g);
    const stored = JSON.parse(JSON.stringify(g)) as RouteGraph;
    stored.edges.reverse();
    expect(topologyWirePaths(stored)).toEqual(topologyWirePaths(g));
    stored.edges[0].owners![0].order = 99;
    expect(validTopology(stored)).toBe(false);
  });

  it('G01 重复提供同一来源时只经过一次，真实往返保留两次有向记录', () => {
    for (const sign of [-1, 1]) {
      const a = wire('A', p(0), p(sign * 100)), b = wire('B', p(sign * 40), p(sign * 140));
      const duplicated = wire('A', p(0), p(sign * 70), p(sign * 100));
      const expected = normalizeRouteGraph(raw(a, b));
      const graph = normalizeRouteGraph(raw(b, a, duplicated, b));
      expect(graph).toEqual(expected);
      expect(validTopology(graph)).toBe(true);
      expect(length(graph)).toBe(140);
      expect(topologyWirePaths(graph)).toEqual(topologyWirePaths(expected));
      expect(normalizeRouteGraph({ ...graph, edges: [...graph.edges, ...graph.edges] })).toEqual(graph);
    }
    const backtrack = normalizeRouteGraph(raw(wire('往返', p(0), p(10), p(0))));
    expect(validTopology(backtrack)).toBe(true);
    expect(backtrack.edges).toHaveLength(1);
    expect(topologyWirePaths(backtrack).get('往返')).toEqual([p(0), p(10), p(0)]);
  });

  it('v2 损坏的轴、未知约束和来源字段不能静默通过校验', () => {
    const input = raw(wire('带手调', p(0), p(20)));
    input.nodes[0].manualAxis = 'x';
    input.nodes.push({ id: '交会', point: p(0), pins: [], manualAxis: 'y' });
    input.pins.push({ id: 'P', point: p(20), side: 'left' });
    input.nodes[1].pins.push('P');
    input.edges[0].manualAxes = [{ axis: 'y', value: 0 }];
    const graph = normalizeRouteGraph(input);
    expect(graph.nodes.some(n => n.manualAxis === 'both')).toBe(true);
    expect(validTopology(graph)).toBe(true);
    const mutations: ((g: RouteGraph) => void)[] = [
      g => Object.assign(g, { unknown: 1 }),
      g => Object.assign(g.nodes[0], { manualAxis: 'z' }),
      g => Object.assign(g.nodes[0], { locked: 'false' }),
      g => Object.assign(g.pins[0], { side: 'z' }),
      g => Object.assign(g.pins[0].point, { z: 1 }),
      g => Object.assign(g.edges[0], { locked: true }),
      g => Object.assign(g.edges[0].owners![0], { lock: true }),
      g => Object.assign(g.edges[0].manualAxes![0], { axis: 'z' }),
      g => Object.assign(g.edges[0].manualAxes![0], { value: 1 }),
      g => Object.assign(g.edges[0].manualAxes![0], { locked: true }),
      g => { g.edges[0].path.length++; },
      g => { g.edges[0].manualAxes!.length++; },
    ];
    for (const mutate of mutations) {
      const copy = structuredClone(graph);
      mutate(copy);
      expect(validTopology(copy), String(mutate)).toBe(false);
    }
  });

  it('G02 共线段末端的直角才是 T，另一端只是归属变化', () => {
    const input = raw(wire('母线', p(0), p(200)), wire('支路', p(100), p(150), p(150, 10)));
    const g = normalizeRouteGraph(input);
    expect(degree(g, p(100))).toBe(2);
    expect(degree(g, p(150))).toBe(3);
    expect(length(g)).toBe(210);
    expect(inspectConductors(g)).toEqual([]);
    expect(validTopology(g)).toBe(true);
    expect(topologyWirePaths(g).get('支路')).toEqual([p(100), p(150), p(150, 10)]);
    const bad = structuredClone(g);
    const shared = bad.edges.find(e => e.wireIds!.length === 2)!;
    const other = shared.owners!.pop()!;
    shared.wireIds!.pop();
    bad.edges.push({ ...shared, id: '额外重合', wireId: other.wireId, wireIds: [other.wireId!], owners: [other] });
    expect(validTopology(bad)).toBe(false);
  });

  it('G02 既有直线被端点触及必须分割，两个内部采样点交叉时不接合', () => {
    const input = raw(wire('母线', p(0), p(200)), wire('支路', p(100), p(100, 50)));
    const g = normalizeRouteGraph(input);
    expect(degree(g, p(100))).toBe(3);
    expect(validTopology(g)).toBe(true);
    const uncut: RouteGraph = { ...input, version: 2, edges: input.edges.map(e => ({ ...e, wireIds: [e.wireId!],
      owners: [{ id: e.id, wireId: e.wireId, order: 0, reverse: false }] })) };
    expect(validTopology(uncut)).toBe(false);
    const cross = normalizeRouteGraph(raw(wire('水平', p(0), p(100), p(200)),
      wire('竖直', p(100, -50), p(100), p(100, 50))));
    expect(degree(cross, p(100))).toBeUndefined();
    expect(cross.edges).toHaveLength(2);
    expect(validTopology(cross)).toBe(true);
  });

  it('规范化保留固定端口的必要小错位和锁定抽头，不替代局部整形', () => {
    const points = [p(10.25), p(10.25, 20), p(10.375, 20), p(10.375, 40)];
    const input = raw({ ...wire('小数端口', ...points), manual: true, manualAxes: [{ axis: 'x', value: 10.25 }] });
    input.pins = input.nodes.map(n => ({ id: n.id, point: { ...n.point } }));
    input.nodes.forEach(n => n.pins.push(n.id));
    input.nodes.push({ id: '锁定', point: p(10.25, 15), pins: [], locked: true, manualAxis: 'x' });
    input.taps['小数端口'] = '锁定';
    const g = normalizeRouteGraph(input);
    expect(length(g)).toBe(40.125);
    expect(g.edges).toHaveLength(2);
    expect(g.nodes.find(n => n.id === g.taps['小数端口'])).toMatchObject({ locked: true, manualAxis: 'x' });
    expect(topologyWirePaths(g).get('小数端口')).toEqual([points[0], p(10.25, 15), ...points.slice(1)]);
    expect(validTopology(g)).toBe(true);
    expect(normalizeRouteGraph(g)).toEqual(g);
  });

  it('两个间距小于旧容差的小数坐标仍有独立身份', () => {
    const x = 0.49e-6, y = 0.51e-6;
    const g = normalizeRouteGraph(raw(wire('甲', p(x), p(x, 1)), wire('乙', p(y), p(y, 1))));
    expect(g.nodes).toHaveLength(4);
    expect(g.edges).toHaveLength(2);
    expect(validTopology(g)).toBe(true);
    expect(normalizeRouteGraph(g)).toEqual(g);
  });

  it('G03 切除外围后，跨线形成两组，显式四通仍为一组，直通采样不改变结果', () => {
    function groups(graph: RouteGraph) {
      const labels = new Map(graph.nodes.map(n => [n.id, n.id]));
      for (const { from, to } of graph.edges) {
        const old = labels.get(to)!;
        for (const [id, label] of labels) if (label === old) labels.set(id, labels.get(from)!);
      }
      return new Set(labels.values()).size;
    }
    for (const sample of [true, false]) for (const linked of [true, false]) {
      const center = sample ? [p(0)] : [];
      const input = raw(wire('AB', p(-40), ...center, p(40)),
        wire('CD', p(0, -40), ...center, p(0, 40)), wire('AC', p(-40), p(-40, -40), p(0, -40)));
      if (linked) input.nodes.push({ id: '四通', point: p(0), pins: [] });
      const before = normalizeRouteGraph(input);
      expect(groups(before)).toBe(1);
      const removed = { ...before, edges: before.edges.filter(e => e.wireId !== 'AC') };
      const after = normalizeRouteGraph(removed);
      expect(validTopology(after)).toBe(true);
      expect(groups(after)).toBe(linked ? 1 : 2);
      expect(groups(normalizeRouteGraph(JSON.parse(JSON.stringify(after))))).toBe(linked ? 1 : 2);
      expect(groups(before)).toBe(1);
    }
  });

  it('G04 保留真实环和穿越，重段不增加伪环，显式抽头可将十字变为接点', () => {
    const input = raw(wire('环', p(0), p(80), p(80, 60), p(0, 60), p(0)),
      wire('重段', p(10), p(70)), wire('支线', p(40, 60), p(40, -20)));
    const g = normalizeRouteGraph(input);
    expect(length(g)).toBe(360);
    expect(inspectConductors(g, { crossings: [p(40)] })).toEqual([]);
    expect(g.edges.length - g.nodes.length + 1).toBe(1);
    expect(degree(g, p(40))).toBeUndefined();
    expect(degree(g, p(40, 60))).toBe(3);
    expect(validTopology(g)).toBe(true);
    expect(normalizeRouteGraph(g)).toEqual(g);
    input.nodes.push({ id: '接点', point: p(40), pins: [] });
    input.taps['抽头'] = '接点';
    const tapped = normalizeRouteGraph(input);
    expect(degree(tapped, p(40))).toBe(4);
    expect(validTopology(tapped)).toBe(true);
  });

  it('多次局部分割后反向经过共享段的次序仍可恢复，手调轴仅保留到匹配分段', () => {
    const a = { ...wire('A', p(0), p(60), p(60, 60)), manual: true, manualAxes: [{ axis: 'x' as const, value: 60 }] };
    const b = wire('B', ...[...a.path].reverse());
    const combined = normalizeRouteGraph(raw(a, b));
    expect(combined.edges).toHaveLength(1);
    const expanded = normalizeRouteGraph({ ...combined, nodes: [...combined.nodes,
      { id: '抽头一', point: p(30), pins: [], locked: true }, { id: '抽头二', point: p(60, 20), pins: [], locked: true }] });
    expect(expanded.edges).toHaveLength(3);
    expect(expanded.edges.filter(e => e.manualAxes)).toHaveLength(2);
    expect(topologyWirePaths(expanded).get('B')).toEqual([p(60, 60), p(60, 20), p(60), p(30), p(0)]);
    expect(validTopology(expanded)).toBe(true);
    expect(normalizeRouteGraph(expanded)).toEqual(expanded);
  });

  it('同点收缩保留引脚、锁定与测量引用，零长区间不产生边', () => {
    const input = raw(wire('主线', p(0), p(0), p(10)));
    input.pins = [{ id: 'P', point: p(0) }];
    input.nodes.push({ id: '引脚', point: p(0), pins: ['P'] });
    input.nodes[0].locked = true;
    input.taps['表'] = input.nodes[0].id;
    const g = normalizeRouteGraph(input);
    expect(g.edges[0].from).toBe('引脚');
    expect(g.taps['表']).toBe('引脚');
    expect(g.nodes.find(n => n.id === '引脚')?.locked).toBe(true);
    expect(validTopology(g)).toBe(true);
  });

  it('反向、平移、交换横纵轴后，逐个开区间核对所有来源与唯一覆盖', () => {
    for (const vertical of [false, true]) for (const direction of [1, -1]) {
      const pos = (x: number) => vertical ? p(-30.125, x + 1.25) : p(x + 1.25, -30.125);
      const intervals = Array.from({ length: 37 }, (_, i) => {
        const a = (i * 7) % 29;
        return { id: String(i), a, b: a + i % 11 + 1 };
      });
      const input = raw(...intervals.map(({ id, a, b }) => direction > 0 ?
        wire(id, pos(a), pos(b)) : wire(id, pos(b), pos(a))));
      const g = normalizeRouteGraph(input);
      const axis = vertical ? 'y' : 'x';
      for (let j = 0.5; j < 41; j++) {
        const ids = intervals.filter(({ a, b }) => a < j && j < b).map(i => i.id).sort();
        const covering = g.edges.filter(e => (e.path[0][axis] - pos(j)[axis]) * (e.path[1][axis] - pos(j)[axis]) < 0);
        expect(covering.map(e => e.wireIds)).toEqual(ids.length ? [ids] : []);
      }
      expect(validTopology(g)).toBe(true);
      expect(normalizeRouteGraph(g)).toEqual(g);
      const logical = topologyWirePaths(g);
      for (const e of input.edges) {
        const path = logical.get(e.id)!;
        expect([path[0], path.at(-1)]).toEqual(e.path);
      }
    }
  });
});
