import React, { useEffect, useMemo, useRef, useState } from 'react';
import { isBuckPwm } from './buckView.js';
import { buildCircuitScene, fitDiagram } from './circuitScene.js';
import { drawNetLayer, drawPartLabel, hasCircuitGlyph } from './electricalSymbols.js';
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
  COMPONENT_DRAG_TYPE,
  getComponentSize,
  getComponentTypeDescriptor,
  getInstanceSize,
  getProjectPortSize,
  isLocalSignalBlock,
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
import { buildScopeWiring, endpoint } from './scopeWiring.js';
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
  shortcutsDisabled?: boolean;
  activePlacementType?: string | null;
  highlightedNetId?: string | null;
  onExecuteCommand: (command: CanvasCommand) => void;
  onSelectionChange?: (selectedIds: string[]) => void;
  onPlaceComponent?: (type: string, worldPoint: Point) => void;
  /** 统一编辑入口；未提供时才使用下方按类型区分的双击回调。 */
  onEditNode?: (id: string) => void;
  onEditPwm?: () => void;
  onOpenPeerInstance?: (instance: InstanceDecl) => void;
  onOpenCBlock?: (component: ComponentDecl) => void;
  onDoubleClickComponent?: (component: ComponentDecl) => void;
  onHoverDiagnostic?: (diagnostic: CanvasDiagnostic | null) => void;
}

const COLORS = {
  bg: '#ffffff',
  gridDot: '#d7e0ec',
  gridMajor: '#b9c8db',
  selected: '#1262e1',
  selectedFill: '#edf5ff',
  error: '#cc3232',
  loop: '#b92655',
  wireSignal: '#395f86',
  wireTrigger: '#7050a4',
  wirePhysical: '#2a4057',
  text: '#20354d',
  muted: '#4f647d',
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
  placement: NodePlacement,
): void {
  ctx.save();
  ctx.translate(placement.x, placement.y);
  ctx.rotate((placement.rotation ?? 0) * Math.PI / 180);
  ctx.strokeStyle = COLORS.text;
  ctx.lineWidth = 1.85;
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  const size = getComponentSize(comp);
  const x = size.width / 2, y = size.height / 2;
  const line = (x1: number, y1: number, x2: number, y2: number) => {
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.lineTo(x2, y2);
    ctx.stroke();
  };
  const t = comp.type;
  if (t === 'Voltage' || t === 'Current' || t === 'VCVS' || t === 'VCCS' || t === 'ControlledSource') {
    line(0, -y, 0, -16);
    line(0, y, 0, 16);
    if (t === 'VCVS' || t === 'VCCS' || t === 'ControlledSource') {
      line(-x, 0, -16, 0);
      ctx.beginPath();
      ctx.moveTo(0, -16);
      ctx.lineTo(16, 0);
      ctx.lineTo(0, 16);
      ctx.lineTo(-16, 0);
      ctx.closePath();
      ctx.stroke();
    } else {
      ctx.beginPath();
      ctx.arc(0, 0, 16, 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.lineWidth = 1.6;
    if (t === 'Current' || t === 'VCCS') {
      line(0, -8, 0, 8);
      line(-4, 3, 0, 8);
      line(4, 3, 0, 8);
    } else {
      line(-4, -6, 4, -6);
      line(0, -10, 0, -2);
      line(-4, 6, 4, 6);
    }
  } else if (t === 'R') {
    line(-x, 0, -22, 0);
    line(x, 0, 22, 0);
    ctx.beginPath();
    ctx.moveTo(-22, 0);
    for (let i = 0; i < 6; i++) ctx.lineTo(-15 + i * 6, i % 2 ? 6 : -6);
    ctx.lineTo(22, 0);
    ctx.stroke();
  } else if (t === 'L') {
    line(-x, 0, -24, 0);
    line(x, 0, 24, 0);
    ctx.beginPath();
    for (let k = -2; k < 2; k += 1) {
      ctx.arc(k * 12 + 6, 0, 6, Math.PI, 0, false);
    }
    ctx.stroke();
  } else if (t === 'C') {
    line(0, -y, 0, -4);
    line(0, y, 0, 4);
    line(-14, -4, 14, -4);
    line(-14, 4, 14, 4);
  } else if (t === 'Diode') {
    line(-x, 0, -10, 0);
    line(x, 0, 8, 0);
    ctx.beginPath();
    ctx.moveTo(-10, -9);
    ctx.lineTo(8, 0);
    ctx.lineTo(-10, 9);
    ctx.closePath();
    ctx.stroke();
    line(8, -9, 8, 9);
  } else if (t === 'Ground') {
    line(0, -y, 0, 0);
    line(-14, 0, 14, 0);
    line(-9, 5, 9, 5);
    line(-4, 10, 4, 10);
  } else if (t === 'Switch' || t === 'MOSFET') {
    line(-x, 0, -14, 0);
    line(x, 0, 14, 0);
    if (t === 'Switch') {
      line(-14, 0, 12, -14);
      for (const vx of [-14, 14]) {
        ctx.beginPath();
        ctx.arc(vx, 0, 2.7, 0, Math.PI * 2);
        ctx.fillStyle = COLORS.text;
        ctx.fill();
      }
      ctx.setLineDash([3, 4]);
      ctx.strokeStyle = COLORS.wireSignal;
      line(0, y, 0, -5);
    } else {
      line(-14, 0, -14, 6);
      line(14, 0, 14, 6);
      for (const vx of [-14, 0, 14]) line(vx - 4, 6, vx + 4, 6);
      line(-16, 11, 16, 11);
      line(0, y, 0, 11);
    }
  }
  ctx.restore();
  drawPartLabel(ctx, comp, placement, COLORS);
}

// 波形和运算符均按局部坐标绘制，不改变模型尺寸、端子和布线路径。
function trace(ctx: CanvasRenderingContext2D, ...points: [number, number][]) {
  ctx.beginPath();
  ctx.moveTo(...points[0]);
  for (let i = 1; i < points.length; i++) ctx.lineTo(...points[i]);
  ctx.stroke();
}

function drawFunction(ctx: CanvasRenderingContext2D, type: string) {
  const line = (...points: [number, number][]) => trace(ctx, ...points);
  const label = (text: string, size = 19, x = 0, y = 0) => {
    ctx.font = `600 ${size}px "Segoe UI", sans-serif`;
    ctx.fillText(text, x, y, 56);
  };
  ctx.lineWidth = 2;
  switch (type) {
    case 'Constant': line([-23, -4], [23, -4]); break;
    case 'Step': line([-23, 11], [-6, 11], [-6, -11], [23, -11]); break;
    case 'Ramp': line([-23, 12], [-13, 12], [23, -12]); break;
    case 'SineWave':
      ctx.beginPath();
      for (let i = 0; i <= 48; i++) ctx.lineTo(i - 24, -12 * Math.sin(i * Math.PI / 24));
      ctx.stroke();
      break;
    case 'PulseGenerator': case 'ClockSource':
      line([-24, 11], [-19, 11], [-19, -11], [-7, -11], [-7, 11], [5, 11], [5, -11], [17, -11], [17, 11], [24, 11]);
      break;
    case 'TriangleWave': line([-24, 11], [-12, -11], [0, 11], [12, -11], [24, 11]); break;
    case 'Sawtooth': line([-24, 11], [0, -11], [0, 11], [24, -11], [24, 11]); break;
    case 'Clock':
      ctx.beginPath();
      ctx.arc(0, 0, 15, 0, Math.PI * 2);
      ctx.stroke();
      line([0, -10], [0, 0], [7, 4]);
      break;
    case 'PI': case 'PID':
      label(type, 17, 0, -9);
      line([-22, 14], [-14, 14], [-14, 7], [22, 1]);
      break;
    case 'TransferFn':
      label('N(s)', 14, 0, -11);
      line([-22, 0], [22, 0]);
      label('D(s)', 14, 0, 11);
      break;
    case 'StateSpace':
      line([-16, -17], [-21, -17], [-21, 17], [-16, 17]);
      line([16, -17], [21, -17], [21, 17], [16, 17]);
      label('A  B', 14, 0, -8);
      label('C  D', 14, 0, 8);
      break;
    case 'BuckAveragePlant':
      line([-29, -9], [-21, -9], [-10, -16]);
      line([-8, -9], [-4, -9]);
      ctx.beginPath();
      for (const x of [0, 8, 16]) ctx.arc(x, -9, 4, Math.PI, 0);
      ctx.stroke();
      line([20, -9], [30, -9]);
      line([24, -9], [24, 2]);
      line([18, 2], [30, 2]);
      line([18, 7], [30, 7]);
      line([24, 7], [24, 16], [-29, 16]);
      break;
    case 'UnitDelay': label('z⁻¹', 22); break;
    case 'Hold': case 'ZOH': case 'ADC':
      line([-22, 12], [-11, 12], [-11, 4], [0, 4], [0, -4], [11, -4], [11, -12], [22, -12]);
      if (type === 'ADC') label('ADC', 11, 15, 11);
      break;
    case 'CBlock': label('{ C }', 20); break;
    case 'PWM':
      line([-24, 11], [-22, 11], [-22, -11], [-18, -11], [-18, 11], [-8, 11], [-8, -11], [0, -11], [0, 11], [7, 11], [7, -11], [21, -11], [21, 11], [24, 11]);
      break;
    case 'Saturation': line([-23, 11], [-11, 11], [11, -11], [23, -11]); break;
    case 'MeasurementProbe':
      ctx.beginPath();
      ctx.arc(0, 0, 16, 0, Math.PI * 2);
      ctx.stroke();
      label('V', 17);
      break;
    case 'Sum': label('Σ'); break;
    case 'Comparator': label('>'); break;
    case 'Gain': label('K'); break;
    case 'ISR': label('ISR'); break;
    default: label('ƒ(x)');
  }
}

function drawControlGlyph(ctx: CanvasRenderingContext2D, comp: ComponentDecl, pos: NodePlacement,
  size: { width: number; height: number }) {
  const x = size.width / 2, y = size.height / 2;
  const angle = (pos.rotation ?? 0) * Math.PI / 180;
  ctx.translate(pos.x, pos.y);
  ctx.rotate(angle);
  ctx.lineJoin = ctx.lineCap = 'round';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  const triangle = !comp.ports?.length && (comp.type === 'Gain' || comp.type === 'Comparator');
  const sum = !comp.ports?.length && comp.type === 'Sum';
  if (triangle) {
    ctx.beginPath();
    ctx.moveTo(-x, -y);
    ctx.lineTo(x, 0);
    ctx.lineTo(-x, y);
    ctx.closePath();
  } else if (sum) {
    // 两个输入端在圆外，需从实际引脚补至圆周。
    const offset = y * 0.36;
    const edge = -Math.sqrt(x * x - offset * offset);
    for (const v of [-offset, offset]) trace(ctx, [-x, v], [edge, v]);
    ctx.beginPath();
    ctx.arc(0, 0, x, 0, Math.PI * 2);
  } else {
    drawRoundedRect(ctx, -x, -y, size.width, size.height, 2);
  }
  ctx.fill();
  ctx.stroke();
  ctx.setLineDash([]);
  ctx.fillStyle = ctx.strokeStyle;
  if (comp.type === 'Scope') {
    for (let i = 0; i < 4; i++) {
      ctx.save();
      ctx.translate(-x + 13, (i - 1.5) * size.height / 4);
      ctx.rotate(-angle);
      ctx.font = '600 12px "Segoe UI", sans-serif';
      ctx.fillText(String(i + 1), 0, 0);
      ctx.restore();
    }
    ctx.translate(8, 0);
    ctx.rotate(-angle);
    drawRoundedRect(ctx, -37, -31, 74, 52, 5);
    ctx.fillStyle = '#152f4b';
    ctx.fill();
    ctx.strokeStyle = '#33516b';
    ctx.lineWidth = 1;
    for (const u of [-20, 0, 20]) trace(ctx, [u, -30], [u, 20]);
    for (const v of [-17, -5, 7]) trace(ctx, [-36, v], [36, v]);
    ctx.strokeStyle = '#66efd1';
    ctx.lineWidth = 2;
    trace(ctx, [-31, -4], [-21, -4], [-14, -21], [-4, 11], [5, -12], [10, -4], [31, -4]);
    ctx.strokeStyle = COLORS.text;
    trace(ctx, [0, 21], [0, 28]);
    trace(ctx, [-15, 28], [15, 28]);
    return;
  }
  const probe = !comp.ports?.length && comp.type === 'MeasurementProbe';
  if (sum || probe || (triangle && comp.type === 'Comparator')) {
    const weights = comp.weights as Record<string, number> | undefined;
    const signs = Array.isArray(comp.signs) ? comp.signs : [];
    ctx.font = 'bold 15px "Segoe UI", sans-serif';
    for (const i of [0, 1]) {
      const negative = sum ? (weights?.[`in${i + 1}`] ?? signs[i]) < 0 : i === 1;
      ctx.save();
      ctx.translate(-x + 15, (i ? 1 : -1) * y * (probe ? 0.34 : 0.36));
      ctx.rotate(-angle);
      ctx.fillText(negative ? '−' : '+', 0, 0);
      ctx.restore();
    }
  }
  if (triangle) ctx.translate(-x / 3, 0);
  ctx.rotate(-angle);
  if (triangle || sum) {
    const gain = typeof comp.gain === 'number' ? String(+comp.gain.toPrecision(4)) : 'K';
    ctx.font = '600 18px "Segoe UI", sans-serif';
    ctx.fillText(sum ? 'Σ' : comp.type === 'Comparator' ? '>' : gain, 0, 0, triangle ? 32 : 18);
  } else {
    drawFunction(ctx, comp.type);
  }
}

export const SchematicCanvas: React.FC<SchematicCanvasProps> = ({
  document,
  validation: externalValidation,
  selectedIds = [],
  readOnly = false,
  shortcutsDisabled = false,
  activePlacementType = null,
  highlightedNetId = null,
  onExecuteCommand,
  onSelectionChange,
  onPlaceComponent,
  onEditNode,
  onEditPwm,
  onOpenPeerInstance,
  onOpenCBlock,
  onDoubleClickComponent,
}) => {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const pwmRef = useRef<HTMLButtonElement | null>(null);
  const rafRef = useRef<number | null>(null);
  const sizeRef = useRef<{ width: number; height: number }>({ width: 900, height: 600 });
  const [zoomPercent, setZoomPercent] = useState(100);
  // 首次构图后保留边界，避免拖动元件时画布追随鼠标漂移。
  const frameRef = useRef<{ key: string; rects: Rect[] } | null>(null);
  const viewportFor = (doc: SchematicDocument): ViewportState => {
    const viewport = doc.view?.viewport ?? DEFAULT_VIEWPORT;
    if (viewport.zoom !== 1 || viewport.panX || viewport.panY) return viewport;
    const key = `${doc.kind}:${doc.projectId}`;
    if (frameRef.current?.key !== key) {
      const rects = getDocumentObstacleRects(doc);
      // 包括拖动过的折线、派生母线与接地，避免适应视图时只看见元件。
      const { wirePaths, scene } = latestRef.current;
      let left = Infinity, right = -Infinity, top = Infinity, bottom = -Infinity;
      const includePath = (path: Point[]) => {
        for (const { x, y } of path) {
          left = Math.min(left, x);
          right = Math.max(right, x);
          top = Math.min(top, y);
          bottom = Math.max(bottom, y);
        }
      };
      wirePaths.forEach(includePath);
      scene?.signals.forEach(s => includePath(s.path));
      scene?.networks.forEach(net => {
        net.branches.forEach(includePath);
        if (net.ground) rects.push({ ...net.ground, width: 0, height: 34 });
      });
      if (left <= right) rects.push({ x: left, y: top, width: right - left, height: bottom - top });
      frameRef.current = { key, rects };
    }
    // 为右下角的视图工具保留空间，防止遮住最下方的端子与标号。
    const { width, height } = sizeRef.current;
    return fitDiagram(frameRef.current.rects, width, height - 44);
  };

  const validation = useMemo(
    () => externalValidation ?? validateSchematic(document),
    [document, externalValidation],
  );

  const [pendingWireStart, setPendingWireStart] = useState<WorldPortInfo | null>(null);
  const [wireError, setWireError] = useState('');
  const [hoverPointWorld, setHoverPointWorld] = useState<Point | null>(null);
  const [hoverPort, setHoverPort] = useState<WorldPortInfo | null>(null);

  const dragRef = useRef<
    | { mode: 'none' }
    | { mode: 'pan'; startScreen: Point; startViewport: ViewportState; original: ViewportState }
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

  const worldPorts = useMemo(() => resolveAllWorldPorts(document), [document]);
  // Compute routed paths for all connections
  const basePaths = useMemo(() => {
    const map = new Map<string, Point[]>();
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
  }, [document, worldPorts]);

  const scene = useMemo(() => validation.circuit
    ? buildCircuitScene(document, validation.circuit, worldPorts, basePaths)
    : undefined, [document, validation.circuit, worldPorts, basePaths]);
  const wiring = useMemo(() => buildScopeWiring(document, worldPorts, basePaths, scene),
    [document, worldPorts, basePaths, scene]);
  const { wirePaths } = wiring;
  const buck = document.kind === 'circuit' ? document.components?.find(isBuckPwm) : undefined;
  const legacyPwm = scene?.signals.find(s => s.pwm);
  const pwm = buck ? {
    position: resolveNodePlacement(document, 'component', buck.id),
    label: typeof buck.switchFrequency === 'number' ? `PWM · ${buck.switchFrequency / 1000} kHz` : 'PWM',
  } : legacyPwm && {
    position: { x: legacyPwm.path[0].x, y: legacyPwm.path[0].y - 40, rotation: 0 }, label: legacyPwm.label,
  };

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
    wiring,
    pwm,
    scene,
    worldPorts,
    validation,
    selectedIds,
    wirePaths,
    activeNetIds,
    hoverPort,
    pendingWireStart,
    hoverPointWorld,
  });
  latestRef.current = {
    document,
    wiring,
    pwm,
    scene,
    worldPorts,
    validation,
    selectedIds,
    wirePaths,
    activeNetIds,
    hoverPort,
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
      wiring: currentWiring,
      pwm: currentPwm,
      scene: currentScene,
      worldPorts: pins,
      validation: val,
      selectedIds: selIds,
      wirePaths: wPaths,
      activeNetIds: netSet,
      hoverPort: hovered,
      pendingWireStart: wireStart,
      hoverPointWorld: hoverWorld,
    } = latestRef.current;

    const viewport = viewportFor(doc);
    canvas.dataset.zoom = String(viewport.zoom);
    canvas.dataset.panX = String(viewport.panX);
    canvas.dataset.panY = String(viewport.panY);
    canvas.dataset.ports = JSON.stringify(pins.map(p => ({ ...endpoint(p), ...worldToScreen(p.position, viewport) })));
    if (currentPwm && pwmRef.current) {
      const pos = worldToScreen(currentPwm.position, viewport);
      pwmRef.current.style.transform = `translate(${pos.x}px, ${pos.y}px) translate(-50%, -50%) scale(${viewport.zoom}) rotate(${currentPwm.position.rotation ?? 0}deg)`;
    }
    setZoomPercent(Math.round(viewport.zoom * 100));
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
    const step = gridSize * viewport.zoom >= 10 ? gridSize : gridSize * 5;
    if (step * viewport.zoom >= 6) {
      const topLeft = screenToWorld({ x: 0, y: 0 }, viewport);
      const botRight = screenToWorld({ x: width, y: height }, viewport);
      const startX = Math.floor(topLeft.x / step) * step;
      const startY = Math.floor(topLeft.y / step) * step;
      for (let gx = startX; gx <= botRight.x; gx += step) {
        for (let gy = startY; gy <= botRight.y; gy += step) {
          const major = gx % (step * 5) === 0 && gy % (step * 5) === 0;
          const dot = (major ? 2 : 1.4) / viewport.zoom;
          ctx.fillStyle = major ? COLORS.gridMajor : COLORS.gridDot;
          ctx.fillRect(gx - dot / 2, gy - dot / 2, dot, dot);
        }
      }
    }

    const conns = doc.connections ?? [];

    // 3. Wires
    conns.forEach((conn, index) => {
      const connId = getConnectionId(conn, index);
      const pts = wPaths.get(connId);
      if (!pts || pts.length < 2) return;

      const fromWp = findWorldPortForEndpoint(pins, conn.from);
      const measurement = currentWiring.measurements.has(connId);
      const sample = currentScene?.sampleId === connId;
      const kind: PortKind = measurement || sample ? 'signal' : fromWp?.resolved.port.kind ?? 'signal';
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
      if (measurement) ctx.setLineDash([6, 3]);
      if (currentScene?.gateId === connId) ctx.setLineDash([7, 4]);
      if (isLoop) {
        ctx.strokeStyle = COLORS.loop;
        ctx.lineWidth = 3;
        ctx.setLineDash([7, 4]);
      } else if (isError) {
        ctx.strokeStyle = COLORS.error;
        ctx.lineWidth = 2.6;
      } else if (isSelected || isNetHighlighted) {
        ctx.strokeStyle = COLORS.selected;
        ctx.lineWidth = 2.5;
      } else {
        ctx.strokeStyle = measurement ? '#087e76' : portKindColor(kind);
        ctx.lineWidth = kind === 'physical' ? 1.85 : 1.55;
      }

      ctx.beginPath();
      ctx.moveTo(pts[0].x, pts[0].y);
      for (let i = 1; i < pts.length; i += 1) {
        ctx.lineTo(pts[i].x, pts[i].y);
      }
      ctx.stroke();
      if (sample) {
        ctx.fillStyle = COLORS.wirePhysical;
        ctx.beginPath();
        ctx.arc(pts[0].x, pts[0].y, 3.5, 0, Math.PI * 2);
        ctx.fill();
        const end = pts[pts.length - 1];
        if (end.y - pts[pts.length - 2].y >= 55) {
          ctx.fillStyle = ctx.strokeStyle;
          ctx.font = '13px Segoe UI, sans-serif';
          ctx.textAlign = 'right';
          ctx.fillText('电压采样', end.x - 10, end.y - 34);
        }
      }
      ctx.restore();

      // Arrowhead for directed signal/trigger connections
      if (kind !== 'physical' && pts.length >= 2) {
        const pEnd = pts[pts.length - 1];
        const pPrev = pts[pts.length - 2];
        const angle = Math.atan2(pEnd.y - pPrev.y, pEnd.x - pPrev.x);
        const length = Math.hypot(pEnd.x - pPrev.x, pEnd.y - pPrev.y);
        // 长直段的方向标放在线段中间，不让连接端子的圆点遮挡箭头。
        const inset = length >= 72 ? length / 2 - 6 : length > 20 ? 6 : 0;
        const arrow = length >= 24 ? 10 : 7;
        ctx.save();
        ctx.fillStyle = isLoop ? COLORS.loop : isError ? COLORS.error : isSelected ? COLORS.selected : measurement ? '#087e76' : portKindColor(kind);
        ctx.translate(pEnd.x, pEnd.y);
        ctx.rotate(angle);
        ctx.beginPath();
        ctx.moveTo(-inset, 0);
        ctx.lineTo(-inset - arrow, -arrow * 0.45);
        ctx.lineTo(-inset - arrow, arrow * 0.45);
        ctx.closePath();
        ctx.fill();
        ctx.restore();
      }

      // Segment midpoint handles when selected
      if (isSelected && !doc.view?.wires[connId]?.tap) {
        const handles = extractWireSegmentHandles(pts);
        for (const h of handles) {
          ctx.fillStyle = COLORS.bg;
          ctx.strokeStyle = COLORS.selected;
          ctx.lineWidth = 1.5;
          ctx.beginPath();
          ctx.arc(h.midpoint.x, h.midpoint.y, 4.5, 0, Math.PI * 2);
          ctx.fill();
          ctx.stroke();
        }
      }
    });

    if (currentScene) drawNetLayer(ctx, currentScene, netSet, COLORS);
    for (const [id, tap] of currentWiring.junctions) {
      ctx.fillStyle = selectedSet.has(id) ? COLORS.selected : '#087e76';
      ctx.beginPath();
      ctx.arc(tap.x, tap.y, 4, 0, Math.PI * 2);
      ctx.fill();
    }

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
        ctx.strokeStyle = COLORS.selected;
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

    const bottomPins = new Set(pins.filter(p => p.side === 'bottom').map(p => p.resolved.ownerId));
    const caption = (id: string, rect: Rect) => {
      const selected = selectedSet.has(id);
      if (!selected && viewport.zoom < 0.5) return;
      ctx.save();
      ctx.textBaseline = 'top';
      ctx.font = '500 12px "Segoe UI", sans-serif';
      ctx.fillStyle = selected ? COLORS.selected : COLORS.muted;
      const below = bottomPins.has(id);
      const center = rect.x + rect.width / 2;
      ctx.textAlign = below ? 'left' : 'center';
      ctx.fillText(id, center + (below ? 12 : 0), rect.y + rect.height + 7, rect.width + 10);
      const badge = val.control?.nodeClockBadges[id]?.[0];
      if (badge && (selected || (doc.clocks?.length ?? 0) > 1)) {
        drawClockBadge(ctx, rect.x + rect.width - 4, rect.y - 8, badge);
      }
      ctx.restore();
    };

    // 5. Components
    for (const comp of doc.components ?? []) {
      const placement = resolveNodePlacement(doc, 'component', comp.id);
      const size = getComponentSize(comp);
      const rect = getNodeBoundingRect(placement, size);
      const isSelected = selectedSet.has(comp.id);
      const isError = errorNodeSet.has(comp.id);
      const isLoop = loopNodeSet.has(comp.id);

      if (doc.kind === 'circuit' && isBuckPwm(comp) && currentPwm) {
        ctx.save();
        ctx.translate(placement.x, placement.y);
        ctx.rotate((placement.rotation ?? 0) * Math.PI / 180);
        drawRoundedRect(ctx, -size.width / 2, -size.height / 2, size.width, size.height, 5);
        ctx.fillStyle = isSelected ? '#d3e6ff' : '#edf5ff';
        ctx.fill();
        ctx.strokeStyle = isSelected ? COLORS.selected : '#2968c8';
        ctx.lineWidth = isSelected ? 2.5 : 1.5;
        ctx.stroke();
        ctx.restore();
        continue;
      }

      if (doc.kind === 'circuit' && hasCircuitGlyph(comp)) {
        if (isSelected || isError) {
          ctx.save();
          drawRoundedRect(ctx, rect.x - 4, rect.y - 4, rect.width + 8, rect.height + 8, 5);
          ctx.strokeStyle = isError ? COLORS.error : COLORS.selected;
          ctx.lineWidth = 1.5;
          ctx.setLineDash([5, 4]);
          ctx.stroke();
          ctx.restore();
        }
        drawCircuitGlyph(ctx, comp, placement);
        continue;
      }

      ctx.save();
      ctx.fillStyle = isSelected ? COLORS.selectedFill : COLORS.bg;
      ctx.lineWidth = isSelected || isError || isLoop ? 2.25 : 1.55;
      ctx.strokeStyle = isError ? COLORS.error : isLoop ? COLORS.loop : isSelected ? COLORS.selected : COLORS.text;
      if (isLoop) ctx.setLineDash([6, 3]);
      drawControlGlyph(ctx, comp, placement, size);
      ctx.restore();
      caption(comp.id, rect);
    }

    // 6. Sub-project Instances
    for (const inst of doc.instances ?? []) {
      const placement = resolveNodePlacement(doc, 'instance', inst.instanceId);
      const rect = getNodeBoundingRect(placement, getInstanceSize(inst));
      const isSelected = selectedSet.has(inst.instanceId);
      const isError = errorNodeSet.has(inst.instanceId);
      const isLoop = loopNodeSet.has(inst.instanceId);

      ctx.save();
      drawRoundedRect(ctx, rect.x, rect.y, rect.width, rect.height, 2);
      ctx.fillStyle = isSelected ? COLORS.selectedFill : COLORS.bg;
      ctx.fill();
      ctx.lineWidth = isSelected || isError ? 2.25 : 1.55;
      ctx.strokeStyle = isError ? COLORS.error : isLoop ? COLORS.loop : isSelected ? COLORS.selected : COLORS.text;
      if (isLoop) ctx.setLineDash([6, 3]);
      ctx.stroke();
      ctx.setLineDash([]);
      // 双竖线标识子系统，端口随实例旋转，内部图例与文字保持正向。
      for (const x of [rect.x + 6, rect.x + rect.width - 6]) {
        trace(ctx, [x, rect.y], [x, rect.y + rect.height]);
      }
      ctx.translate(placement.x, placement.y);
      ctx.fillStyle = ctx.strokeStyle;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      if (inst.targetProjectId === 'buck-pi') {
        drawFunction(ctx, 'PI');
      } else {
        ctx.strokeRect(-22, -12, 14, 12);
        trace(ctx, [-8, -6], [8, -6]);
        ctx.strokeRect(8, -12, 14, 12);
        ctx.font = '500 13px "Segoe UI", sans-serif';
        ctx.fillText(inst.targetProjectId, 0, 12, rect.width - 24);
      }
      ctx.restore();
      caption(inst.instanceId, rect);
    }

    // 7. Project Boundary Ports
    for (const p of doc.ports ?? []) {
      const placement = resolveNodePlacement(doc, 'port', p.portId);
      const rect = getNodeBoundingRect(placement, getProjectPortSize());
      const isSelected = selectedSet.has(`port:${p.portId}`);

      ctx.save();
      drawRoundedRect(ctx, rect.x, rect.y, rect.width, rect.height, 14);
      ctx.fillStyle = isSelected ? COLORS.selectedFill : COLORS.bg;
      ctx.fill();
      ctx.strokeStyle = isSelected ? COLORS.selected : portKindColor(p.kind);
      ctx.lineWidth = isSelected ? 2 : 1.3;
      ctx.stroke();

      ctx.fillStyle = COLORS.text;
      ctx.font = '500 13px "Segoe UI", sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(p.portId, placement.x, placement.y, rect.width - 18);
      ctx.restore();
    }

    // 8. Port Pins
    for (const wp of pins) {
      const isStart =
        wireStart &&
        wireStart.resolved.ownerId === wp.resolved.ownerId &&
        wireStart.resolved.port.portId === wp.resolved.port.portId;
      const active = isStart || wp === hovered;
      const selected = selectedSet.has(wp.resolved.ownerId);
      if (!active && currentScene?.connected.has(wp) && !selected) continue;
      ctx.save();
      ctx.fillStyle = active ? COLORS.selected : COLORS.bg;
      ctx.strokeStyle = active || selected ? COLORS.selected : portKindColor(wp.resolved.port.kind);
      ctx.lineWidth = 1.6;
      ctx.beginPath();
      ctx.arc(wp.position.x, wp.position.y, active ? 5 : 3.3, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();
      ctx.restore();
    }

    ctx.restore(); // end world transform

    if (hovered && pins.includes(hovered)) {
      const { port } = hovered.resolved;
      const kind = port.kind === 'physical' ? '物理端子' : port.direction === 'input' ? '输入' : '输出';
      const label = currentWiring.isScope(hovered) ? `示波器 · ${port.name}，点击后选择端口或导线`
        : `${kind} · ${port.portId}${port.unit && port.unit !== '1' ? ` (${port.unit})` : ''}`;
      const p = worldToScreen(hovered.position, viewport);
      ctx.font = '12px "Segoe UI", sans-serif';
      const w = Math.min(width - 8, ctx.measureText(label).width + 16);
      const x = Math.max(4, Math.min(width - w - 4, p.x - w / 2));
      const y = p.y < 42 ? p.y + 14 : p.y - 39;
      drawRoundedRect(ctx, x, y, w, 24, 4);
      ctx.fillStyle = COLORS.text;
      ctx.fill();
      ctx.fillStyle = COLORS.bg;
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(label, x + 8, y + 12, w - 16);
    }

    // 9. Algebraic loop overlay banner (screen space)
    if (val.control && val.control.algebraicLoops.length > 0) {
      const loopsText = val.control.algebraicLoops
        .map((l) => `${l.cyclePath.join(' -> ')}${l.hasIsr ? ' [ISR]' : l.singular ? ' [奇异]' : ''}`)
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
      ctx.fillText(`代数环：${loopsText}`, 20, 25);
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
  }, [document, validation, selectedIds, pendingWireStart, hoverPointWorld, hoverPort, highlightedNetId]);

  const toWorldFromPointer = (e: React.MouseEvent | React.PointerEvent): Point => {
    const canvas = canvasRef.current;
    if (!canvas) return { x: 0, y: 0 };
    const rect = canvas.getBoundingClientRect();
    const viewport = viewportFor(document);
    return screenToWorld({ x: e.clientX - rect.left, y: e.clientY - rect.top }, viewport);
  };

  const zoomAt = (factor: number | null, anchor?: Point) => {
    const viewport = viewportFor(document);
    const { width, height } = sizeRef.current;
    const center = anchor ?? { x: width / 2, y: height / 2 };
    const world = screenToWorld(center, viewport);
    const nextZoom = factor === null ? 1 : Math.max(0.05, Math.min(4, viewport.zoom * factor));
    if (nextZoom === viewport.zoom) return;
    const nextViewport: ViewportState = {
      panX: center.x - world.x * nextZoom,
      panY: center.y - world.y * nextZoom,
      zoom: nextZoom,
    };
    onExecuteCommand(createSetViewportCommand(document.view?.viewport ?? DEFAULT_VIEWPORT, nextViewport));
  };

  const fitView = () => {
    // 默认视口表示跟随容器尺寸的自动适配。即使已在此模式，仍须重算移动后的边界。
    frameRef.current = null;
    const prev = document.view?.viewport ?? DEFAULT_VIEWPORT;
    if (prev.zoom !== 1 || prev.panX || prev.panY) {
      onExecuteCommand(createSetViewportCommand(prev, DEFAULT_VIEWPORT));
    } else {
      scheduleDraw();
    }
  };

  const handleWheel: React.WheelEventHandler<HTMLElement> = (e) => {
    e.preventDefault();
    const rect = canvasRef.current!.getBoundingClientRect();
    zoomAt(e.deltaY < 0 ? 1.15 : 1 / 1.15, { x: e.clientX - rect.left, y: e.clientY - rect.top });
  };

  const cancelWire = () => {
    setPendingWireStart(null);
    setHoverPointWorld(null);
    setWireError('');
  };

  useEffect(cancelWire, [document.kind, document.projectId, activePlacementType, readOnly]);

  const finishWire = (result: ReturnType<typeof wiring.connect>) => {
    cancelWire();
    if ('error' in result) setWireError(result.error);
    else onExecuteCommand(createAddConnectionCommand(result.connection, undefined, result.tap));
  };

  const place = (type: string, point: Point) => {
    cancelWire();
    const grid = document.view?.gridSize ?? DEFAULT_GRID_SIZE;
    onPlaceComponent?.(type, document.view?.snapToGrid === false ? point : snapPointToGrid(point, grid));
  };

  const handleDrop: React.DragEventHandler<HTMLCanvasElement> = e => {
    if (readOnly || !e.dataTransfer.types.includes(COMPONENT_DRAG_TYPE)) return;
    e.preventDefault();
    const type = e.dataTransfer.getData(COMPONENT_DRAG_TYPE);
    const descriptor = getComponentTypeDescriptor(type);
    if (!descriptor || descriptor.type !== type || (!isLocalSignalBlock(type) &&
        (descriptor.domain === 'control') !== (document.kind === 'control'))) return;
    place(type, toWorldFromPointer(e));
  };

  const handlePointerDown: React.PointerEventHandler<HTMLElement> = (e) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    containerRef.current?.focus({ preventScroll: true });
    const rect = canvas.getBoundingClientRect();
    const screenPt: Point = { x: e.clientX - rect.left, y: e.clientY - rect.top };
    const viewport = viewportFor(document);
    const worldPt = screenToWorld(screenPt, viewport);
    setWireError('');

    // Middle mouse or Alt+click -> Pan
    if (e.button === 1 || e.altKey) {
      dragRef.current = { mode: 'pan', startScreen: screenPt, startViewport: viewport,
        original: document.view?.viewport ?? DEFAULT_VIEWPORT };
      e.currentTarget.setPointerCapture(e.pointerId);
      return;
    }

    // Placement mode
    if (activePlacementType && !readOnly) {
      place(activePlacementType, worldPt);
      return;
    }

    // Check selected wire handles first
    for (const selId of selectedIds) {
      if (pendingWireStart || readOnly || document.view?.wires[selId]?.tap) continue;
      const pts = wirePaths.get(selId);
      if (!pts) continue;
      const handles = extractWireSegmentHandles(pts);
      for (const h of handles) {
        if (Math.hypot(worldPt.x - h.midpoint.x, worldPt.y - h.midpoint.y) <= 8) {
          dragRef.current = {
            mode: 'dragWireHandle',
            connectionId: selId,
            segmentIndex: h.segmentIndex,
            origWaypoints: [...pts],
            basePath: [...pts],
            mergeKey: `wire:${selId}:${h.segmentIndex}`,
          };
          e.currentTarget.setPointerCapture(e.pointerId);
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
        finishWire(wiring.connect(pendingWireStart, hit.port));
      } else {
        cancelWire();
      }
      return;
    }

    if (pendingWireStart) {
      if (!readOnly && (wiring.isScope(pendingWireStart) || wiring.isSamplePort(pendingWireStart)) &&
          (hit.kind === 'wire' || hit.kind === 'none')) {
        finishWire(wiring.branch(pendingWireStart, worldPt, 7 / viewport.zoom));
        return;
      }
      cancelWire();
    }

    if (hit.kind === 'component' || hit.kind === 'instance' || hit.kind === 'projectPort') {
      const selKey = hit.kind === 'projectPort' ? `port:${hit.portId}` : hit.id;
      const nextSel = e.shiftKey
        ? selectedIds.includes(selKey)
          ? selectedIds.filter((x) => x !== selKey)
          : [...selectedIds, selKey]
        : [selKey];
      onSelectionChange?.(nextSel);
      if (readOnly) return;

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
      e.currentTarget.setPointerCapture(e.pointerId);
      return;
    }

    if (hit.kind === 'wire') {
      onSelectionChange?.([hit.connectionId]);
      return;
    }

    onSelectionChange?.([]);
    dragRef.current = { mode: 'pan', startScreen: screenPt, startViewport: viewport,
      original: document.view?.viewport ?? DEFAULT_VIEWPORT };
    e.currentTarget.setPointerCapture(e.pointerId);
  };

  const handlePointerMove: React.PointerEventHandler<HTMLElement> = (e) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const screenPt: Point = { x: e.clientX - rect.left, y: e.clientY - rect.top };

    if (pendingWireStart) {
      setHoverPointWorld(toWorldFromPointer(e));
    }

    const drag = dragRef.current;
    if (drag.mode === 'none') {
      const point = screenToWorld(screenPt, viewportFor(document));
      const port = worldPorts.find(p => Math.hypot(point.x - p.position.x, point.y - p.position.y) <= (p.hitRadius ?? 10));
      setHoverPort(port ?? null);
      return;
    }

    if (drag.mode === 'pan') {
      const dx = screenPt.x - drag.startScreen.x;
      const dy = screenPt.y - drag.startScreen.y;
      onExecuteCommand(
        createSetViewportCommand(drag.original, {
          ...drag.startViewport,
          panX: drag.startViewport.panX + dx,
          panY: drag.startViewport.panY + dy,
        }),
      );
      return;
    }

    const viewport = viewportFor(document);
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

  const handlePointerUp: React.PointerEventHandler<HTMLElement> = (e) => {
    if (dragRef.current.mode !== 'none') {
      dragRef.current = { mode: 'none' };
      try {
        e.currentTarget.releasePointerCapture(e.pointerId);
      } catch {
        // ignore
      }
    }
  };

  const handleDoubleClick: React.MouseEventHandler<HTMLCanvasElement> = (e) => {
    const worldPt = toWorldFromPointer(e);
    const hit = hitTestDocument(document, worldPt, wirePaths);
    if (hit.kind === 'component' && hit.id === buck?.id) {
      onEditPwm?.();
      return;
    }
    if (onEditNode && (hit.kind === 'component' || hit.kind === 'instance')) {
      onEditNode(hit.id);
      return;
    }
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

  const removeSelection = () => {
    cancelWire();
    for (const id of selectedIds) {
      if (id === buck?.id) continue;
      if (wirePaths.has(id)) onExecuteCommand(createRemoveConnectionCommand(id));
      else if (document.components?.some(c => c.id === id)) onExecuteCommand(createRemoveComponentCommand(id));
    }
    onSelectionChange?.([]);
  };

  const handleKeyDown: React.KeyboardEventHandler<HTMLDivElement> = (e) => {
    if (shortcutsDisabled || e.defaultPrevented || e.currentTarget.ownerDocument.querySelector('dialog[open], [aria-modal="true"]')) return;
    if (e.key === 'Escape' && (pendingWireStart || wireError)) {
      cancelWire();
      return;
    }
    if ((e.key === 'r' || e.key === 'R') && selectedIds.length === 1 && !readOnly) {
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
      e.preventDefault();
      removeSelection();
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
        data-testid="schematic-canvas"
        aria-label={document.kind === 'circuit' ? '电路原理图' : '控制框图'}
        data-net-count={scene?.networks.length}
        data-junction-count={scene?.networks.reduce((n, net) => n + net.junctions.length, 0)}
        data-drive-count={scene && scene.signals.filter(s => s.role === 'drive').length + Number(!!scene.gateId)}
        data-sample-count={scene && scene.signals.filter(s => s.role === 'sample').length + Number(!!scene.sampleId)}
        data-wire-errors={validation.circuit?.errorConnectionIds.length}
        data-measurement-count={wiring.measurements.size}
        data-tap-count={wiring.junctions.size}
        onDragOver={e => {
          if (!readOnly && e.dataTransfer.types.includes(COMPONENT_DRAG_TYPE)) {
            e.preventDefault();
            e.dataTransfer.dropEffect = 'copy';
          }
        }}
        onDrop={handleDrop}
        onWheel={handleWheel}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerUp}
        onPointerLeave={() => setHoverPort(null)}
        onDoubleClick={handleDoubleClick}
        style={{
          display: 'block',
          width: '100%',
          height: '100%',
          touchAction: 'none',
          cursor: activePlacementType || pendingWireStart || hoverPort ? 'crosshair' : 'default',
        }}
      />
      <div className="schematic-view-tools" role="group" aria-label="画布视图">
        <button type="button" data-testid="canvas-zoom-out" title="缩小" aria-label="缩小" disabled={zoomPercent <= 5} onClick={() => zoomAt(1 / 1.2)}>
          <svg aria-hidden="true" viewBox="0 0 20 20"><path d="M4 10h12" /></svg>
        </button>
        <button type="button" data-testid="canvas-zoom-reset" title="恢复至 100%" aria-label={`当前缩放 ${zoomPercent}%，恢复至 100%`} onClick={() => zoomAt(null)}>
          {zoomPercent}%
        </button>
        <button type="button" data-testid="canvas-zoom-in" title="放大" aria-label="放大" disabled={zoomPercent >= 400} onClick={() => zoomAt(1.2)}>
          <svg aria-hidden="true" viewBox="0 0 20 20"><path d="M4 10h12M10 4v12" /></svg>
        </button>
        <button type="button" data-testid="canvas-fit" title="适应视图" aria-label="适应视图" onClick={fitView}>
          <svg aria-hidden="true" viewBox="0 0 20 20"><path d="M3 7V3h4m6 0h4v4m0 6v4h-4m-6 0H3v-4" /><rect x="6.5" y="7.5" width="7" height="5" /></svg>
        </button>
      </div>
      {pwm && <button type="button" ref={pwmRef} className="schematic-pwm" data-testid="buck-pwm" data-projected={!!buck}
        title="双击设置 PWM 开关频率" aria-label={`${pwm.label}，双击设置开关频率`}
        style={{ pointerEvents: pendingWireStart || activePlacementType ? 'none' : undefined }}
        onPointerDown={buck ? handlePointerDown : undefined} onPointerMove={buck ? handlePointerMove : undefined}
        onPointerUp={buck ? handlePointerUp : undefined} onPointerCancel={buck ? handlePointerUp : undefined}
        onWheel={handleWheel}
        onDoubleClick={onEditPwm} onClick={e => { if (e.detail === 0) onEditPwm?.(); }}>
        <svg aria-hidden="true" viewBox="0 0 32 20"><path d="M1 17h3V3h5v14h6V3h11v14h5" /></svg>
        {pwm.label}
      </button>}
      {!readOnly && !pendingWireStart && !wireError && selectedIds.length === 1 && wirePaths.has(selectedIds[0]) &&
        <button type="button" className="schematic-delete-wire" data-testid="canvas-delete-wire"
          onClick={removeSelection} title="删除选中连线（Delete 或 Backspace）">删除连线</button>}
      {(wireError || pendingWireStart) && <div className="schematic-wire-hint" data-testid="canvas-wire-hint" role="status">
        {wireError || (pendingWireStart && wiring.isScope(pendingWireStart)
          ? `${pendingWireStart.resolved.port.name}：点击信号端口或可测导线接出分支，按 Esc 取消。`
          : '点击另一个端口完成连线，按 Esc 取消。')}
      </div>}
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
  ctx.fillStyle = COLORS.bg;
  ctx.fill();
  ctx.strokeStyle = badge.color;
  ctx.lineWidth = 1;
  ctx.stroke();

  ctx.fillStyle = COLORS.muted;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(badge.label, x + pillW / 2, y + pillH / 2);
  ctx.restore();
}

// Keep unused imports referenced cleanly if needed by consumers
export type { Point, PortDecl, PortSide, Rect };
export { distancePointToSegment, getNodeBoundingRect, worldToScreen };
