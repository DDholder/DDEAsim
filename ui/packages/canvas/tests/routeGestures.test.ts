import { describe, expect, it } from 'vitest';
import { buildCircuitScene } from '../src/circuitScene.js';
import { validateCircuitDomain } from '../src/circuitValidation.js';
import { resolveAllWorldPorts } from '../src/geometry.js';
import { CommandHistory, createMoveNodeCommand } from '../src/history.js';
import { alignRoutedMove, withGraphs, type RouteGuide } from '../src/routeEdit.js';
import { normalizeRoutePath, validRouteShape } from '../src/routeGeometry.js';
import { buildRouteGraph, dragRouteGraph, moveRouteGraph, routeGraphJunctions, type RouteGraph } from '../src/routeGraph.js';
import { validTopology } from '../src/routeTopology.js';
import type { SchematicDocument } from '../src/types.js';
import { wiredFixture } from './wiredFixture.js';

const p = (x: number, y: number) => ({ x, y });
const pin = (id: string, x: number, y: number) => ({ id, point: p(x, y) });
const exact = { disableGridSnap: true };
function twoTees() {
  return buildRouteGraph('双三通', 'ABCD', [pin('A', 0, 90), pin('B', 300, 90), pin('C', 100, 90), pin('D', 200, 90)], [
    { id: '左', path: [p(0, 90), p(0, 0), p(100, 0)] },
    { id: '中', path: [p(100, 0), p(200, 0)] },
    { id: '右', path: [p(200, 0), p(300, 0), p(300, 90)] },
    { id: '支路一', path: [p(100, 90), p(100, 0)] },
    { id: '支路二', path: [p(200, 90), p(200, 0)] },
  ]);
}
const lift = (graph: RouteGraph, split = false) => dragRouteGraph(graph, '中',
  { kind: 'segment', index: 0, grab: p(150, 0), target: p(150, -20), split }, exact)!.graph;
const pathOf = (graph: RouteGraph, id: string) => graph.edges.find(e => e.id === id)!.path;

function context(document: SchematicDocument) {
  const ports = resolveAllWorldPorts(document);
  return { document, ports, paths: new Map(), scene: buildCircuitScene(document, validateCircuitDomain(document), ports, new Map()) };
}

/** C1 两端初始 x=520。上方手调到 522，下方三通在 524，独立保留或释放下方约束。 */
function capacitor(free: boolean) {
  const doc = wiredFixture(), { scene } = context(doc);
  const graphs = new Map<string, RouteGraph>();
  for (const [name, port, x] of [['out', 'p', 522], ['0', 'n', 524]] as const) {
    const graph = scene.routeGraphs.get('electrical:' + name)!;
    const node = graph.nodes.find(n => n.pins.includes('term:C1.' + port))!;
    const edge = graph.edges.find(e => e.from === node.id || e.to === node.id)!;
    const grab = p(520, (edge.path[0].y + edge.path[1].y) / 2);
    const next = dragRouteGraph(graph, edge.id, { kind: 'segment', index: 0, grab, target: p(x, grab.y) }, exact)!.graph;
    if (free && port === 'n') {
      for (const n of next.nodes) delete n.manualAxis;
      for (const e of next.edges) { delete e.manual; delete e.manualAxes; }
    }
    graphs.set(graph.key, next);
  }
  return withGraphs(doc, graphs);
}

function offsetBridge(right: number, vertical = false) {
  const at = (x: number, y: number) => vertical ? p(y, x) : p(x, y);
  const a = at(100, 100), b = at(200, right);
  const points = [at(0, 100), at(100, 0), at(200, 0), at(300, right)];
  const graph = buildRouteGraph('错位主干', 'ABCD', points.map((point, i) => ({ id: String(i), point })), [
    { id: '左', path: [points[0], a] },
    { id: '左支', path: [a, points[1]] },
    { id: '中', wireId: '中', path: [a, at(100, 104), at(200, 104), b] },
    { id: '右支', path: [b, points[2]] },
    { id: '右', path: [b, points[3]] },
  ], new Map([['左支', a], ['右支', b]]));
  const drag = (value: number) => ({ kind: 'segment' as const, index: 1, grab: at(150, 104), target: at(150, value) });
  return { graph, a, b, at, drag };
}

function staggeredTees(vertical = false, reverse = false, separateCorner = false) {
  const at = (x: number, y: number) => vertical ? p(y, x) : p(x, y);
  const a = at(100, 100), b = at(200, 100), elbow = at(200, 102);
  const points = [at(100, 0), at(100, 200), at(200, 0), at(300, 102)];
  const graph = buildRouteGraph('错位三通', 'ABCD', points.map((point, i) => ({
    id: String(i), point, ...(i === 3 && { side: vertical ? 'top' as const : 'left' as const }),
  })), [
    { id: '左上', path: [points[0], a] }, { id: '左下', path: [a, points[1]] },
    { id: '中', path: [a, b] }, { id: '右上', path: [points[2], b] },
    ...(separateCorner ? [{ id: '短臂', path: [b, elbow] }] : []),
    { id: '右', path: separateCorner ? [elbow, points[3]] : [b, elbow, points[3]] },
  ].map(e => reverse ? { ...e, path: e.path.reverse() } : e), new Map([['左上', a], ['右上', b]]));
  const drag = (value: number) => ({ kind: 'segment' as const, index: 0, grab: at(150, 100), target: at(150, value) });
  const path = (g: RouteGraph, id: string) => reverse ? [...pathOf(g, id)].reverse() : pathOf(g, id);
  return { graph, at, elbow, drag, path };
}

describe('手调走线与交互约束', () => {
  it.each([[false, false], [false, true], [true, false], [true, true]])(
    '两三通间直线能贴齐相邻短臂，继续拉过折角只延长本段，纵向 %s，倒序 %s', (vertical, reverse) => {
      const { graph, at, elbow, drag, path } = staggeredTees(vertical, reverse);
      const axis = vertical ? 'x' : 'y';
      const aligned = dragRouteGraph(graph, '中', drag(102.3), { gridSize: 5, alignTolerance: 1.5 })!;
      expect(aligned.alignGuide).toEqual({ axis, value: 102 });
      expect(path(aligned.graph, '中')).toEqual([at(100, 102), elbow]);
      expect(path(aligned.graph, '右')).toEqual([elbow, at(300, 102)]);
      const after = dragRouteGraph(graph, '中', drag(130), { previousGuide: aligned.alignGuide! })!.graph;
      expect(path(after, '中')).toEqual([at(100, 130), at(200, 130), elbow]);
      expect(path(after, '右')).toEqual([elbow, at(300, 102)]);
      expect(after.taps).toEqual(graph.taps);
      expect(after.pins).toEqual(graph.pins);
      expect(routeGraphJunctions(after)).toEqual(expect.arrayContaining([at(100, 130), elbow]));
      expect(path(graph, '中')).toEqual([at(100, 100), at(200, 100)]);
      expect(validTopology(after)).toBe(true);
      const back = dragRouteGraph(after, '中', { ...drag(102), index: reverse ? 1 : 0 })!.graph;
      expect(path(back, '中')).toEqual([at(100, 102), elbow]);
      expect(path(back, '右')).toEqual([elbow, at(300, 102)]);
      expect(validTopology(back)).toBe(true);
    });

  it('越过普通拐角、锁点和引脚时可以延长导线，固定点保持原位且不能穿过实体', () => {
    const { graph, elbow, drag, path } = staggeredTees(false, false, true);
    const after = dragRouteGraph(graph, '中', drag(130))!.graph;
    expect(path(after, '中')).toEqual([p(100, 130), p(200, 130), elbow]);
    expect(path(after, '右')).toEqual([elbow, p(300, 102)]);
    expect(validTopology(after)).toBe(true);
    expect(dragRouteGraph(graph, '中', drag(130), {}, [{ x: 195, y: 110, width: 10, height: 10 }])).toBeUndefined();
    const stop = graph.nodes.find(n => n.point.x === elbow.x && n.point.y === elbow.y)!;
    stop.locked = true;
    const locked = dragRouteGraph(graph, '中', drag(130))!.graph;
    expect(path(locked, '中')).toEqual(path(after, '中'));
    expect(locked.nodes.find(n => n.locked)?.point).toEqual(elbow);
    delete stop.locked;
    stop.pins.push('固定');
    graph.pins.push({ id: '固定', point: elbow });
    const pinned = dragRouteGraph(graph, '中', drag(130))!.graph;
    expect(path(pinned, '中')).toEqual(path(after, '中'));
    expect(pinned.nodes.find(n => n.pins.includes('固定'))?.point).toEqual(elbow);
    expect(pinned.pins).toEqual(graph.pins);
    expect(validTopology(pinned)).toBe(true);
  });

  it.each([false, true])('短折吸附到三通时可以消失，远端只保留必要的高差。纵向 %s', vertical => {
    const { graph, a, b, at, drag } = offsetBridge(94, vertical);
    const axis = vertical ? 'x' : 'y';
    const result = dragRouteGraph(graph, '中', drag(100.3), { gridSize: 5, alignTolerance: 1.5 });
    expect(result?.alignGuide).toEqual({ axis, value: 100 });
    const after = result!.graph;
    expect(pathOf(after, '中')).toEqual([a, at(200, 100), b]);
    expect(after.taps).toEqual(graph.taps);
    expect(routeGraphJunctions(after)).toEqual(expect.arrayContaining([a, b]));
    expect(after.edges.filter(e => e.id !== '中')).toEqual(graph.edges.filter(e => e.id !== '中'));
    expect(validTopology(after)).toBe(true);
  });

  it('继续上拖到较高的右臂时，左侧重合部分共用一份导体', () => {
    const { graph, b, drag } = offsetBridge(94);
    const result = dragRouteGraph(graph, '中', drag(94), { gridSize: 5, alignTolerance: 1.5 })!;
    const after = result.graph, left = p(100, 94);
    expect(result.alignGuide).toEqual({ axis: 'y', value: 94 });
    expect(after.edges.map(e => e.path)).toContainEqual([left, b]);
    expect(routeGraphJunctions(after)).toEqual(expect.arrayContaining([left, b]));
    const overlap = after.edges.filter(e => e.path.some((p, i, path) => i > 0 && path[i - 1].x === 100 &&
      p.x === 100 && (path[i - 1].y - 97) * (p.y - 97) < 0));
    expect(overlap).toHaveLength(1);
    expect(overlap[0].owners?.map(o => o.id).sort()).toEqual(['中', '左支']);
    expect(validTopology(after)).toBe(true);
  });

  it('两侧同高时可同时收掉两个小折角，原线的吸附不能把拖动锁死', () => {
    const { graph, a, b, drag } = offsetBridge(100);
    const options = { gridSize: 5, alignY: [100, 104], alignTolerance: 6 };
    const first = dragRouteGraph(graph, '中', drag(103), options)!;
    const aligned = dragRouteGraph(graph, '中', drag(100), { ...options, previousGuide: first.alignGuide ?? undefined });
    expect(pathOf(aligned!.graph, '中')).toEqual([a, b]);
    expect(routeGraphJunctions(aligned!.graph)).toHaveLength(2);
    expect(validTopology(aligned!.graph)).toBe(true);
  });

  it('引脚可以直接横向接入，手调短臂可缩到零，但不能拖进元件实体', () => {
    const { graph, a, drag } = offsetBridge(100);
    const node = graph.nodes.find(n => n.id === graph.taps['左支'])!;
    graph.pins.push({ id: '引脚', point: a, side: 'bottom' });
    node.pins.push('引脚');
    const aligned = dragRouteGraph(graph, '中', drag(100))!.graph;
    expect(pathOf(aligned, '中')).toEqual([a, p(200, 100)]);
    expect(aligned.nodes.find(n => n.pins.includes('引脚'))?.point).toEqual(a);
    expect(validTopology(aligned)).toBe(true);
    const other = offsetBridge(100);
    expect(dragRouteGraph(other.graph, '中', other.drag(100), {}, [{ x: 140, y: 99, width: 12, height: 2 }])).toBeUndefined();
  });

  it('D01 普通拖动平移连续主干，两个三通随动，端子和弯数不变', () => {
    const before = twoTees();
    const after = lift(before);
    expect(validTopology(after)).toBe(true);
    expect(after.pins).toEqual(before.pins);
    expect(routeGraphJunctions(after)).toEqual([p(100, -20), p(200, -20)]);
    expect(pathOf(after, '左')).toEqual([p(0, 90), p(0, -20), p(100, -20)]);
    expect(pathOf(after, '中')).toEqual([p(100, -20), p(200, -20)]);
    expect(pathOf(after, '右')).toEqual([p(200, -20), p(300, -20), p(300, 90)]);
    for (const e of before.edges) expect(pathOf(after, e.id)).toHaveLength(e.path.length);
  });

  it('D01 Ctrl 仅抬起中段并保留两侧三通，锁定点能截断普通拖动', () => {
    const before = twoTees();
    const local = lift(before, true);
    expect(validTopology(local)).toBe(true);
    expect(routeGraphJunctions(local)).toEqual(routeGraphJunctions(before));
    expect(local.edges.filter(e => e.id !== '中')).toEqual(before.edges.filter(e => e.id !== '中'));
    const path = pathOf(local, '中');
    expect(path[0]).toEqual(p(100, 0));
    expect(path.at(-1)).toEqual(p(200, 0));
    expect(path.some((a, i) => i > 0 && a.y === -20 && path[i - 1].y === -20 && path[i - 1].x < 150 && a.x > 150)).toBe(true);
    before.nodes.find(n => n.point.x === 200 && n.point.y === 0)!.locked = true;
    const blocked = lift(before);
    expect(validTopology(blocked)).toBe(true);
    expect(blocked.nodes.find(n => n.locked)?.point).toEqual(p(200, 0));
    expect(pathOf(blocked, '右')).toEqual(pathOf(before, '右'));
    expect(pathOf(blocked, '支路二')).toEqual(pathOf(before, '支路二'));
  });

  it('W8 同网锁定点外增设 0、100、1000 条支路，不改变局部结果和远端对象', () => {
    const local = [0, 100, 1000].map(count => {
      const base = twoTees();
      const branches = Array.from({ length: count }, (_, i) => {
        const x = 400 + 20 * i;
        return { id: '远支路' + i, path: [p(x, 0), p(x, 80)] };
      });
      const graph = buildRouteGraph('传播边界', '固定近端', base.pins,
        [...base.edges, { id: '远端母线', path: [p(300, 0), p(22000, 0)] }, ...branches]);
      graph.nodes.find(n => n.point.x === 300 && n.point.y === 0)!.locked = true;
      const far = (g: RouteGraph) => JSON.stringify({
        nodes: g.nodes.filter(n => n.point.x >= 300),
        edges: g.edges.filter(e => e.path.every(q => q.x >= 300)),
      });
      const before = far(graph);
      const after = lift(graph);
      expect(validTopology(after)).toBe(true);
      expect(far(after)).toBe(before);
      expect(pathOf(after, '中')).toEqual([p(100, -20), p(200, -20)]);
      return after.edges.filter(e => e.path.some(q => q.x < 300));
    });
    expect(local[1]).toEqual(local[0]);
    expect(local[2]).toEqual(local[0]);
  });

  it('D02 相同折线在移动 C 后，手调通道保留 x=100，自动路径拉直', () => {
    const path = [p(160, 100), p(100, 100), p(100, 0), p(180, 0)];
    for (const manual of [true, false]) {
      const graph = buildRouteGraph('通道', 'CA', [pin('C', 160, 100), pin('A', 180, 0)], [{ id: '通道', path, manual }]);
      expect(graph.edges[0].path).toEqual(path);
      const moved = moveRouteGraph(graph, new Map([['C', pin('C', 180, 100)]]))!;
      expect(validTopology(moved)).toBe(true);
      expect(moved.edges[0].path).toEqual(manual ? [p(180, 100), ...path.slice(1)] : [p(180, 100), p(180, 0)]);
    }
  });

  it('D02 引脚吸附手调通道，另一侧自由三通让位，刚性元件和未选元件保持相对几何', () => {
    const doc = capacitor(true);
    const before = context(doc);
    const { shift } = alignRoutedMove(before, new Set(['C1']), p(1, 0), p(0, 0), 5);
    expect(shift).toEqual(p(2, 0));
    const prev = doc.view!.components.C1, next = { ...prev, x: prev.x + shift.x };
    const after = createMoveNodeCommand('component', 'C1', prev, next).apply(doc);
    expect(after.view!.components).toEqual({ ...doc.view!.components, C1: next });
    for (const [key, y] of [['electrical:out', 100], ['electrical:0', 260]] as const) {
      const graph = context(after).scene.routeGraphs.get(key)!;
      expect(validTopology(graph)).toBe(true);
      expect(routeGraphJunctions(graph)).toContainEqual(p(522, y));
      expect(graph.pins.find(n => n.id.startsWith('term:C1.'))?.point.x).toBe(522);
    }
  });

  it('D02 两个手调轴冲突时整件只取一个位移，可滞回、解除和重新选择', () => {
    const scene = context(capacitor(false));
    const align = (raw: number, previous: RouteGuide[] = []) =>
      alignRoutedMove(scene, new Set(['C1']), p(raw, 0), p(raw, 0), 5, previous);
    const pick = align(2.25);
    expect(pick.shift).toEqual(p(2, 0));
    expect(align(4.5).shift).toEqual(p(4, 0));
    expect(align(4.5, pick.guides).shift).toEqual(p(2, 0));
    expect(align(15, pick.guides)).toEqual({ shift: p(15, 0), guides: [] });
    expect(align(4.5, []).shift).toEqual(p(4, 0));
  });

  it('D03 固定端点保留 0.125 横向差，方向偏好不妨碍消除多余折点', () => {
    const shape = { startSide: 'bottom', endSide: 'top' } as const;
    const path = [p(10.25, 0), p(10.25, 20), p(10.375, 20), p(10.375, 40)];
    const fixed = normalizeRoutePath(path, shape);
    expect(fixed[0]).toEqual(path[0]);
    expect(fixed.at(-1)).toEqual(path.at(-1));
    expect(fixed).toHaveLength(3);
    expect(validRouteShape(fixed, shape)).toBe(true);
    expect(fixed.slice(1).reduce((sum, b, i) => sum + Math.abs(b.x - fixed[i].x), 0)).toBe(0.125);
    const free = normalizeRoutePath([p(0, 0), p(0, 2), p(2, 2), p(2, 100)]);
    expect(free.length).toBeLessThanOrEqual(3);
    expect(validRouteShape(free)).toBe(true);
  });

  it('H01 相同进出次序加密及重复采样不改变最后预览，撤销、重做、重开后仍可重演', () => {
    const history = new CommandHistory(capacitor(true));
    const initial = history.getDocument();
    const replay = (doc: SchematicDocument, xs: number[]) => {
      const ctx = context(doc);
      const before = doc.view!.components.C1;
      let guides: RouteGuide[] = [];
      const states: boolean[] = [];
      const frames = xs.map(x => {
        const aligned = alignRoutedMove(ctx, new Set(['C1']), p(x, 0), p(x, 0), 5, guides);
        guides = aligned.guides;
        if (states.at(-1) !== !!guides.length) states.push(!!guides.length);
        const cmd = createMoveNodeCommand('component', 'C1', before, { ...before, x: before.x + aligned.shift.x });
        return { cmd, preview: cmd.apply(doc) };
      });
      return { states, ...frames.at(-1)! };
    };
    const sparse = [-10, -2, 9, 12, 8, 4];
    const dense = [-10, -10, -6, -2, -2, 2, 5, 9, 9, 12, 10, 8, 4, 4];
    const first = replay(initial, sparse);
    expect(first.states).toEqual([false, true, false, true]);
    expect(history.canUndo()).toBe(false);
    expect(history.getDocument()).toBe(initial);
    const last = replay(initial, dense);
    expect(last.states).toEqual(first.states);
    expect(last.preview).toEqual(first.preview);
    history.pushCommand(last.cmd);
    expect(history.getDocument()).toEqual(last.preview);
    expect(history.getState().undoStack).toHaveLength(1);
    history.undo();
    expect(history.getDocument()).toEqual(initial);
    history.redo();
    expect(history.getDocument()).toEqual(last.preview);
    const saved = JSON.parse(JSON.stringify(history.getDocument()));
    expect(replay(saved, dense).preview).toEqual(replay(history.getDocument(), sparse).preview);
  });
});
