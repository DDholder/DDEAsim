import type { RouteGraph } from '../src/routeGraph.js';
import type { Point } from '../src/types.js';

// 小夹具使用朴素的两两检查，与生产代码的轴向索引、规范化和校验均独立。
// 跨线的接合意图由样例指定；只在声明无障碍、无方向限制的夹具上查可避免短折。
export function inspectConductors(graph: RouteGraph, options: { crossings?: Point[]; freeJog?: boolean } = {}) {
  const errors: string[] = [];
  const nodes = new Map(graph.nodes.map(n => [n.id, n]));
  const equal = (a: Point | undefined, b: Point) => a?.x === b.x && a.y === b.y;
  const between = (x: number, a: number, b: number) => x > Math.min(a, b) && x < Math.max(a, b);
  const segments = graph.edges.flatMap(e => {
    if (!equal(nodes.get(e.from)?.point, e.path[0]) || !equal(nodes.get(e.to)?.point, e.path.at(-1)!)) {
      errors.push(`端点脱离 ${e.id}`);
    }
    return e.path.slice(1).map((b, i) => {
      const a = e.path[i], id = `${e.id}[${i}]`;
      if (equal(a, b)) errors.push(`零长 ${id}`);
      if (a.x !== b.x && a.y !== b.y) errors.push(`斜线 ${id}`);
      if (options.freeJog && i > 0 && i < e.path.length - 2 && !e.manual &&
          Math.abs(b.x - a.x) + Math.abs(b.y - a.y) <= 2 &&
          !graph.pins.some(pin => pin.side && (nodes.get(e.from)?.pins.includes(pin.id) || nodes.get(e.to)?.pins.includes(pin.id)))) {
        errors.push(`可避免短折 ${id}`);
      }
      return { id, a, b, horizontal: a.y === b.y };
    });
  });
  for (const [i, s] of segments.entries()) {
    for (const t of segments.slice(i + 1)) {
      if (s.horizontal !== t.horizontal) continue;
      const along = s.horizontal ? 'x' : 'y', across = s.horizontal ? 'y' : 'x';
      if (s.a[across] !== t.a[across]) continue;
      const lo = Math.max(Math.min(s.a[along], s.b[along]), Math.min(t.a[along], t.b[along]));
      const hi = Math.min(Math.max(s.a[along], s.b[along]), Math.max(t.a[along], t.b[along]));
      if (lo < hi) errors.push(`重复覆盖 ${s.id}、${t.id}`);
    }
  }
  for (const node of graph.nodes) {
    const at = node.point;
    for (const { id, a, b, horizontal } of segments) {
      if (horizontal ? at.y === a.y && between(at.x, a.x, b.x) : at.x === a.x && between(at.y, a.y, b.y)) {
        errors.push(`接点未分割 ${id}、${node.id}`);
      }
    }
    const neighbours = graph.edges.filter(e => e.from === node.id || e.to === node.id);
    if (options.crossings?.some(q => equal(q, at)) && neighbours.length > 2) {
      errors.push(`跨线误接 ${neighbours.map(e => e.id).join('、')}`);
    }
  }
  return errors;
}
