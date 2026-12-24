import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  distancePointToSegment,
  findWorldPortForEndpoint,
  getDocumentObstacleRects,
  getNodeBoundingRect,
  hitTestDocument,
  resolveAllWorldPorts,
  screenToWorld,
  snapPointToGrid,
  worldToScreen,
  type WorldPortInfo,
} from './geometry.js';
import {
  createAddConnectionCommand,
  createMoveNodeCommand,
  createRemoveComponentCommand,
  createRemoveConnectionCommand,
  createRotateNodeCommand,
  createSetViewportCommand,
  createSetWireWaypointsCommand,
  type CanvasCommand,
} from './history.js';
import {
  getComponentSize,
  getInstanceSize,
  getProjectPortSize,
} from './library.js';
import {
  DEFAULT_GRID_SIZE,
  DEFAULT_VIEWPORT,
  getConnectionId,
  resolveNodePlacement,
} from './model.js';
import {
  dragWireSegmentHandle,
  extractWireSegmentHandles,
  routeOrthogonalWire,
} from './routing.js';
import { validateSchematic } from './tuningCompiler.js';
import type {
  CanvasDiagnostic,
  ClockBadgeInfo,
  ComponentDecl,
  InstanceDecl,
  NodePlacement,
  Point,
  PortDecl,
  PortKind,
  PortSide,
  Rect,
  SchematicDocument,
  SchematicValidationResult,
  ViewportState,
} from './types.js';

export interface SchematicCanvasProps {
  document: SchematicDocument;
  validation?: SchematicValidationResult;
  selectedIds?: readonly string[];
  readOnly?: boolean;
  activePlacementType?: string | null;
  highlightedNetId?: string | null;
  onExecuteCommand: (command: CanvasCommand) => void;
  onSelectionChange?: (selectedIds: string[]) => void;
  onPlaceComponent?: (type: string, worldPoint: Point) => void;
  onOpenPeerInstance?: (instance: InstanceDecl) => void;
  onOpenCBlock?: (component: ComponentDecl) => void;
  onDoubleClickComponent?: (component: ComponentDecl) => void;
  onHoverDiagnostic?: (diagnostic: CanvasDiagnostic | null) => void;
}

const COLORS = {
  bg: '#0b1018',
  gridDot: '#1e293b',
  gridMajor: '#253245',
  panel: '#111827',
  panelBorder: '#334155',
  instanceBg: '#0f172a',
  instanceBorder: '#38bdf8',
  cblockBg: '#171530',
  cblockBorder: '#a78bfa',
  selected: '#facc15',
  error: '#f87171',
  loop: '#fb7185',
  netHighlight: '#38bdf8',
  wireSignal: '#38bdf8',
  wireTrigger: '#a78bfa',
  wirePhysical: '#fb923c',
  text: '#e2e8f0',
  muted: '#94a3b8',
};

function portKindColor(kind: PortKind): string {
  if (kind === 'physical') return COLORS.wirePhysical;
  if (kind === 'trigger') return COLORS.wireTrigger;
  return COLORS.wireSignal;
}

function drawRoundedRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
): void {
  const radius = Math.min(r, w / 2, h / 2);
  ctx.beginPath();
  ctx.moveTo(x + radius, y);
  ctx.lineTo(x + w - radius, y);
  ctx.quadraticCurveTo(x + w, y, x + w, y + radius);
  ctx.lineTo(x + w, y + h - radius);
  ctx.quadraticCurveTo(x + w, y + h, x + w - radius, y + h);
  ctx.lineTo(x + radius, y + h);
  ctx.quadraticCurveTo(x, y + h, x, y + h - radius);
  ctx.lineTo(x, y + radius);
  ctx.quadraticCurveTo(x, y, x + radius, y);
  ctx.closePath();
}

function drawCircuitGlyph(
  ctx: CanvasRenderingContext2D,
  comp: ComponentDecl,
  cx: number,
  cy: number,
): void {
  ctx.save();
  ctx.strokeStyle = '#cbd5e1';
  ctx.lineWidth = 1.6;
  const t = comp.type;
  if (t === 'Voltage' || t === 'Current' || t === 'VCVS' || t === 'VCCS' || t === 'ControlledSource') {
    if (t === 'VCVS' || t === 'VCCS' || t === 'ControlledSource') {
      ctx.beginPath();
      ctx.moveTo(cx, cy - 16);
      ctx.lineTo(cx + 16, cy);
      ctx.lineTo(cx, cy + 16);
      ctx.lineTo(cx - 16, cy);
      ctx.closePath();
      ctx.stroke();
    } else {
      ctx.beginPath();
      ctx.arc(cx, cy, 14, 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.fillStyle = '#e2e8f0';
    ctx.font = 'bold 11px ui-monospace, Consolas, monospace';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(t === 'Current' || t === 'VCCS' ? 'I' : '±', cx, cy);
  } else if (t === 'R') {
    ctx.beginPath();
    ctx.moveTo(cx - 22, cy);
    ctx.lineTo(cx - 15, cy - 6);
    ctx.lineTo(cx - 9, cy + 6);
    ctx.lineTo(cx - 3, cy - 6);
    ctx.lineTo(cx + 3, cy + 6);
    ctx.lineTo(cx + 9, cy - 6);
    ctx.lineTo(cx + 15, cy + 6);
    ctx.lineTo(cx + 22, cy);
    ctx.stroke();
  } else if (t === 'L') {
    ctx.beginPath();
    for (let k = -2; k < 2; k += 1) {
      const ax = cx + k * 10 + 5;
      ctx.arc(ax, cy, 5, Math.PI, 0, false);
    }
    ctx.stroke();
  } else if (t === 'C') {
    ctx.beginPath();
    ctx.moveTo(cx - 14, cy - 4);
    ctx.lineTo(cx + 14, cy - 4);
    ctx.moveTo(cx - 14, cy + 4);
    ctx.lineTo(cx + 14, cy + 4);
    ctx.stroke();
  } else if (t === 'Diode') {
    ctx.beginPath();
    ctx.moveTo(cx - 10, cy - 9);
    ctx.lineTo(cx + 8, cy);
    ctx.lineTo(cx - 10, cy + 9);
    ctx.closePath();
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(cx + 8, cy - 9);
    ctx.lineTo(cx + 8, cy + 9);
    ctx.stroke();
  } else if (t === 'Ground') {
    ctx.beginPath();
    ctx.moveTo(cx, cy - 12);
    ctx.lineTo(cx, cy);
    ctx.moveTo(cx - 14, cy);
    ctx.lineTo(cx + 14, cy);
    ctx.moveTo(cx - 9, cy + 5);
    ctx.lineTo(cx + 9, cy + 5);
    ctx.moveTo(cx - 4, cy + 10);
    ctx.lineTo(cx + 4, cy + 10);
    ctx.stroke();
  } else if (t === 'Switch') {
    ctx.beginPath();
    ctx.moveTo(cx - 18, cy);
    ctx.lineTo(cx - 6, cy);
    ctx.lineTo(cx + 10, cy - 10);
    ctx.moveTo(cx + 10, cy);
    ctx.lineTo(cx + 18, cy);
    ctx.stroke();
  }
  ctx.restore();
}

export const SchematicCanvas: React.FC<SchematicCanvasProps> = ({
  document,
  validation: externalValidation,
  selectedIds = [],
  readOnly = false,
  activePlacementType = null,
  highlightedNetId = null,
  onExecuteCommand,
  onSelectionChange,
  onPlaceComponent,
  onOpenPeerInstance,
  onOpenCBlock,
  onDoubleClickComponent,
}) => {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const rafRef = useRef<number | null>(null);
  const sizeRef = useRef<{ width: number; height: number }>({ width: 900, height: 600 });

  const validation = useMemo(
    () => externalValidation ?? validateSchematic(document),
    [document, externalValidation],
  );

  const [pendingWireStart, setPendingWireStart] = useState<WorldPortInfo | null>(null);
  const [hoverPointWorld, setHoverPointWorld] = useState<Point | null>(null);

  const dragRef = useRef<
    | { mode: 'none' }
    | { mode: 'pan'; startScreen: Point; startViewport: ViewportState }
    | {
        mode: 'moveNode';
        ownerKind: 'component' | 'instance' | 'port';
        id: string;
        startWorld: Point;
        origPlacement: NodePlacement;
        mergeKey: string;
      }
    | {
        mode: 'dragWireHandle';
        connectionId: string;
        segmentIndex: number;
        origWaypoints: Point[];
        basePath: Point[];
        mergeKey: string;
      }
  >({ mode: 'none' });

  // Compute routed paths for all connections
  const wirePaths = useMemo(() => {
    const map = new Map<string, Point[]>();
    const worldPorts = resolveAllWorldPorts(document);
    const conns = document.connections ?? [];
    const gridSize = document.view?.gridSize ?? DEFAULT_GRID_SIZE;
    const snap = document.view?.snapToGrid !== false;

    conns.forEach((conn, index) => {
      const connId = getConnectionId(conn, index);
      const custom = document.view?.wires[connId]?.waypoints;
      if (custom && custom.length >= 2) {
        map.set(connId, custom);
        return;
      }
      const fromWp = findWorldPortForEndpoint(worldPorts, conn.from);
      const toWp = findWorldPortForEndpoint(worldPorts, conn.to);
      if (!fromWp || !toWp) return;

      const exclude = new Set<string>([
        fromWp.resolved.ownerKind === 'projectPort'
          ? `port:${fromWp.resolved.port.portId}`
          : fromWp.resolved.ownerId,
        toWp.resolved.ownerKind === 'projectPort'
          ? `port:${toWp.resolved.port.portId}`
          : toWp.resolved.ownerId,
      ]);
      const obstacles = getDocumentObstacleRects(document, exclude);
      const routed = routeOrthogonalWire({
        start: fromWp.position,
        startSide: fromWp.side,
        end: toWp.position,
        endSide: toWp.side,
        obstacles,
        gridSize: snap ? gridSize : undefined,
      });
      map.set(connId, routed);
    });
    return map;
  }, [document]);

  // Determine net highlight set
  const activeNetIds = useMemo(() => {
    const set = new Set<string>();
    if (highlightedNetId) set.add(highlightedNetId);
    if (validation.circuit) {
      for (const id of selectedIds) {
        for (const net of validation.circuit.nets) {
          if (
            net.netId === id ||
            net.connectionIds.includes(id) ||
            net.terminals.some((t) => t.componentId === id)
          ) {
            set.add(net.netId);
          }
        }
      }
    }
    return set;
  }, [highlightedNetId, selectedIds, validation]);

  const latestRef = useRef({
    document,
    validation,
    selectedIds,
    wirePaths,
    activeNetIds,
    pendingWireStart,
    hoverPointWorld,
  });
  latestRef.current = {
    document,
    validation,
    selectedIds,
    wirePaths,
    activeNetIds,
    pendingWireStart,
    hoverPointWorld,
  };

  const draw = () => {
    rafRef.current = null;
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const { width, height } = sizeRef.current;
    if (width <= 0 || height <= 0) return;

    const dpr = typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1;
    const targetW = Math.max(1, Math.floor(width * dpr));
    const targetH = Math.max(1, Math.floor(height * dpr));
    if (canvas.width !== targetW || canvas.height !== targetH) {
      canvas.width = targetW;
      canvas.height = targetH;
    }

    const {
      document: doc,
      validation: val,
      selectedIds: selIds,
      wirePaths: wPaths,
      activeNetIds: netSet,
      pendingWireStart: wireStart,
      hoverPointWorld: hoverWorld,
    } = latestRef.current;

    const viewport = doc.view?.viewport ?? DEFAULT_VIEWPORT;
    const gridSize = doc.view?.gridSize ?? DEFAULT_GRID_SIZE;
    const selectedSet = new Set(selIds);
    const errorNodeSet = new Set([
      ...(val.circuit?.errorComponentIds ?? []),
      ...(val.control?.errorNodeIds ?? []),
    ]);
    const errorConnSet = new Set([
      ...(val.circuit?.errorConnectionIds ?? []),
      ...(val.control?.errorConnectionIds ?? []),
    ]);
    const loopNodeSet = new Set(val.control?.loopNodeIds ?? []);
    const loopEdgeSet = new Set(val.control?.loopEdgeIds ?? []);

    ctx.save();
    ctx.scale(dpr, dpr);

    // 1. Background
    ctx.fillStyle = COLORS.bg;
    ctx.fillRect(0, 0, width, height);

    ctx.save();
    ctx.translate(viewport.panX, viewport.panY);
    ctx.scale(viewport.zoom, viewport.zoom);

    // 2. World grid
    if (gridSize * viewport.zoom >= 6) {
      const topLeft = screenToWorld({ x: 0, y: 0 }, viewport);
      const botRight = screenToWorld({ x: width, y: height }, viewport);
      const startX = Math.floor(topLeft.x / gridSize) * gridSize;
      const startY = Math.floor(topLeft.y / gridSize) * gridSize;
      ctx.fillStyle = COLORS.gridDot;
      for (let gx = startX; gx <= botRight.x; gx += gridSize) {
        for (let gy = startY; gy <= botRight.y; gy += gridSize) {
          const isMajor = gx % (gridSize * 5) === 0 && gy % (gridSize * 5) === 0;
          if (isMajor) {
            ctx.fillStyle = COLORS.gridMajor;
            ctx.fillRect(gx - 1.5 / viewport.zoom, gy - 1.5 / viewport.zoom, 3 / viewport.zoom, 3 / viewport.zoom);
            ctx.fillStyle = COLORS.gridDot;
          } else {
            ctx.fillRect(gx - 0.8 / viewport.zoom, gy - 0.8 / viewport.zoom, 1.6 / viewport.zoom, 1.6 / viewport.zoom);
          }
        }
      }
    }

    const worldPorts = resolveAllWorldPorts(doc);
    const conns = doc.connections ?? [];

    // 3. Wires
    conns.forEach((conn, index) => {
      const connId = getConnectionId(conn, index);
      const pts = wPaths.get(connId);
      if (!pts || pts.length < 2) return;

      const fromWp = findWorldPortForEndpoint(worldPorts, conn.from);
      const kind: PortKind = fromWp?.resolved.port.kind ?? 'signal';
      const isSelected = selectedSet.has(connId);
      const isError = errorConnSet.has(connId);
      const isLoop = loopEdgeSet.has(connId);

      let isNetHighlighted = false;
      if (val.circuit && netSet.size > 0) {
        const net = val.circuit.nets.find((n) => n.connectionIds.includes(connId));
        if (net && netSet.has(net.netId)) isNetHighlighted = true;
      }

      ctx.save();
      ctx.lineJoin = 'round';
      ctx.lineCap = 'round';
      if (isLoop) {
        ctx.strokeStyle = COLORS.loop;
        ctx.lineWidth = 3;
        ctx.setLineDash([7, 4]);
      } else if (isError) {
        ctx.strokeStyle = COLORS.error;
        ctx.lineWidth = 2.6;
      } else if (isSelected || isNetHighlighted) {
        ctx.strokeStyle = isSelected ? COLORS.selected : COLORS.netHighlight;
        ctx.lineWidth = 2.8;
      } else {
        ctx.strokeStyle = portKindColor(kind);
        ctx.lineWidth = 1.9;
      }

      ctx.beginPath();
      ctx.moveTo(pts[0].x, pts[0].y);
      for (let i = 1; i < pts.length; i += 1) {
        ctx.lineTo(pts[i].x, pts[i].y);
      }
      ctx.stroke();
      ctx.restore();

      // Arrowhead for directed signal/trigger connections
      if (kind !== 'physical' && pts.length >= 2) {
        const pEnd = pts[pts.length - 1];
        const pPrev = pts[pts.length - 2];
        const angle = Math.atan2(pEnd.y - pPrev.y, pEnd.x - pPrev.x);
        ctx.save();
        ctx.fillStyle = isLoop ? COLORS.loop : isError ? COLORS.error : portKindColor(kind);
        ctx.translate(pEnd.x, pEnd.y);
        ctx.rotate(angle);
        ctx.beginPath();
        ctx.moveTo(0, 0);
        ctx.lineTo(-8, -3.5);
        ctx.lineTo(-8, 3.5);
        ctx.closePath();
        ctx.fill();
        ctx.restore();
      }

      // Segment midpoint handles when selected
      if (isSelected) {
        const handles = extractWireSegmentHandles(pts);
        for (const h of handles) {
          ctx.fillStyle = '#0f172a';
          ctx.strokeStyle = COLORS.selected;
          ctx.lineWidth = 1.5;
          ctx.beginPath();
          ctx.arc(h.midpoint.x, h.midpoint.y, 4.5, 0, Math.PI * 2);
          ctx.fill();
          ctx.stroke();
        }
      }
    });

    // 4. Live pending wire preview
    if (wireStart && hoverWorld) {
      const previewPts = routeOrthogonalWire({
        start: wireStart.position,
        startSide: wireStart.side,
        end: hoverWorld,
        obstacles: getDocumentObstacleRects(doc),
        gridSize,
      });
      if (previewPts.length >= 2) {
        ctx.save();
        ctx.strokeStyle = '#7dd3fc';
        ctx.lineWidth = 1.8;
        ctx.setLineDash([5, 4]);
        ctx.beginPath();
        ctx.moveTo(previewPts[0].x, previewPts[0].y);
        for (let i = 1; i < previewPts.length; i += 1) {
          ctx.lineTo(previewPts[i].x, previewPts[i].y);
        }
        ctx.stroke();
        ctx.restore();
      }
    }

    // 5. Components
    for (const comp of doc.components ?? []) {
      const placement = resolveNodePlacement(doc, 'component', comp.id);
      const size = getComponentSize(comp);
      const rect = getNodeBoundingRect(placement, size);
      const isSelected = selectedSet.has(comp.id);
      const isError = errorNodeSet.has(comp.id);
      const isLoop = loopNodeSet.has(comp.id);
      const isCBlock = comp.type === 'CBlock';

      ctx.save();
      drawRoundedRect(ctx, rect.x, rect.y, rect.width, rect.height, 7);
      ctx.fillStyle = isCBlock ? COLORS.cblockBg : COLORS.panel;
      ctx.fill();

      ctx.lineWidth = isSelected || isError || isLoop ? 2.2 : 1.3;
      ctx.strokeStyle = isError
        ? COLORS.error
        : isLoop
          ? COLORS.loop
          : isSelected
            ? COLORS.selected
            : isCBlock
              ? COLORS.cblockBorder
              : COLORS.panelBorder;
      if (isLoop) ctx.setLineDash([6, 3]);
      ctx.stroke();
      ctx.setLineDash([]);

      // Draw glyph for circuit elements or header label for control blocks
      if (doc.kind === 'circuit') {
        drawCircuitGlyph(ctx, comp, placement.x, placement.y - 4);
      }

      // Component ID & type label
      ctx.fillStyle = COLORS.text;
      ctx.font = 'bold 11px ui-monospace, Consolas, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'top';
      ctx.fillText(comp.id, placement.x, rect.y + 6);

      ctx.fillStyle = isCBlock ? '#c4b5fd' : COLORS.muted;
      ctx.font = '10px Segoe UI, sans-serif';
      ctx.textBaseline = 'bottom';
      const subtitle = isCBlock
        ? `C-Block: ${comp.cblock?.blockName ?? comp.id}`
        : comp.value !== undefined
          ? `${comp.type} (${comp.value})`
          : comp.type;
      ctx.fillText(subtitle, placement.x, rect.y + rect.height - 5);

      // Multi-rate clock badge in control domain
      const badges = val.control?.nodeClockBadges[comp.id];
      if (badges && badges.length > 0) {
        drawClockBadge(ctx, rect.x + rect.width - 4, rect.y - 8, badges[0]);
      }

      ctx.restore();
    }

    // 6. Sub-project Instances
    for (const inst of doc.instances ?? []) {
      const placement = resolveNodePlacement(doc, 'instance', inst.instanceId);
      const rect = getNodeBoundingRect(placement, getInstanceSize(inst));
      const isSelected = selectedSet.has(inst.instanceId);
      const isError = errorNodeSet.has(inst.instanceId);
      const isLoop = loopNodeSet.has(inst.instanceId);

      ctx.save();
      drawRoundedRect(ctx, rect.x, rect.y, rect.width, rect.height, 8);
      ctx.fillStyle = COLORS.instanceBg;
      ctx.fill();
      ctx.lineWidth = isSelected || isError ? 2.4 : 1.8;
      ctx.strokeStyle = isError
        ? COLORS.error
        : isLoop
          ? COLORS.loop
          : isSelected
            ? COLORS.selected
            : COLORS.instanceBorder;
      ctx.stroke();

      // Inner sub-module frame
      drawRoundedRect(ctx, rect.x + 4, rect.y + 4, rect.width - 8, rect.height - 8, 5);
      ctx.strokeStyle = '#1e3a5f';
      ctx.lineWidth = 1;
      ctx.stroke();

      ctx.fillStyle = '#7dd3fc';
      ctx.font = 'bold 11px ui-monospace, Consolas, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'top';
      ctx.fillText(inst.instanceId, placement.x, rect.y + 10);

      ctx.fillStyle = COLORS.text;
      ctx.font = '10px Segoe UI, sans-serif';
      ctx.fillText(`→ ${inst.targetProjectId}`, placement.x, rect.y + 26);

      ctx.fillStyle = COLORS.muted;
      ctx.font = '10px ui-monospace, Consolas, monospace';
      const ovCount = Object.keys(inst.overrides ?? {}).length;
      ctx.fillText(
        `${inst.fidelity ?? 'L1'} · ${ovCount} ovr`,
        placement.x,
        rect.y + rect.height - 20,
      );

      const badges = val.control?.nodeClockBadges[inst.instanceId];
      if (badges && badges.length > 0) {
        drawClockBadge(ctx, rect.x + rect.width - 4, rect.y - 8, badges[0]);
      }

      ctx.restore();
    }

    // 7. Project Boundary Ports
    for (const p of doc.ports ?? []) {
      const placement = resolveNodePlacement(doc, 'port', p.portId);
      const rect = getNodeBoundingRect(placement, getProjectPortSize());
      const isSelected = selectedSet.has(`port:${p.portId}`);

      ctx.save();
      drawRoundedRect(ctx, rect.x, rect.y, rect.width, rect.height, 14);
      ctx.fillStyle = '#162032';
      ctx.fill();
      ctx.strokeStyle = isSelected ? COLORS.selected : portKindColor(p.kind);
      ctx.lineWidth = isSelected ? 2 : 1.3;
      ctx.stroke();

      ctx.fillStyle = COLORS.text;
      ctx.font = 'bold 10px ui-monospace, Consolas, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(p.portId, placement.x, placement.y);
      ctx.restore();
    }

    // 8. Port Pins
    for (const wp of worldPorts) {
      const isStart =
        wireStart &&
        wireStart.resolved.ownerId === wp.resolved.ownerId &&
        wireStart.resolved.port.portId === wp.resolved.port.portId;
      ctx.save();
      ctx.fillStyle = isStart ? COLORS.selected : portKindColor(wp.resolved.port.kind);
      ctx.strokeStyle = '#0b1018';
      ctx.lineWidth = 1.4;
      ctx.beginPath();
      ctx.arc(wp.position.x, wp.position.y, isStart ? 5.5 : 4.2, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();

      // Port label inside/adjacent
      ctx.fillStyle = COLORS.muted;
      ctx.font = '9px ui-monospace, Consolas, monospace';
      ctx.textBaseline = 'middle';
      if (wp.resolved.ownerKind !== 'projectPort') {
        if (wp.side === 'left') {
          ctx.textAlign = 'left';
          ctx.fillText(wp.resolved.port.portId, wp.position.x + 7, wp.position.y);
        } else if (wp.side === 'right') {
          ctx.textAlign = 'right';
          ctx.fillText(wp.resolved.port.portId, wp.position.x - 7, wp.position.y);
        }
      }
      ctx.restore();
    }

    ctx.restore(); // end world transform

    // 9. Algebraic loop overlay banner (screen space)
    if (val.control && val.control.algebraicLoops.length > 0) {
      const loopsText = val.control.algebraicLoops
        .map((l) => `${l.cyclePath.join(' -> ')}${l.hasIsr ? ' [ISR]' : l.singular ? ' [SINGULAR]' : ''}`)
        .join(' | ');
      ctx.fillStyle = 'rgba(127, 29, 29, 0.88)';
      ctx.fillRect(12, 12, Math.min(width - 24, 580), 26);
      ctx.strokeStyle = COLORS.loop;
      ctx.lineWidth = 1;
      ctx.strokeRect(12, 12, Math.min(width - 24, 580), 26);
      ctx.fillStyle = '#fecdd3';
      ctx.font = 'bold 11px ui-monospace, Consolas, monospace';
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(`Algebraic Loop: ${loopsText}`, 20, 25);
    }

    ctx.restore();
  };

  const scheduleDraw = () => {
    if (rafRef.current !== null) return;
    rafRef.current = requestAnimationFrame(draw);
  };

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const updateSize = () => {
      const rect = el.getBoundingClientRect();
      sizeRef.current = {
        width: Math.max(120, Math.floor(rect.width)),
        height: Math.max(120, Math.floor(rect.height)),
      };
      scheduleDraw();
    };
    updateSize();
    const ro = new ResizeObserver(updateSize);
    ro.observe(el);
    return () => {
      ro.disconnect();
      if (rafRef.current !== null) {
        cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    scheduleDraw();
  }, [document, validation, selectedIds, pendingWireStart, hoverPointWorld, highlightedNetId]);

  const toWorldFromPointer = (e: React.MouseEvent | React.PointerEvent): Point => {
    const canvas = canvasRef.current;
    if (!canvas) return { x: 0, y: 0 };
    const rect = canvas.getBoundingClientRect();
    const viewport = document.view?.viewport ?? DEFAULT_VIEWPORT;
    return screenToWorld({ x: e.clientX - rect.left, y: e.clientY - rect.top }, viewport);
  };

  const handleWheel: React.WheelEventHandler<HTMLCanvasElement> = (e) => {
    e.preventDefault();
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const sx = e.clientX - rect.left;
    const sy = e.clientY - rect.top;
    const viewport = document.view?.viewport ?? DEFAULT_VIEWPORT;
    const factor = e.deltaY < 0 ? 1.15 : 1 / 1.15;
    const nextZoom = Math.max(0.2, Math.min(4, viewport.zoom * factor));
    const worldX = (sx - viewport.panX) / viewport.zoom;
    const worldY = (sy - viewport.panY) / viewport.zoom;
    const nextViewport: ViewportState = {
      panX: sx - worldX * nextZoom,
      panY: sy - worldY * nextZoom,
      zoom: nextZoom,
    };
    onExecuteCommand(createSetViewportCommand(viewport, nextViewport));
  };

  const handlePointerDown: React.PointerEventHandler<HTMLCanvasElement> = (e) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const screenPt: Point = { x: e.clientX - rect.left, y: e.clientY - rect.top };
    const viewport = document.view?.viewport ?? DEFAULT_VIEWPORT;
    const worldPt = screenToWorld(screenPt, viewport);
    const gridSize = document.view?.gridSize ?? DEFAULT_GRID_SIZE;
    const snap = document.view?.snapToGrid !== false;

    // Middle mouse or Alt+click -> Pan
    if (e.button === 1 || e.altKey) {
      dragRef.current = { mode: 'pan', startScreen: screenPt, startViewport: { ...viewport } };
      canvas.setPointerCapture(e.pointerId);
      return;
    }

    // Placement mode
    if (activePlacementType && !readOnly) {
      const snapped = snap ? snapPointToGrid(worldPt, gridSize) : worldPt;
      onPlaceComponent?.(activePlacementType, snapped);
      return;
    }

    // Check selected wire handles first
    for (const selId of selectedIds) {
      const pts = wirePaths.get(selId);
      if (!pts) continue;
      const handles = extractWireSegmentHandles(pts);
      for (const h of handles) {
        if (Math.hypot(worldPt.x - h.midpoint.x, worldPt.y - h.midpoint.y) <= 8) {
          dragRef.current = {
            mode: 'dragWireHandle',
            connectionId: selId,
            segmentIndex: h.segmentIndex,
            origWaypoints: [...(document.view?.wires[selId]?.waypoints ?? pts)],
            basePath: [...pts],
            mergeKey: `wire:${selId}:${h.segmentIndex}`,
          };
          canvas.setPointerCapture(e.pointerId);
          return;
        }
      }
    }

    const hit = hitTestDocument(document, worldPt, wirePaths);

    if (hit.kind === 'port') {
      if (readOnly) return;
      if (!pendingWireStart) {
        setPendingWireStart(hit.port);
        setHoverPointWorld(worldPt);
      } else if (
        pendingWireStart.resolved.ownerId !== hit.port.resolved.ownerId ||
        pendingWireStart.resolved.port.portId !== hit.port.resolved.port.portId
      ) {
        const fromEp =
          pendingWireStart.resolved.ownerKind === 'projectPort'
            ? { instanceId: 'self', portId: pendingWireStart.resolved.port.portId }
            : {
                instanceId: pendingWireStart.resolved.ownerId,
                portId: pendingWireStart.resolved.port.portId,
              };
        const toEp =
          hit.port.resolved.ownerKind === 'projectPort'
            ? { instanceId: 'self', portId: hit.port.resolved.port.portId }
            : {
                instanceId: hit.port.resolved.ownerId,
                portId: hit.port.resolved.port.portId,
              };
        onExecuteCommand(createAddConnectionCommand({ from: fromEp, to: toEp }));
        setPendingWireStart(null);
        setHoverPointWorld(null);
      } else {
        setPendingWireStart(null);
        setHoverPointWorld(null);
      }
      return;
    }

    if (pendingWireStart) {
      setPendingWireStart(null);
      setHoverPointWorld(null);
    }

    if (hit.kind === 'component' || hit.kind === 'instance' || hit.kind === 'projectPort') {
      const selKey = hit.kind === 'projectPort' ? `port:${hit.portId}` : hit.id;
      const nextSel = e.shiftKey
        ? selectedIds.includes(selKey)
          ? selectedIds.filter((x) => x !== selKey)
          : [...selectedIds, selKey]
        : [selKey];
      onSelectionChange?.(nextSel);

      const ownerKind = hit.kind === 'projectPort' ? 'port' : hit.kind;
      const nodeId = hit.kind === 'projectPort' ? hit.portId : hit.id;
      const origPlacement = resolveNodePlacement(document, ownerKind, nodeId);
      dragRef.current = {
        mode: 'moveNode',
        ownerKind,
        id: nodeId,
        startWorld: worldPt,
        origPlacement,
        mergeKey: `move:${ownerKind}:${nodeId}:${Date.now()}`,
      };
      canvas.setPointerCapture(e.pointerId);
      return;
    }

    if (hit.kind === 'wire') {
      onSelectionChange?.([hit.connectionId]);
      return;
    }

    onSelectionChange?.([]);
    dragRef.current = { mode: 'pan', startScreen: screenPt, startViewport: { ...viewport } };
    canvas.setPointerCapture(e.pointerId);
  };

  const handlePointerMove: React.PointerEventHandler<HTMLCanvasElement> = (e) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const screenPt: Point = { x: e.clientX - rect.left, y: e.clientY - rect.top };

    if (pendingWireStart) {
      setHoverPointWorld(toWorldFromPointer(e));
    }

    const drag = dragRef.current;
    if (drag.mode === 'none') return;

    if (drag.mode === 'pan') {
      const dx = screenPt.x - drag.startScreen.x;
      const dy = screenPt.y - drag.startScreen.y;
      onExecuteCommand(
        createSetViewportCommand(drag.startViewport, {
          ...drag.startViewport,
          panX: drag.startViewport.panX + dx,
          panY: drag.startViewport.panY + dy,
        }),
      );
      return;
    }

    const viewport = document.view?.viewport ?? DEFAULT_VIEWPORT;
    const worldPt = screenToWorld(screenPt, viewport);
    const gridSize = document.view?.gridSize ?? DEFAULT_GRID_SIZE;
    const snap = document.view?.snapToGrid !== false;

    if (drag.mode === 'moveNode') {
      const dx = worldPt.x - drag.startWorld.x;
      const dy = worldPt.y - drag.startWorld.y;
      const rawPos = { x: drag.origPlacement.x + dx, y: drag.origPlacement.y + dy };
      const finalPos = snap ? snapPointToGrid(rawPos, gridSize) : rawPos;
      onExecuteCommand(
        createMoveNodeCommand(
          drag.ownerKind,
          drag.id,
          drag.origPlacement,
          { ...drag.origPlacement, x: finalPos.x, y: finalPos.y },
          drag.mergeKey,
        ),
      );
      return;
    }

    if (drag.mode === 'dragWireHandle') {
      const updatedPath = dragWireSegmentHandle(
        drag.basePath,
        drag.segmentIndex,
        worldPt,
        snap ? gridSize : undefined,
      );
      onExecuteCommand(
        createSetWireWaypointsCommand(
          drag.connectionId,
          drag.origWaypoints,
          updatedPath,
          drag.mergeKey,
        ),
      );
    }
  };

  const handlePointerUp: React.PointerEventHandler<HTMLCanvasElement> = (e) => {
    if (dragRef.current.mode !== 'none') {
      dragRef.current = { mode: 'none' };
      try {
        canvasRef.current?.releasePointerCapture(e.pointerId);
      } catch {
        // ignore
      }
    }
  };

  const handleDoubleClick: React.MouseEventHandler<HTMLCanvasElement> = (e) => {
    const worldPt = toWorldFromPointer(e);
    const hit = hitTestDocument(document, worldPt, wirePaths);
    if (hit.kind === 'instance') {
      const inst = (document.instances ?? []).find((i) => i.instanceId === hit.id);
      if (inst) onOpenPeerInstance?.(inst);
      return;
    }
    if (hit.kind === 'component') {
      const comp = (document.components ?? []).find((c) => c.id === hit.id);
      if (!comp) return;
      if (comp.type === 'CBlock') {
        onOpenCBlock?.(comp);
      } else {
        onDoubleClickComponent?.(comp);
      }
    }
  };

  const handleKeyDown: React.KeyboardEventHandler<HTMLDivElement> = (e) => {
    if (e.key === 'Escape' && pendingWireStart) {
      setPendingWireStart(null);
      setHoverPointWorld(null);
      return;
    }
    if ((e.key === 'r' || e.key === 'R') && selectedIds.length === 1) {
      const id = selectedIds[0];
      if (id.startsWith('port:')) {
        onExecuteCommand(createRotateNodeCommand('port', id.slice(5)));
      } else if ((document.instances ?? []).some((i) => i.instanceId === id)) {
        onExecuteCommand(createRotateNodeCommand('instance', id));
      } else if ((document.components ?? []).some((c) => c.id === id)) {
        onExecuteCommand(createRotateNodeCommand('component', id));
      }
      return;
    }
    if ((e.key === 'Delete' || e.key === 'Backspace') && !readOnly && selectedIds.length > 0) {
      for (const id of selectedIds) {
        if ((document.components ?? []).some((c) => c.id === id)) {
          onExecuteCommand(createRemoveComponentCommand(id));
        } else if (wirePaths.has(id)) {
          onExecuteCommand(createRemoveConnectionCommand(id));
        }
      }
      onSelectionChange?.([]);
    }
  };

  return (
    <div
      ref={containerRef}
      tabIndex={0}
      onKeyDown={handleKeyDown}
      style={{
        position: 'relative',
        width: '100%',
        height: '100%',
        outline: 'none',
        overflow: 'hidden',
        background: COLORS.bg,
      }}
    >
      <canvas
        ref={canvasRef}
        onWheel={handleWheel}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onDoubleClick={handleDoubleClick}
        style={{
          display: 'block',
          width: '100%',
          height: '100%',
          cursor: activePlacementType
            ? 'crosshair'
            : pendingWireStart
              ? 'crosshair'
              : 'default',
        }}
      />
    </div>
  );
};

function drawClockBadge(
  ctx: CanvasRenderingContext2D,
  rightX: number,
  topY: number,
  badge: ClockBadgeInfo,
): void {
  ctx.save();
  ctx.font = 'bold 9px ui-monospace, Consolas, monospace';
  const textW = ctx.measureText(badge.label).width;
  const pillW = textW + 10;
  const pillH = 15;
  const x = rightX - pillW;
  const y = topY;

  drawRoundedRect(ctx, x, y, pillW, pillH, 4);
  ctx.fillStyle = '#09101a';
  ctx.fill();
  ctx.strokeStyle = badge.color;
  ctx.lineWidth = 1;
  ctx.stroke();

  ctx.fillStyle = badge.color;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(badge.label, x + pillW / 2, y + pillH / 2);
  ctx.restore();
}

// Keep unused imports referenced cleanly if needed by consumers
export type { Point, PortDecl, PortSide, Rect };
export { distancePointToSegment, getNodeBoundingRect, worldToScreen };
