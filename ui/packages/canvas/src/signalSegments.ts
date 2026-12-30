import { createRemoveSelectionCommand, type CanvasCommand } from './history.js';
import { formatEndpointKey, getConnectionId } from './model.js';
import { routeGraphWirePaths, type RouteEdge, type RouteGraph } from './routeGraph.js';
import { normalizeRouteGraph } from './routeTopology.js';
import type { ConnectionDecl, ConnectionEndpoint, Point } from './types.js';

export type SignalConnection = { id: string; connection: ConnectionDecl };
export const signalSignature = (group: SignalConnection[]) => JSON.stringify(group.map(({ id, connection }) =>
  [id, formatEndpointKey(connection.from), formatEndpointKey(connection.to)]).sort());
const terminal = (ep: ConnectionEndpoint) => `term:${ep.componentId ?? ep.instanceId}.${ep.portId}`;

type Step = { edge: RouteEdge; reverse: boolean };
type Passage = Step & { order: number };
const start = (s: Step) => s.reverse ? s.edge.to : s.edge.from;
const end = (s: Step) => s.reverse ? s.edge.from : s.edge.to;

export interface SignalSegment {
  graph: RouteGraph;
  edge: RouteEdge;
  path: Point[];
  wireIds: string[];
  /** 各目标实际经过的上游路径。旧抽头有时只保存分支到接收端之间的折线。 */
  traversals: Map<string, Step[]>;
  targets: string[];
}

/** 先沿每条逻辑连接的有向来源走。分支在接点起步时，继承该顶点之前的路径。
 * 不用坐标搜索接点，避免同网十字处切换到另一条线。 */
export function indexSignalSegments(graph: RouteGraph, group: SignalConnection[]): Map<string, SignalSegment> {
  const pins = new Map(graph.nodes.flatMap(n => n.pins.map(pin => [pin, n.id] as const)));
  const root = pins.get(terminal(group[0].connection.from));
  const paths = new Map<string, Passage[]>();
  const traversals = new Map<string, Step[]>();
  const result = new Map<string, SignalSegment>();
  for (const [i, edge] of graph.edges.entries()) {
    result.set(edge.id, { graph, edge, path: edge.path, wireIds: [], targets: [], traversals });
    const owners = edge.owners ?? (edge.wireIds ?? [edge.wireId]).map(wireId => ({ wireId, order: i, reverse: false }));
    for (const { wireId, order, reverse } of owners) {
      if (!wireId) continue;
      if (!paths.has(wireId)) paths.set(wireId, []);
      paths.get(wireId)!.push({ edge, reverse, order });
    }
  }
  const awaiting = new Map<string, string[]>();
  const prefix = new Map<string, Step[]>();
  if (root) prefix.set(root, []);
  for (const { id, connection } of group) {
    const path = paths.get(id)?.sort((a, b) => a.order - b.order);
    if (!path?.length) continue;
    const target = pins.get(terminal(connection.to));
    if (start(path[0]) === target && end(path.at(-1)!) !== target) {
      path.reverse().forEach(s => { s.reverse = !s.reverse; });
    }
    const at = start(path[0]);
    if (!awaiting.has(at)) awaiting.set(at, []);
    awaiting.get(at)!.push(id);
  }
  // Map 迭代同时推进多级抽头，连接表中的先后顺序不决定主支关系。
  for (const [node, leading] of prefix) {
    for (const id of awaiting.get(node) ?? []) {
      const path = [...leading];
      for (const step of paths.get(id)!) {
        path.push(step);
        const next = end(step);
        if (awaiting.has(next) && !prefix.has(next)) prefix.set(next, [...path]);
      }
      traversals.set(id, path);
    }
  }
  for (const { id } of group) {
    const path = traversals.get(id) ?? paths.get(id);
    if (!path?.length) continue;
    traversals.set(id, path);
    for (const key of new Set(path.map(step => step.edge.id))) result.get(key)!.wireIds.push(id);
    result.get(path.at(-1)!.edge.id)!.targets.push(id);
  }
  return result;
}

/** 在原连接表上一次删除，并把仍需使用的共享段交给剩余路径。即使删除了第一条
 * 画出的线，也不让从它抽出的其它信号丢失上游折点。 */
export function removeSignalConnections(segments: ReadonlyMap<string, SignalSegment>, ids: readonly string[]): CanvasCommand {
  const removed = new Set(ids);
  const command = createRemoveSelectionCommand([], [...removed], '断开所选信号连接');
  return { ...command, apply(doc) {
    const after = command.apply(doc);
    if (!after.view || after === doc) return after;
    const wires = { ...after.view.wires }, routeGraphs = { ...after.view.routeGraphs };
    const graphs = new Map<string, SignalSegment>();
    for (const s of segments.values()) if (s.wireIds.some(id => removed.has(id))) graphs.set(s.graph.key, s);
    const byId = new Map((doc.connections ?? []).map((c, i) => [getConnectionId(c, i), c]));
    const kept = new Map((after.connections ?? []).map((c, i) => [c, getConnectionId(c, i)]));
    for (const [key, { graph, traversals }] of graphs) {
      delete routeGraphs[key];
      const group: SignalConnection[] = [];
      const pins = new Set<string>();
      const edges = new Map<string, RouteEdge>();
      const covered = new Set<string>();
      const taps: Record<string, string> = {};
      // 先保留仍健在的宿主，再处理逐层抽头。仅当旧宿主已经删除，才由首条剩余支线接管共段。
      const depth = ([id, path]: [string, Step[]]) => path.findIndex(s => start(s) === graph.taps[id]);
      for (const [original, path] of [...traversals].sort((a, b) => depth(a) - depth(b))) {
        const connection = byId.get(original);
        const id = connection && kept.get(connection);
        if (!id || !connection) continue;
        group.push({ id, connection });
        pins.add(terminal(connection.from));
        pins.add(terminal(connection.to));
        const tap = graph.taps[original];
        const at = tap && covered.has(tap) ? path.findIndex(s => start(s) === tap) : -1;
        if (at > 0) taps[id] = tap;
        for (const [order, { edge, reverse }] of path.slice(Math.max(0, at)).entries()) {
          covered.add(edge.from);
          covered.add(edge.to);
          const part: RouteEdge = edges.get(edge.id) ?? { ...edge, owners: [], wireIds: [], wireId: id };
          part.owners!.push({ id, order, wireId: id, reverse });
          if (!part.wireIds!.includes(id)) part.wireIds!.push(id);
          edges.set(edge.id, part);
        }
      }
      if (!group.length) continue;
      const active = new Set([...edges.values()].flatMap(e => [e.from, e.to]));
      const nodes = graph.nodes.filter(n => active.has(n.id)).map(n => ({ ...n, pins: n.pins.filter(id => pins.has(id)) }));
      const next = normalizeRouteGraph({ ...graph, signature: signalSignature(group), taps, nodes,
        pins: graph.pins.filter(p => pins.has(p.id)), edges: [...edges.values()] });
      routeGraphs[key] = next;
      for (const [id, waypoints] of routeGraphWirePaths(next)) {
        const tap = next.nodes.find(n => n.id === next.taps[id])?.point;
        wires[id] = { waypoints, ...(tap && { tap: { ...tap } }) };
      }
    }
    return { ...after, view: { ...after.view, wires, routeGraphs } };
  } };
}
