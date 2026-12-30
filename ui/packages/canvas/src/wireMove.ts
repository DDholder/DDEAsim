import { buildCircuitScene, resolveCustomPath } from './circuitScene.js';
import { validateCircuitDomain } from './circuitValidation.js';
import { findWorldPortForEndpoint, getDocumentObstacleRects, resolveAllWorldPorts, type WorldPortInfo } from './geometry.js';
import { DEFAULT_GRID_SIZE, getConnectionId } from './model.js';
import { routeOrthogonalWire } from './routing.js';
import type { Point, SchematicDocument } from './types.js';
import { moveRoutedDocument } from './routeEdit.js';
import { buildScopeWiring } from './scopeWiring.js';

/** 从按下鼠标时的图计算每一帧，避免多次拖动累计折点。工作台提交的原始文档可能不含展开的仪器。 */
export interface MoveWiring {
  document: SchematicDocument;
  ports: WorldPortInfo[];
  scene?: ReturnType<typeof buildCircuitScene>;
  paths: ReadonlyMap<string, Point[]>;
}

/** 初次绘制与移动前使用同一组端点、手调折点和障碍。允许沿器件边界走线，但不能穿过本体。 */
export function buildBasePaths(document: SchematicDocument, ports: WorldPortInfo[]): Map<string, Point[]> {
  const paths = new Map<string, Point[]>();
  const obstacles = getDocumentObstacleRects(document);
  const gridSize = document.view?.snapToGrid === false ? undefined : document.view?.gridSize ?? DEFAULT_GRID_SIZE;
  document.connections?.forEach((wire, i) => {
    const id = getConnectionId(wire, i);
    const from = findWorldPortForEndpoint(ports, wire.from), to = findWorldPortForEndpoint(ports, wire.to);
    if (!from || !to) return;
    const physical = from.resolved.role === 'terminal' && to.resolved.role === 'terminal';
    const custom = resolveCustomPath(document, id, [from.position, to.position]);
    paths.set(id, custom ?? routeOrthogonalWire({ start: from.position, startSide: from.side,
      end: to.position, endSide: to.side, obstacles, ...(physical ? { obstaclePadding: 3 } : { gridSize }) }));
  });
  return paths;
}

function initialWiring(document: SchematicDocument): MoveWiring {
  const ports = resolveAllWorldPorts(document);
  const paths = buildBasePaths(document, ports);
  const scene = document.kind === 'circuit'
    ? buildCircuitScene(document, validateCircuitDomain(document), ports, paths) : undefined;
  return { document, ports, scene, paths: buildScopeWiring(document, ports, paths, scene).wirePaths };
}

/** 有断口的网络由场景中的冻结图跟随引脚，其余网络仍走同一套局部求解。 */
export function moveWiring(before: SchematicDocument, after: SchematicDocument, start = initialWiring(before)) {
  return moveRoutedDocument(before, after, start);
}
