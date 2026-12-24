import { describe, expect, it } from 'vitest';
import {
  createEmptyDocument,
  dragWireSegmentHandle,
  ensureDocumentView,
  extractWireSegmentHandles,
  hitTestDocument,
  isOrthogonalPath,
  routeOrthogonalWire,
  simplifyOrthogonalPath,
  type Point,
  type Rect,
} from '../src/index.js';

function segmentCrossesInterior(a: Point, b: Point, rect: Rect): boolean {
  const minX = Math.min(a.x, b.x);
  const maxX = Math.max(a.x, b.x);
  const minY = Math.min(a.y, b.y);
  const maxY = Math.max(a.y, b.y);
  return (
    maxX > rect.x + 1e-4 &&
    minX < rect.x + rect.width - 1e-4 &&
    maxY > rect.y + 1e-4 &&
    minY < rect.y + rect.height - 1e-4
  );
}

describe('routing & geometry: orthogonal Manhattan routing and handle dragging', () => {
  it('routes orthogonal Manhattan wire avoiding intervening obstacle blocks', () => {
    const start: Point = { x: 100, y: 200 };
    const end: Point = { x: 420, y: 200 };
    const obstacle: Rect = { x: 200, y: 150, width: 120, height: 100 };

    const path = routeOrthogonalWire({
      start,
      startSide: 'right',
      end,
      endSide: 'left',
      obstacles: [obstacle],
      obstaclePadding: 12,
      stubLength: 20,
      gridSize: 10,
    });

    expect(path.length).toBeGreaterThanOrEqual(4);
    expect(path[0]).toEqual(start);
    expect(path[path.length - 1]).toEqual(end);
    expect(isOrthogonalPath(path)).toBe(true);

    // Must detour completely around the obstacle
    for (let i = 0; i < path.length - 1; i += 1) {
      expect(segmentCrossesInterior(path[i], path[i + 1], obstacle)).toBe(false);
    }
  });

  it('simplifies collinear vertices without breaking orthogonality', () => {
    const raw: Point[] = [
      { x: 0, y: 0 },
      { x: 40, y: 0 },
      { x: 100, y: 0 },
      { x: 100, y: 60 },
      { x: 100, y: 120 },
      { x: 200, y: 120 },
    ];
    const simplified = simplifyOrthogonalPath(raw);
    expect(simplified).toEqual([
      { x: 0, y: 0 },
      { x: 100, y: 0 },
      { x: 100, y: 120 },
      { x: 200, y: 120 },
    ]);
    expect(isOrthogonalPath(simplified)).toBe(true);
  });

  it('extracts segment handles and drags interior & pin-adjacent segments orthogonally', () => {
    const basePath: Point[] = [
      { x: 100, y: 200 },
      { x: 160, y: 200 },
      { x: 160, y: 300 },
      { x: 280, y: 300 },
    ];

    const handles = extractWireSegmentHandles(basePath);
    expect(handles).toHaveLength(3);
    expect(handles[0].orientation).toBe('horizontal');
    expect(handles[1].orientation).toBe('vertical');
    expect(handles[2].orientation).toBe('horizontal');

    // Drag interior vertical segment (index 1) right to x = 220
    const draggedInterior = dragWireSegmentHandle(basePath, 1, { x: 217, y: 250 }, 20);
    expect(draggedInterior[0]).toEqual({ x: 100, y: 200 });
    expect(draggedInterior[draggedInterior.length - 1]).toEqual({ x: 280, y: 300 });
    expect(draggedInterior[1].x).toBe(220);
    expect(draggedInterior[2].x).toBe(220);
    expect(isOrthogonalPath(draggedInterior)).toBe(true);

    // Drag pin-attached first horizontal segment (index 0) down to y = 140 while keeping pin anchored
    const draggedFirst = dragWireSegmentHandle(basePath, 0, { x: 130, y: 140 }, 20);
    expect(draggedFirst[0]).toEqual({ x: 100, y: 200 });
    expect(draggedFirst[draggedFirst.length - 1]).toEqual({ x: 280, y: 300 });
    expect(draggedFirst.some((p) => p.y === 140)).toBe(true);
    expect(isOrthogonalPath(draggedFirst)).toBe(true);
  });

  it('hit-tests ports, components, instances, and wires accurately', () => {
    const doc = ensureDocumentView({
      ...createEmptyDocument('control', 'hit-test'),
      components: [{ id: 'G1', type: 'Gain', gain: 1 }],
      instances: [
        {
          instanceId: 'sub1',
          targetProjectId: 'pi',
          relativePath: 'pi.ddea',
          interfaceVersion: '1.0',
          ports: [
            {
              portId: 'in',
              name: 'in',
              direction: 'input',
              kind: 'signal',
              dtype: 'double',
              width: 1,
              unit: '1',
              clockId: 'sample',
            },
          ],
        },
      ],
      connections: [
        {
          id: 'w_g1_sub',
          from: { instanceId: 'G1', portId: 'out' },
          to: { instanceId: 'sub1', portId: 'in' },
        },
      ],
      view: {
        viewport: { panX: 0, panY: 0, zoom: 1 },
        components: { G1: { x: 150, y: 150, rotation: 0 } },
        instances: { sub1: { x: 400, y: 150, rotation: 0 } },
        ports: {},
        wires: {
          w_g1_sub: {
            waypoints: [
              { x: 198, y: 150 },
              { x: 316, y: 150 },
            ],
          },
        },
      },
    });

    const wirePaths = new Map<string, Point[]>([
      [
        'w_g1_sub',
        [
          { x: 198, y: 150 },
          { x: 316, y: 150 },
        ],
      ],
    ]);

    expect(hitTestDocument(doc, { x: 150, y: 150 }, wirePaths)).toEqual({
      kind: 'component',
      id: 'G1',
    });
    expect(hitTestDocument(doc, { x: 400, y: 150 }, wirePaths)).toEqual({
      kind: 'instance',
      id: 'sub1',
    });
    expect(hitTestDocument(doc, { x: 255, y: 150 }, wirePaths)).toEqual({
      kind: 'wire',
      connectionId: 'w_g1_sub',
      index: 0,
    });
    // Right output port of Gain (width 96 -> center 150 + 48 = 198)
    const portHit = hitTestDocument(doc, { x: 198, y: 150 }, wirePaths);
    expect(portHit.kind).toBe('port');
  });
});
