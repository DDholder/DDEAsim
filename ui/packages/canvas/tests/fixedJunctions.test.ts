import { describe, expect, it } from 'vitest';
import { buildRouteGraph, dragRouteGraph, readRouteGraph, routeGraphWirePaths } from '../src/routeGraph.js';
import { routeClear } from '../src/routeGeometry.js';
import { validTopology } from '../src/routeTopology.js';
import type { Point, PortSide, Rect } from '../src/types.js';

const p = (x: number, y: number) => ({ x, y });
const sides: PortSide[] = ['top', 'bottom', 'left', 'right'];

describe('固定接点与手调走线', () => {
  it('两端朝向的所有组合都允许直连、平移、缩回，反向和竖线结果一致', () => {
    for (const vertical of [false, true]) for (const reverse of [false, true]) {
      const at = (x: number, y: number) => vertical ? p(y, x) : p(x, y);
      const a = at(0, 0), b = at(100, 0);
      for (const startSide of sides) for (const endSide of sides) {
        const pins = [{ id: 'A', point: a, side: startSide }, { id: 'B', point: b, side: endSide }];
        const path = reverse ? [b, a] : [a, b];
        const before = buildRouteGraph('两端', 'AB', pins, [{ id: '线', path }]);
        for (const value of [-0.125, 0.125, 35]) {
          const moved = dragRouteGraph(before, '线', { kind: 'segment', index: 0, target: at(50, value) },
            { gridSize: 0.125, alignTolerance: 0 })!.graph;
          const expected = [a, at(0, value), at(100, value), b];
          expect(moved.edges[0].path).toEqual(reverse ? expected.reverse() : expected);
          expect(moved.pins).toEqual(pins);
          const back = dragRouteGraph(moved, '线', { kind: 'segment', index: 1, target: at(50, 0) })!.graph;
          expect(back.edges[0].path).toEqual(path);
          expect(validTopology(back)).toBe(true);
        }
      }
    }
  });

  it('引脚朝向变化只更新布线偏好，身份或坐标变化仍拒绝复用旧图', () => {
    const path = [p(0, 0), p(0, 15), p(100, 15), p(100, 0)];
    const graph = buildRouteGraph('网', 'AB', [{ id: 'A', point: path[0], side: 'bottom' },
      { id: 'B', point: path[3], side: 'bottom' }], [{ id: '线', wireId: '线', path, manual: true }]);
    const saved = JSON.stringify(graph);
    const pins = graph.pins.map(pin => ({ ...pin, side: 'right' as const }));
    const next = readRouteGraph(graph, 'AB', pins)!;
    expect(next.edges).toEqual(graph.edges);
    expect(next.pins).toEqual(pins);
    expect(JSON.stringify(graph)).toBe(saved);
    expect(readRouteGraph(graph, 'AB', [{ ...pins[0], id: 'C' }, pins[1]])).toBeUndefined();
    expect(readRouteGraph(graph, 'AB', [{ ...pins[0], point: p(0.125, 0) }, pins[1]])).toBeUndefined();
  });

  it('同一根线反复经过两个引脚、绕开实体再拉回，自动折弯不会累积', () => {
    const a = p(0, 119), b = p(300, 100), c = p(300, 0);
    const boxes: Rect[] = [{ x: -40, y: 119, width: 80, height: 70 }, { x: 260, y: 100, width: 80, height: 68 }];
    const pins = [a, b, c].map((point, i) => ({ id: String(i), point, side: 'top' as const }));
    let graph = buildRouteGraph('网', 'ABC', pins, [
      { id: '横线', wireId: '横线', path: [a, p(0, 100), b] },
      { id: '竖线', wireId: '竖线', path: [b, c] },
    ]);
    for (const y of [80, 140, 100, 140, 80, 110, 100, 80]) {
      const contains = (path: Point[]) => path.findIndex((q, i) => q.x < 150 && path[i + 1]?.x > 150);
      const edge = graph.edges.find(e => contains(e.path) >= 0)!;
      const plan = dragRouteGraph(graph, edge.id, { kind: 'segment', index: contains(edge.path),
        target: p(150, y) }, { alignTolerance: 0 }, boxes)!;
      graph = readRouteGraph(JSON.parse(JSON.stringify(plan.graph)), 'ABC', pins)!;
      const paths = routeGraphWirePaths(graph);
      const horizontal = paths.get('横线')!, vertical = paths.get('竖线')!;
      expect(horizontal[0]).toEqual(a);
      expect(horizontal.at(-1)).toEqual(b);
      expect(horizontal[contains(horizontal)].y).toBe(y);
      expect(vertical[0]).toEqual(b);
      expect(vertical.at(-1)).toEqual(c);
      expect(graph.edges.every(e => routeClear(e.path, boxes))).toBe(true);
      if (y === 100) expect(horizontal).toEqual([a, p(0, y), b]);
      if (y === 80) expect(horizontal).toEqual([a, p(0, y), p(300, y), b]);
    }
  });
});
