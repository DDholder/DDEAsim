import { describe, expect, it } from 'vitest';
import { buildRouteGraph, cloneRouteGraph, dragRouteGraph, matchesRouteGraph, moveRouteGraph, repairRouteObstacles, routeGraphJunctions, type RoutePin } from '../src/routeGraph.js';
import { normalizeRoutePath, reshapeRoutePath, routeClear, validRouteShape } from '../src/routeGeometry.js';

const pin = (id: string, x: number, y: number, side?: RoutePin['side']): RoutePin => ({ id, point: { x, y }, side });
function tee() {
  return buildRouteGraph('测试网', '三个端子', [pin('A', 0, 0, 'right'), pin('B', 200, 0, 'left'), pin('C', 100, 100, 'top')], [
    { id: '左母线', path: [{ x: 0, y: 0 }, { x: 100, y: 0 }] },
    { id: '右母线', path: [{ x: 100, y: 0 }, { x: 200, y: 0 }] },
    { id: '支路', wireId: '支路', path: [{ x: 100, y: 100 }, { x: 100, y: 0 }] },
  ], new Map([['支路', { x: 100, y: 0 }]]));
}

describe('统一路由图与局部几何约束', () => {
  it('母线平移时三通和相邻支路一起更新，引脚和稳定身份保持不变', () => {
    const before = tee();
    const result = dragRouteGraph(before, '左母线', { kind: 'segment', index: 0, target: { x: 50, y: 20 } })!;
    expect(result).toBeDefined();
    expect(routeGraphJunctions(result.graph)).toEqual([{ x: 100, y: 20 }]);
    expect(result.graph.edges.find(e => e.id === '支路')!.path).toEqual([{ x: 100, y: 100 }, { x: 100, y: 20 }]);
    expect(result.graph.nodes.map(n => n.id)).toEqual(before.nodes.map(n => n.id));
    expect(result.graph.pins).toEqual(before.pins);
    expect(matchesRouteGraph(result.graph, before.signature, before.pins)).toBe(true);
    expect(routeGraphJunctions(before)).toEqual([{ x: 100, y: 0 }]);
  });

  it('支路横移时抽头沿母线滑动，固定端点直接转弯且没有强制引出段', () => {
    const result = dragRouteGraph(tee(), '支路', { kind: 'segment', index: 0, target: { x: 120, y: 50 } })!;
    expect(routeGraphJunctions(result.graph)).toEqual([{ x: 120, y: 0 }]);
    const path = result.graph.edges.find(e => e.id === '支路')!.path;
    expect(path).toEqual([{ x: 100, y: 100 }, { x: 120, y: 100 }, { x: 120, y: 0 }]);
    expect(result.graph.nodes.find(n => n.id === result.graph.taps['支路'])!.point).toEqual({ x: 120, y: 0 });
  });

  it('元件平移时自由三通滑动，往返移动后不积累折弯', () => {
    let graph = tee();
    for (const x of [120, 140, 160, 100, 140, 100]) {
      graph = moveRouteGraph(graph, new Map([['C', pin('C', x, 100, 'top')]]))!;
      expect(graph.edges.find(e => e.id === '支路')!.path).toEqual([{ x, y: 100 }, { x, y: 0 }]);
      expect(routeGraphJunctions(graph)).toEqual([{ x, y: 0 }]);
    }
    expect(graph.nodes.map(n => n.id)).toEqual(tee().nodes.map(n => n.id));
  });

  it('锁定接点不随元件移动，完整选区则刚性平移', () => {
    const source = tee();
    source.nodes.find(n => !n.pins.length)!.locked = true;
    const moved = moveRouteGraph(source, new Map([['C', pin('C', 120, 100, 'top')]]))!;
    expect(routeGraphJunctions(moved)).toEqual([{ x: 100, y: 0 }]);
    const translated = moveRouteGraph(tee(), new Map(tee().pins.map(p => [p.id, { ...p, point: { x: p.point.x + 40, y: p.point.y - 20 } }])))!;
    expect(translated.edges.map(e => e.path)).toEqual(tee().edges.map(e => e.path.map(p => ({ x: p.x + 40, y: p.y - 20 }))));
  });

  it('四通含额外测量支路时仍可沿母线滑动，其余支路一起修复', () => {
    const base = tee();
    const graph = buildRouteGraph('四通', 'ABCD', [...base.pins, pin('D', 100, -100, 'bottom')],
      [...base.edges, { id: '上支路', path: [{ x: 100, y: -100 }, { x: 100, y: 0 }] }]);
    const moved = moveRouteGraph(graph, new Map([['C', pin('C', 120, 100, 'top')]]))!;
    expect(routeGraphJunctions(moved)).toEqual([{ x: 120, y: 0 }]);
    expect(moved.edges.find(e => e.id === '上支路')!.path[0]).toEqual({ x: 100, y: -100 });
  });

  it('元件与母线之间存在多级测量接点时，位移沿直线链传播', () => {
    const base = tee();
    const graph = buildRouteGraph('多级抽头', 'ABCD', [...base.pins, pin('D', 200, 60, 'left')], [
      ...base.edges.filter(e => e.id !== '支路'),
      { id: '上引线', path: [{ x: 100, y: 60 }, { x: 100, y: 0 }] },
      { id: '下引线', path: [{ x: 100, y: 100 }, { x: 100, y: 60 }] },
      { id: '测量支路', path: [{ x: 100, y: 60 }, { x: 200, y: 60 }] },
    ]);
    const moved = moveRouteGraph(graph, new Map([['C', pin('C', 120, 100, 'top')]]))!;
    expect(routeGraphJunctions(moved)).toEqual(expect.arrayContaining([{ x: 120, y: 0 }, { x: 120, y: 60 }]));
    expect(moved.edges.find(e => e.id === '下引线')!.path).toEqual([{ x: 120, y: 100 }, { x: 120, y: 60 }]);
  });

  it('拖动到已有接点时只收缩原有零长度边，不留下旧抽头和零长度段', () => {
    const result = dragRouteGraph(tee(), '支路', { kind: 'segment', index: 0, target: { x: 200, y: 50 } })!;
    expect(result.graph.nodes.find(n => n.id === result.graph.taps['支路'])!.point).toEqual({ x: 200, y: 0 });
    expect(result.graph.edges.every(e => e.path.some(p => p.x !== e.path[0].x || p.y !== e.path[0].y))).toBe(true);
    expect(matchesRouteGraph(result.graph, result.graph.signature, result.graph.pins)).toBe(true);
  });

  it('手工目标和障碍受保护，无解的穿元件拖动不返回成功路径', () => {
    const obstacle = { x: 20, y: 15, width: 60, height: 10 };
    expect(dragRouteGraph(tee(), '左母线', { kind: 'segment', index: 0, target: { x: 50, y: 20 } }, {}, [obstacle])).toBeUndefined();
    expect(reshapeRoutePath([{ x: 0, y: 0 }, { x: 100, y: 0 }], { x: 0, y: 0 }, { x: 100, y: 0 },
      { obstacles: [{ x: 90, y: -10, width: 20, height: 20 }] })).toBeUndefined();
  });

  it('局部规范化消除回折，同时保护接点/手势途经点', () => {
    const path = [{ x: 0, y: 0 }, { x: 0, y: 20 }, { x: 100, y: 20 }, { x: 100, y: 0 }];
    expect(normalizeRoutePath(path)).toEqual([path[0], path[3]]);
    expect(normalizeRoutePath(path, { protectedPoints: [{ x: 50, y: 20 }] })).toEqual(path);
  });

  it('引脚可贴边直连，两个端点的偏好朝向都不要求额外转弯', () => {
    const start = { x: 860, y: 446 }, end = { x: 564, y: 380 };
    const shape = { startSide: 'bottom', endSide: 'right',
      obstacles: [{ x: 830, y: 354, width: 60, height: 92 }, { x: 396, y: 336, width: 168, height: 88 }] } as const;
    const path = reshapeRoutePath([start, end], start, end, shape)!;
    expect(validRouteShape(path, shape)).toBe(true);
    expect(path).toEqual([start, { x: 564, y: 446 }, end]);
  });

  it('移动未接线元件遮挡导线时，只修复受阻路径', () => {
    const source = tee(), graph = cloneRouteGraph(source);
    const obstacle = { x: 40, y: -10, width: 20, height: 20 };
    expect(repairRouteObstacles(graph, source, [], [obstacle])).toBe(true);
    expect(graph.edges.every(e => routeClear(e.path, [obstacle]))).toBe(true);
    expect(graph.edges.find(e => e.id === '右母线')!.path).toEqual(source.edges.find(e => e.id === '右母线')!.path);
  });

  it('元件盖住自由接点时把接点局部移出，固定引脚不被自动移位', () => {
    const source = tee(), graph = cloneRouteGraph(source);
    const obstacle = { x: 90, y: -10, width: 20, height: 20 };
    expect(repairRouteObstacles(graph, source, [], [obstacle])).toBe(true);
    expect(graph.pins).toEqual(source.pins);
    expect(graph.edges.every(e => routeClear(e.path, [obstacle]))).toBe(true);
  });

  it('重合引脚分开移动时增加局部引线，保留原网络和其它引脚', () => {
    const graph = buildRouteGraph('同网', 'ABC', [pin('A', 0, 0), pin('B', 0, 0), pin('C', 100, 0)],
      [{ id: '母线', path: [{ x: 0, y: 0 }, { x: 100, y: 0 }] }]);
    const moved = moveRouteGraph(graph, new Map([['A', pin('A', 20, 20)]]))!;
    expect(moved).toBeDefined();
    expect(moved.nodes.find(n => n.pins.includes('B'))!.point).toEqual({ x: 0, y: 0 });
    expect(moved.nodes.find(n => n.pins.includes('A'))!.point).toEqual({ x: 20, y: 20 });
    expect(moved.edges).toHaveLength(2);
    expect(matchesRouteGraph(moved, graph.signature, moved.pins)).toBe(true);
  });

  it('JSON 往返保留身份，模型签名、端口位置或边引用损坏时拒绝复用', () => {
    const source = tee(), restored = JSON.parse(JSON.stringify(source));
    expect(matchesRouteGraph(restored, source.signature, source.pins)).toBe(true);
    expect(matchesRouteGraph(restored, '其它模型', source.pins)).toBe(false);
    expect(matchesRouteGraph(restored, source.signature, [pin('A', 1, 0), ...source.pins.slice(1)])).toBe(false);
    restored.edges[0].to = '不存在的接点';
    expect(matchesRouteGraph(restored, source.signature, source.pins)).toBe(false);
    restored.edges[0] = null;
    expect(matchesRouteGraph(restored, source.signature, source.pins)).toBe(false);
  });
});
