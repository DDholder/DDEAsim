/**
 * 路由几何一致性的最小反例。只读取画布包的现有构建，不修改工程。
 * 支路与母线重叠后，真实三通位于垂直支路的落点 x=150。
 * 运行：node tools/probe_route_geometry.mjs
 */
import { buildRouteGraph, dragRouteGraph, matchesRouteGraph } from '../ui/packages/canvas/dist/routeGraph.js';
import { normalizeRoutePath, routePointKey, sameRoutePoint, validRouteShape } from '../ui/packages/canvas/dist/routeGeometry.js';

const p = (x, y) => ({ x, y });
const pointKey = point => point.x + ',' + point.y;
const segmentKey = (a, b) => [pointKey(a), pointKey(b)].sort().join('|');
const cases = [];

const overlap = buildRouteGraph('同一网络', 'AB', [], [
  { id: 'A', path: [p(0, 0), p(100, 0)] },
  { id: 'B', path: [p(40, 0), p(140, 0)] },
]);
const segments = overlap.edges.flatMap(edge => edge.path.slice(1).map((b, index) => segmentKey(edge.path[index], b)));
cases.push({
  code: 'route.same_net_overlap',
  name: '同网共线重叠区间只保存一份几何实体',
  observed: { segmentCount: segments.length, distinctSegmentCount: new Set(segments).size },
  expected: { segmentCount: 3, distinctSegmentCount: 3 },
  ok: segments.length === 3 && new Set(segments).size === 3,
});

const tee = buildRouteGraph('同一网络', 'ABC', [
  { id: 'A', point: p(0, 0) }, { id: 'B', point: p(200, 0) }, { id: 'C', point: p(150, 10) },
], [
  { id: '母线', path: [p(0, 0), p(200, 0)] },
  { id: '支路', path: [p(100, 10), p(150, 10)] },
]);
const edited = dragRouteGraph(tee, '支路', { kind: 'segment', index: 0, target: p(125, 0) })?.graph;
const junction = edited?.nodes.find(node => node.point.x === 150 && node.point.y === 0);
const incidentEdges = junction ? edited.edges.filter(edge => edge.from === junction.id || edge.to === junction.id).length : 0;
const accepted = !!edited && matchesRouteGraph(edited, edited.signature, edited.pins);
cases.push({
  code: 'route.edge_interior_contact',
  name: '同网支路落到母线内部后形成真实三通',
  observed: { junction: junction?.point ?? null, incidentEdges, acceptedByCurrentValidator: accepted },
  expected: { junction: p(150, 0), incidentEdges: 3, acceptedByCurrentValidator: true },
  ok: incidentEdges === 3 && accepted,
});

const microJog = [p(0, 0), p(0, 2), p(2, 2), p(2, 100)];
const normalized = normalizeRoutePath(microJog);
const simpler = [p(0, 0), p(2, 0), p(2, 100)];
cases.push({
  code: 'route.avoidable_micro_jog',
  name: '无障碍且无端口方向约束时消除可避免的小折角',
  observed: { pointCount: normalized.length, path: normalized, simplerCandidateIsValid: validRouteShape(simpler) },
  expected: { maximumPointCount: 3 },
  ok: normalized.length <= 3 && validRouteShape(normalized),
});

const a = p(0.49e-6, 0), b = p(0.51e-6, 0);
const near = sameRoutePoint(a, b), keys = [routePointKey(a), routePointKey(b)];
cases.push({
  code: 'route.coordinate_identity',
  name: '同点判定与坐标索引采用一致的身份规则',
  observed: { samePoint: near, keys },
  expected: { samePointEqualsKeyEquality: true },
  ok: near === (keys[0] === keys[1]),
});

const report = {
  description: '路由几何的四项最小反例回归，仅检验内核行为。',
  ok: cases.every(item => item.ok),
  cases,
};
console.log(JSON.stringify(report, null, 2));
process.exitCode = report.ok ? 0 : 1;
