import { buildScopeWiring } from './scopeWiring.js';
import { getDocumentObstacleRects, resolveAllWorldPorts, type WorldPortInfo } from './geometry.js';
import { cloneRouteGraph, dragRouteGraph, moveRouteGraph, repairRouteObstacles, routeGraphWirePaths,
  shapeOptions, type RouteDrag, type RouteGraph } from './routeGraph.js';
import { derivedWireKey } from './circuitScene.js';
import { routeClear, pointOnRouteSegment, reshapeRoutePath, sameRoutePoint } from './routeGeometry.js';
import { normalizeRouteGraph, validTopology } from './routeTopology.js';
import type { buildCircuitScene } from './circuitScene.js';
import type { CanvasCommand } from './history.js';
import type { Point, SchematicDocument } from './types.js';
import type { WireSnapOptions } from './routing.js';

export interface RouteEditContext {
  document: SchematicDocument;
  ports: WorldPortInfo[];
  scene?: ReturnType<typeof buildCircuitScene>;
  paths: ReadonlyMap<string, Point[]>;
}

// 快照只在一次手势中复用。换工程、撤销或新按下都会生成新的上下文。
const snapshots = new WeakMap<RouteEditContext, Map<string, RouteGraph>>();

export function captureRouteGraphs(context: RouteEditContext): Map<string, RouteGraph> {
  const previous = snapshots.get(context);
  if (previous) return previous;
  const wiring = buildScopeWiring(context.document, context.ports, new Map(context.paths), context.scene);
  const result = new Map([...(context.scene?.routeGraphs ?? []), ...wiring.routeGraphs]);
  snapshots.set(context, result);
  return result;
}

const equalPath = (a: Point[], b: Point[]) => a.length === b.length && a.every((p, i) => sameRoutePoint(p, b[i]));

/** 旧视图作为兼容投影。主动整理不覆盖同一网内未改动的手调线或插入多余采样点。 */
export function withGraphs(doc: SchematicDocument, graphs: ReadonlyMap<string, RouteGraph>,
  originals?: ReadonlyMap<string, RouteGraph>): SchematicDocument {
  const wires = { ...doc.view!.wires };
  for (const graph of graphs.values()) if (graph.key.startsWith('electrical:')) {
    const netId = graph.key.slice('electrical:'.length);
    const old = originals?.get(graph.key);
    const unchanged = new Set<string>();
    const current = new Map(graph.edges.map(e => [e.id, e]));
    if (old) {
      for (const edge of old.edges) {
        if (edge.id === edge.wireId) continue;
        const next = current.get(edge.id);
        if (next && equalPath(edge.path, next.path)) unchanged.add(edge.id);
        else delete wires[derivedWireKey(netId, edge.path[0], edge.path.at(-1)!)];
      }
    } else {
      for (const key of Object.keys(wires)) if (key.startsWith(`net:${netId}:`)) delete wires[key];
    }
    for (const edge of graph.edges) if (edge.id !== edge.wireId && !unchanged.has(edge.id)) {
      wires[derivedWireKey(netId, edge.path[0], edge.path.at(-1)!)] = { waypoints: edge.path.map(p => ({ ...p })) };
    }
  }
  for (const graph of graphs.values()) {
    const old = originals?.get(graph.key);
    const previous = old && routeGraphWirePaths(old);
    const points = new Map(graph.nodes.map(n => [n.id, n.point]));
    const priorPoints = new Map(old?.nodes.map(n => [n.id, n.point]));
    for (const [id, path] of routeGraphWirePaths(graph)) {
      const before = previous?.get(id), tap = points.get(graph.taps[id]);
      const prior = old && priorPoints.get(old.taps[id]);
      if (before && equalPath(before, path) && (!prior && !tap || prior && tap && sameRoutePoint(prior, tap))) continue;
      wires[id] = { waypoints: path.map(p => ({ ...p })), ...(tap && { tap: { ...tap } }) };
    }
    for (const [id, nodeId] of Object.entries(graph.taps)) {
      const point = points.get(nodeId)!;
      const prior = old && priorPoints.get(old.taps[id]);
      if (prior && sameRoutePoint(prior, point)) continue;
      wires[id] = { ...wires[id], waypoints: wires[id]?.waypoints ?? [], tap: { ...point } };
    }
  }
  return { ...doc, view: { ...doc.view!, wires, routeGraphs: { ...doc.view?.routeGraphs, ...Object.fromEntries(graphs) } } };
}

export type RouteGuide = { axis: 'x' | 'y'; value: number };

/** 每个方向只选一个刚性位移。多数引脚同意的手调轴优先，保留已吸附轴直到越过脱离阈值。 */
export function alignRoutedMove(context: RouteEditContext, selected: ReadonlySet<string>, raw: Point, grid: Point,
  tolerance: number, previous: RouteGuide[] = []) {
  const shift = { ...grid }, guides: RouteGuide[] = [];
  const moving = new Set(context.ports.filter(p => selected.has(p.resolved.ownerId))
    .map(p => 'term:' + p.resolved.ownerId + '.' + p.resolved.port.portId));
  const votes = new Map<string, { guide: RouteGuide; delta: number; held: boolean; pins: Set<string> }>();
  for (const graph of captureRouteGraphs(context).values()) {
    if (!graph.pins.some(p => moving.has(p.id)) || graph.pins.every(p => moving.has(p.id))) continue;
    for (const node of graph.nodes) for (const id of node.pins) {
      if (!moving.has(id)) continue;
      for (const edge of graph.edges) {
        if (edge.from !== node.id && edge.to !== node.id) continue;
        for (const guide of edge.manualAxes ?? []) {
          const { axis, value } = guide;
          const delta = value - node.point[axis];
          const held = previous.some(p => p.axis === axis && p.value === value);
          if (Math.abs(raw[axis] - delta) > tolerance * (held ? 1.6 : 1)) continue;
          const key = axis + ':' + delta;
          const vote = votes.get(key) ?? { guide, delta, held, pins: new Set<string>() };
          vote.pins.add(id);
          votes.set(key, vote);
        }
      }
    }
  }
  for (const axis of ['x', 'y'] as const) {
    const best = [...votes.values()].filter(v => v.guide.axis === axis).sort((a, b) =>
      Number(b.held) - Number(a.held) || b.pins.size - a.pins.size ||
      Math.abs(raw[axis] - a.delta) - Math.abs(raw[axis] - b.delta) || a.delta - b.delta)[0];
    if (best) {
      shift[axis] = best.delta;
      guides.push(best.guide);
    }
  }
  return { shift, guides };
}

export function moveRoutedDocument(before: SchematicDocument, after: SchematicDocument, context: RouteEditContext): SchematicDocument {
  const graphs = captureRouteGraphs(context);
  const moved = { ...context.document, view: after.view };
  const pins = new Map(resolveAllWorldPorts(moved).map(p => [`term:${p.resolved.ownerId}.${p.resolved.port.portId}`,
    { id: `term:${p.resolved.ownerId}.${p.resolved.port.portId}`, point: p.position, side: p.side }]));
  const obstacles = getDocumentObstacleRects(moved);
  const previousObstacles = getDocumentObstacleRects(context.document);
  const result = new Map<string, RouteGraph>();
  for (const [key, graph] of graphs) {
    const affected = graph.pins.some(p => {
      const next = pins.get(p.id);
      return next && (!sameRoutePoint(next.point, p.point) || next.side !== p.side);
    });
    if (!affected && !graph.edges.some(e => !routeClear(e.path, obstacles) && routeClear(e.path, previousObstacles))) continue;
    const next = moveRouteGraph(graph, pins, obstacles);
    if (!next || !repairRouteObstacles(next, graph, previousObstacles, obstacles)) return before;
    const normalized = validTopology(next) ? next : normalizeRouteGraph(next);
    if (!validTopology(normalized)) return before;
    result.set(key, normalized);
  }
  return result.size ? withGraphs(after, result) : after;
}

export function planRouteDrag(context: RouteEditContext, wireKey: string, basePath: Point[], drag: RouteDrag, options: WireSnapOptions = {}) {
  for (const graph of captureRouteGraphs(context).values()) {
    const point = basePath[drag.index], end = drag.kind === 'segment' ? basePath[drag.index + 1] : undefined;
    const edge = graph.edges.find(e => e.id === wireKey) ?? graph.edges.find(e => (e.wireId === wireKey || e.wireIds?.includes(wireKey)) &&
      e.path.slice(1).some((p, i) => point && (end ? pointOnRouteSegment(drag.kind === 'segment' ? drag.grab ?? point : point, e.path[i], p)
        : sameRoutePoint(e.path[i], point) || sameRoutePoint(p, point))));
    if (!edge) continue;
    let index = drag.index;
    if (edge.id !== wireKey) {
      index = drag.kind === 'segment' ? edge.path.findIndex((p, i) => i < edge.path.length - 1 &&
        pointOnRouteSegment(drag.grab ?? point, p, edge.path[i + 1])) : edge.path.findIndex(p => sameRoutePoint(p, point));
    }
    const result = dragRouteGraph(graph, edge.id, { ...drag, index }, options, getDocumentObstacleRects(context.document));
    if (!result) return { error: '无法在此位置保持连线。请避开元件内部或调整相邻线段。' };
    if (result.graph === graph) return { command: undefined, alignGuide: result.alignGuide };
    let previous: SchematicDocument | undefined;
    const command: CanvasCommand = {
      label: '联动调整连线路径', category: 'view',
      apply(doc) { previous = doc; return withGraphs(doc, new Map([[graph.key, result.graph]])); },
      revert: doc => previous ?? doc,
    };
    return { command, alignGuide: result.alignGuide };
  }
}

/** 重置一条支路的手工形状，保留接点身份和同网其它支路。 */
export function planRouteReset(context: RouteEditContext, wireKey: string, layoutKey: string): CanvasCommand | undefined {
  for (const source of captureRouteGraphs(context).values()) {
    const graph = cloneRouteGraph(source);
    const edges = graph.edges.filter(e => e.id === wireKey || e.wireId === wireKey);
    if (!edges.length) continue;
    const obstacles = getDocumentObstacleRects(context.document);
    for (const edge of edges) {
      const start = edge.path[0], end = edge.path.at(-1)!;
      const path = reshapeRoutePath([start, end], start, end, shapeOptions(graph, edge, obstacles));
      if (!path) return;
      edge.path = path;
      delete edge.manual;
      delete edge.manualAxes;
    }
    const nextGraph = normalizeRouteGraph(graph);
    if (!validTopology(nextGraph)) return;
    let previous: SchematicDocument | undefined;
    return { label: '重置连线走线', category: 'view', apply(doc) {
      previous = doc;
      const next = withGraphs(doc, new Map([[graph.key, nextGraph]]));
      const layout = next.view!.wires[layoutKey];
      if (layout?.tap) next.view!.wires[layoutKey] = { waypoints: [], tap: { ...layout.tap } };
      else delete next.view!.wires[layoutKey];
      return next;
    }, revert: doc => previous ?? doc };
  }
}
