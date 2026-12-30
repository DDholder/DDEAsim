import React, { useEffect, useMemo, useRef, useState } from 'react';
import { editCanvasSegment, planCanvasConnection } from './editorGraph.js';
import { MeterDialog } from './MeterDialog.js';
import type { ElectricalPickup } from './autoMeasurement.js';
import { isBoundaryTag, isNetworkTag } from './tagKind.js';
import { copySelection, planPaste, type CanvasSelection } from './selection.js';
import { resizeHandles, resizePlacement, type ResizeHandle } from './nodeResize.js';
import { buildCircuitScene, fitDiagram } from './circuitScene.js';
import { buildBasePaths, type MoveWiring } from './wireMove.js';
import { planRouteAction, type RouteAction, type RoutePreview, type RouteScope } from './routeOptimize.js';
import { alignRoutedMove, type RouteGuide, planRouteDrag, planRouteReset, type RouteEditContext } from './routeEdit.js';
import { drawNetLayer, drawPartLabel, engineeringValue, hasCircuitGlyph } from './electricalSymbols.js';
import {
  distancePointToSegment,
  findWorldPortForEndpoint,
  getDocumentObstacleRects,
  getNodeBoundingRect,
  hitTestDocument,
  hitTestPort,
  nearestPath,
  nodeScale,
  nodeSize,
  resolveAllWorldPorts,
  screenToWorld,
  snapPointToGrid,
  worldToScreen,
  type WorldPortInfo,
} from './geometry.js';
import {
  createBatchCommand,
  createMoveNodesCommand,
  createRemoveConnectionCommand,
  createRemoveSelectionCommand,
  createRotateNodeCommand,
  createSetViewportCommand,
  createSetWireLayoutCommand,
  type CanvasCommand,
} from './history.js';
import {
  COMPONENT_DRAG_TYPE,
  scopeInputCount,
  sumInputPorts,
  sumInputSigns,
  getComponentSize,
  getComponentTypeDescriptor,
  getInstanceSize,
  getProjectPortSize,
  isLocalSignalBlock,
  isWiredSignalBlock,
  isWiringV2,
} from './library.js';
import {
  DEFAULT_GRID_SIZE,
  DEFAULT_VIEWPORT,
  getConnectionId,
  resolveNodePlacement,
} from './model.js';
import { classifyPort, isPowerSwitch } from './portRules.js';
import {
  dragWireCornerHandle,
  dragWireSegmentWithSnap,
  extractWireCornerHandles,
  extractWireSegmentHandles,
  findNearestWireSegment,
  routeOrthogonalWire,
  simplifyOrthogonalPath,
  snapWireAxis,
  splitAndDragWireSegment,
  type WireSnapOptions,
} from './routing.js';
import { validateSchematic } from './tuningCompiler.js';
import { buildScopeWiring, endpoint } from './scopeWiring.js';
import { removeSignalConnections } from './signalSegments.js';
import { electricalBranch } from './wireSegments.js';
import type {
  CanvasDiagnostic,
  ClockBadgeInfo,
  ComponentDecl,
  ConnectionEndpoint,
  InstanceDecl,
  NodePlacement,
  Point,
  PortClassification,
  PortDecl,
  PortSide,
  Rect,
  SchematicDocument,
  SchematicValidationResult,
  ViewportState,
  WireViewLayout,
} from './types.js';

interface EditableWireInfo {
  key: string;
  layoutKey: string;
  path: Point[];
  netId?: string;
  tap?: Point;
  tapSlide?: { paths: Point[][]; reversed: boolean };
}

type HoverWireHandle =
  | { kind: 'corner'; wireKey: string; index: number }
  | { kind: 'segment'; wireKey: string; index: number; orientation: 'horizontal' | 'vertical' };

const WIRE_FINE_GRID = 5;

function selectionRect(a: Point, b: Point): Rect {
  return { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), width: Math.abs(a.x - b.x), height: Math.abs(a.y - b.y) };
}

// 只选完整框入的对象。穿过选区的导线不参与批量操作，删件时交给同一事务清理关联边。
function enclosedNodes(doc: SchematicDocument, box: Rect): string[] {
  const ids: string[] = [];
  const add = (kind: 'component' | 'instance' | 'port', id: string, size: { width: number; height: number }) => {
    const r = getNodeBoundingRect(resolveNodePlacement(doc, kind, id), size);
    if (r.x >= box.x && r.y >= box.y && r.x + r.width <= box.x + box.width && r.y + r.height <= box.y + box.height) {
      ids.push(kind === 'port' ? `port:${id}` : id);
    }
  };
  for (const c of doc.components ?? []) add('component', c.id, getComponentSize(c));
  for (const i of doc.instances ?? []) add('instance', i.instanceId, getInstanceSize(i));
  for (const p of doc.ports ?? []) add('port', p.portId, getProjectPortSize());
  return ids;
}

function sameHoverHandle(a: HoverWireHandle | null, b: HoverWireHandle | null): boolean {
  if (a === b) return true;
  if (!a || !b || a.kind !== b.kind || a.wireKey !== b.wireKey || a.index !== b.index) return false;
  if (a.kind === 'segment' && b.kind === 'segment') return a.orientation === b.orientation;
  return true;
}

function collectAlignTargets(
  wire: EditableWireInfo,
  worldPorts: readonly WorldPortInfo[],
  scene: ReturnType<typeof buildCircuitScene> | undefined,
): { alignX: number[]; alignY: number[] } {
  const xs = new Set<number>();
  const ys = new Set<number>();
  for (const pt of wire.path) {
    xs.add(pt.x);
    ys.add(pt.y);
  }
  if (wire.netId && scene) {
    for (const edge of scene.conductors) {
      if (edge.netId !== wire.netId) continue;
      for (const pt of edge.path) {
        xs.add(pt.x);
        ys.add(pt.y);
      }
    }
    for (const [pinKey, netId] of scene.pinNets) {
      if (netId !== wire.netId) continue;
      const wp = worldPorts.find((p) => `term:${p.resolved.ownerId}.${p.resolved.port.portId}` === pinKey);
      if (wp) {
        xs.add(wp.position.x);
        ys.add(wp.position.y);
      }
    }
  } else {
    for (const wp of worldPorts) {
      xs.add(wp.position.x);
      ys.add(wp.position.y);
    }
  }
  return { alignX: [...xs], alignY: [...ys] };
}

function computeTapSlideMove(
  basePath: readonly Point[],
  segmentIndex: number,
  targetPos: Point,
  tapSlide: { paths: Point[][]; reversed: boolean },
  options: WireSnapOptions,
): { path: Point[]; tap: Point; alignGuide?: { axis: 'x' | 'y'; value: number } | null } | null {
  if (basePath.length < 2 || tapSlide.paths.length === 0) return null;
  const isTapEnd = tapSlide.reversed ? segmentIndex === basePath.length - 2 : segmentIndex === 0;
  if (!isTapEnd) return null;

  const oriented = tapSlide.reversed
    ? [...basePath].reverse().map((p) => ({ ...p }))
    : basePath.map((p) => ({ ...p }));
  const a = oriented[0];
  const b = oriented[1];
  const isHorizontal = Math.abs(b.y - a.y) <= Math.abs(b.x - a.x);
  const { gridSize, alignX, alignY, alignTolerance = 6, disableGridSnap = false } = options;
  const snapRes = isHorizontal
    ? snapWireAxis(targetPos.y, gridSize, alignY, alignTolerance, disableGridSnap)
    : snapWireAxis(targetPos.x, gridSize, alignX, alignTolerance, disableGridSnap);
  const probe: Point = isHorizontal ? { x: a.x, y: snapRes.value } : { x: snapRes.value, y: a.y };
  // 三通处有两种方向的线段，只沿与分支垂直的母线滑动，避免退回折弯并留下旧抽头。
  const hit = nearestPath(tapSlide.paths.map((path) => ({ path })), probe, 4, !isHorizontal);
  if (!hit) return null;

  const nextTap: Point = { x: hit.tap.x, y: hit.tap.y };
  let nextOriented: Point[];
  if (oriented.length === 2) {
    const end = oriented[1];
    nextOriented = isHorizontal
      ? simplifyOrthogonalPath([nextTap, { x: end.x, y: nextTap.y }, end])
      : simplifyOrthogonalPath([nextTap, { x: nextTap.x, y: end.y }, end]);
  } else {
    oriented[0] = nextTap;
    oriented[1] = isHorizontal
      ? { x: oriented[1].x, y: nextTap.y }
      : { x: nextTap.x, y: oriented[1].y };
    nextOriented = simplifyOrthogonalPath(oriented);
  }
  const finalPath = tapSlide.reversed ? nextOriented.reverse() : nextOriented;
  const alignGuide = snapRes.snapped
    ? { axis: isHorizontal ? ('y' as const) : ('x' as const), value: snapRes.value }
    : null;
  return { path: finalPath, tap: nextTap, alignGuide };
}

function drawWireHandles(
  ctx: CanvasRenderingContext2D,
  wireKey: string,
  pts: readonly Point[],
  hovered: HoverWireHandle | null,
): void {
  ctx.save();
  // 保持中点手柄半径不超过 4.5 世界单位，避免遮挡线段其它位置的像素检查。
  for (const h of extractWireSegmentHandles(pts)) {
    const active = hovered?.kind === 'segment' && hovered.wireKey === wireKey && hovered.index === h.segmentIndex;
    ctx.fillStyle = active ? COLORS.selected : COLORS.bg;
    ctx.strokeStyle = COLORS.selected;
    ctx.lineWidth = active ? 2 : 1.5;
    ctx.beginPath();
    ctx.arc(h.midpoint.x, h.midpoint.y, active ? 4.5 : 4, 0, Math.PI * 2);
    ctx.fill();
    ctx.stroke();
  }
  for (const c of extractWireCornerHandles(pts)) {
    const active = hovered?.kind === 'corner' && hovered.wireKey === wireKey && hovered.index === c.vertexIndex;
    const half = active ? 3.5 : 3;
    ctx.fillStyle = active ? COLORS.selected : COLORS.bg;
    ctx.strokeStyle = COLORS.selected;
    ctx.lineWidth = active ? 2 : 1.5;
    ctx.fillRect(c.point.x - half, c.point.y - half, half * 2, half * 2);
    ctx.strokeRect(c.point.x - half, c.point.y - half, half * 2, half * 2);
  }
  ctx.restore();
}

export interface SchematicCanvasProps {
  document: SchematicDocument;
  validation?: SchematicValidationResult;
  selectedIds?: readonly string[];
  readOnly?: boolean;
  shortcutsDisabled?: boolean;
  activePlacementType?: string | null;
  highlightedNetId?: string | null;
  /** 工作台可返回 false 拒绝提交，此时保留选区。 */
  onExecuteCommand: (command: CanvasCommand) => void | boolean;
  onSelectionChange?: (selectedIds: string[]) => void;
  onPlaceComponent?: (type: string, worldPoint: Point) => void;
  /** 统一编辑入口；未提供时才使用下方按类型区分的双击回调。 */
  onEditNode?: (id: string) => void;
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
  wireSignal: '#086ebe',
  wireTrigger: '#7050a4',
  wirePhysical: '#2a4057',
  measurement: '#087e76',
  text: '#20354d',
  muted: '#4f647d',
};

function portColor(role: PortClassification['role']): string {
  if (role === 'terminal') return COLORS.wirePhysical;
  if (role === 'trigger') return COLORS.wireTrigger;
  if (role === 'measurement') return COLORS.measurement;
  return COLORS.wireSignal;
}

function portHint({ resolved: { port, ownerKind, role } }: WorldPortInfo): string {
  const direction = port.direction === 'input' ? '输入' : '输出';
  if (role === 'measurement') return `示波器 · ${port.name}，只读测量端口或导线`;
  if (role === 'terminal') return `电气端子 · ${port.name || port.portId}，可接端子或已有导线`;
  if (role === 'trigger') return `数值事件${direction} · ${port.portId}，接触发端口`;
  if (port.name === '占空比' && port.direction === 'input') return '数值输入 · 占空比，接数值输出';
  if (port.portId === 'resistance' && port.unit === 'Ω') return '数值输入 · 电阻值（Ω），接数值输出';
  const unit = port.unit && port.unit !== '1' ? `（${port.unit}）` : '';
  return `${ownerKind === 'projectPort' ? '工程' : ''}数值${direction} · ${port.portId}${unit}`;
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

function pinLabel(ctx: CanvasRenderingContext2D, label: string, x: number, y: number, rotation = 0) {
  ctx.save();
  ctx.translate(x, y);
  ctx.rotate(-rotation * Math.PI / 180);
  ctx.fillStyle = COLORS.wirePhysical;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.font = '600 13px "Segoe UI", sans-serif';
  ctx.fillText(label, 0, 0);
  ctx.restore();
}

function drawCircuitGlyph(
  ctx: CanvasRenderingContext2D,
  comp: ComponentDecl,
  placement: NodePlacement,
  wiringV2: boolean,
): void {
  ctx.save();
  ctx.translate(placement.x, placement.y);
  ctx.rotate((placement.rotation ?? 0) * Math.PI / 180);
  ctx.strokeStyle = COLORS.text;
  ctx.lineWidth = 1.85;
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  const size = getComponentSize(comp);
  const scale = nodeScale(placement, size);
  ctx.scale(scale.x, scale.y);
  const x = size.width / 2, y = size.height / 2;
  const line = (x1: number, y1: number, x2: number, y2: number) => {
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.lineTo(x2, y2);
    ctx.stroke();
  };
  const t = comp.type;
  if (['Voltage', 'Current', 'VCVS', 'VCCS', 'CCVS', 'CCCS', 'ControlledSource', 'ControlledVoltage', 'ControlledCurrent'].includes(t)) {
    line(0, -y, 0, -16);
    line(0, y, 0, 16);
    if (t !== 'Voltage' && t !== 'Current') {
      if ((t === 'VCVS' || t === 'VCCS') && comp.value !== undefined) {
        for (const sign of [-1, 1]) {
          const offset = sign * y / 2;
          line(-x, offset, -x + 12, offset);
          line(-x + 16, offset, -x + 24, offset);
          if (sign === -1) line(-x + 20, offset - 4, -x + 20, offset + 4);
        }
      } else if (comp.controlMode === 'wired' || (t !== 'CCVS' && t !== 'CCCS')) line(-x, 0, -16, 0);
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
    if (t === 'Current' || t === 'VCCS' || t === 'CCCS' || t === 'ControlledCurrent') {
      line(0, -8, 0, 8);
      line(-4, 3, 0, 8);
      line(4, 3, 0, 8);
    } else {
      line(-4, -6, 4, -6);
      line(0, -10, 0, -2);
      line(-4, 6, 4, 6);
    }
  } else if (t === 'R' || t === 'VariableResistor') {
    line(-x, 0, -22, 0);
    line(x, 0, 22, 0);
    ctx.beginPath();
    ctx.moveTo(-22, 0);
    for (let i = 0; i < 6; i++) ctx.lineTo(-15 + i * 6, i % 2 ? 6 : -6);
    ctx.lineTo(22, 0);
    ctx.stroke();
    if (t === 'VariableResistor') {
      ctx.strokeStyle = ctx.fillStyle = COLORS.wireSignal;
      trace(ctx, [0, -y], [0, -18], [18, -18], [-18, 18]);
      trace(ctx, [-16, 9], [-18, 18], [-9, 16]);
      ctx.translate(-12, -28);
      ctx.rotate(-(placement.rotation ?? 0) * Math.PI / 180);
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.font = '600 14px "Segoe UI", sans-serif';
      ctx.fillText('Ω', 0, 0);
    }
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
  } else if (isPowerSwitch(t)) {
    if (t !== 'MOSFET') {
      // 横置 IGBT：集电极在左，发射极箭头向外，栅极与基区间保留绝缘间隙。
      trace(ctx, [-x, 0], [-19, 0], [-6, 9]);
      trace(ctx, [6, 9], [19, 0], [x, 0]);
      ctx.beginPath();
      ctx.moveTo(19, 0);
      ctx.lineTo(10, 1.5);
      ctx.lineTo(14, 7.5);
      ctx.closePath();
      ctx.fillStyle = COLORS.text;
      ctx.fill();
      line(-16, 9, 16, 9);
      line(-16, 14, 16, 14);
      line(0, y, 0, 14);
    } else {
      line(-x, 0, -14, 0);
      line(x, 0, 14, 0);
      line(-14, 0, -14, 6);
      line(14, 0, 14, 6);
      for (const vx of [-14, 0, 14]) line(vx - 4, 6, vx + 4, 6);
      line(-16, 11, 16, 11);
      line(0, y, 0, 11);
    }
    pinLabel(ctx, t === 'MOSFET' ? 'D' : 'C', -34, -10, placement.rotation);
    pinLabel(ctx, t === 'MOSFET' ? 'S' : 'E', 34, -10, placement.rotation);
    pinLabel(ctx, 'G', -11, 25, placement.rotation);
  }
  ctx.restore();
  drawPartLabel(ctx, comp, placement, COLORS, scale, wiringV2);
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
    case 'Sum': label('Σ'); break;
    case 'Comparator': label('>'); break;
    case 'Gain': label('K'); break;
    case 'ISR': label('ISR'); break;
    default: label('ƒ(x)');
  }
}

function drawControlGlyph(ctx: CanvasRenderingContext2D, comp: ComponentDecl, pos: NodePlacement,
  size: { width: number; height: number }, resistanceSource: boolean, voltageSource: boolean) {
  const { width, height } = nodeSize(pos, size);
  const x = width / 2, y = height / 2;
  const angle = (pos.rotation ?? 0) * Math.PI / 180;
  ctx.translate(pos.x, pos.y);
  ctx.rotate(angle);
  // 外框与端口可独立拉伸，内部字母、波形与极性标记始终等比且正向。
  const scale = Math.min(width / size.width, height / size.height);
  const upright = () => {
    ctx.rotate(-angle);
    ctx.scale(scale, scale);
  };
  const polarity = (label: string, px: number, py: number) => {
    ctx.save();
    ctx.translate(px, py);
    upright();
    pinLabel(ctx, label, 0, 0);
    ctx.restore();
  };
  ctx.lineJoin = ctx.lineCap = 'round';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  if (isNetworkTag(comp.type)) {
    const output = comp.type === 'From' || comp.type === 'SignalInput';
    const electrical = comp.type === 'NetLabel' || comp.type === 'NetPort';
    const notch = 10 * scale;
    ctx.beginPath();
    ctx.moveTo(-x + (electrical ? notch : 0), -y);
    ctx.lineTo(x - (output || electrical ? 0 : notch), -y);
    ctx.lineTo(x, 0);
    ctx.lineTo(x - (output || electrical ? 0 : notch), y);
    ctx.lineTo(-x + (electrical ? notch : 0), y);
    ctx.lineTo(-x + (output ? notch : 0), 0);
    ctx.closePath();
    ctx.fill();
    ctx.stroke();
    ctx.fillStyle = ctx.strokeStyle;
    const label = { Goto: '对内发送', From: '对内接收', SignalInput: '对外输入', SignalOutput: '对外输出',
      NetLabel: '对内电气', NetPort: '对外电气' }[comp.type];
    const vertical = Math.abs(Math.sin(angle)) > 0.5;
    upright();
    ctx.font = '500 10px "Microsoft YaHei", sans-serif';
    ctx.fillText(label, 0, -9, vertical ? 34 : 80);
    ctx.font = '600 13px "Microsoft YaHei", sans-serif';
    ctx.fillText(String(comp.tagName ?? comp.id), 0, 7, vertical ? 34 : 88);
    return;
  }
  const triangle = !comp.ports?.length && (comp.type === 'Gain' || comp.type === 'Comparator');
  const sum = !comp.ports?.length && comp.type === 'Sum';
  const sumPorts = sum ? sumInputPorts(comp) : [];
  const sumOval = sum && sumPorts.length <= 4;
  if (triangle) {
    ctx.beginPath();
    ctx.moveTo(-x, -y);
    ctx.lineTo(x, 0);
    ctx.lineTo(-x, y);
    ctx.closePath();
  } else if (sumOval) {
    // 椭圆边缘随纵坐标内收，需从各输入引脚补绘短引线至轮廓。
    for (const port of sumPorts) {
      const u = ((port.offsetRatio ?? 0.5) - 0.5) * 2;
      const v = u * y;
      const edge = -x * Math.sqrt(Math.max(0, 1 - u * u));
      trace(ctx, [-x, v], [edge, v]);
    }
    ctx.beginPath();
    ctx.ellipse(0, 0, x, y, 0, 0, Math.PI * 2);
  } else if (sum) {
    // 超过四路输入时改为圆角求和框，避免极性标记与瘦高椭圆边缘挤压。
    drawRoundedRect(ctx, -x, -y, width, height, Math.min(12, x * 0.4));
  } else {
    drawRoundedRect(ctx, -x, -y, width, height, 2);
  }
  ctx.fill();
  ctx.stroke();
  ctx.setLineDash([]);
  ctx.fillStyle = ctx.strokeStyle;
  if (['PowerMeter', 'EnergyMeter', 'SystemAnalysis'].includes(comp.type)) {
    const system = comp.type === 'SystemAnalysis';
    if (system) {
      polarity('输入', -x + 20 * scale, -0.6 * y);
      polarity('负载', -x + 20 * scale, 0);
      polarity('损耗', -x + 20 * scale, 0.6 * y);
    } else if (comp.type === 'PowerMeter') {
      polarity('V', -x + 11 * scale, -y / 2);
      polarity('A', -x + 11 * scale, y / 2);
    } else polarity('W', -x + 11 * scale, 0);
    ctx.translate((system ? 18 : 6) * scale, 0);
    upright();
    ctx.font = '600 15px "Segoe UI", sans-serif';
    ctx.fillText(comp.type === 'PowerMeter' ? 'W' : comp.type === 'EnergyMeter' ? 'J' : '整机分析', 0, -7);
    ctx.font = '11px "Segoe UI", sans-serif';
    ctx.fillText(system ? '损耗与效率' : String(comp.targetId || (comp.type === 'PowerMeter' ? '瞬时功率' : '累计能量')), 0, 10, 64);
    return;
  }
  if (comp.type === 'MeasurementProbe' || comp.type === 'Ammeter') {
    const current = comp.type === 'Ammeter';
    const inset = x - 11 * scale;
    polarity('+', -inset, current ? 0 : -y / 2);
    polarity('−', current ? inset : -inset, current ? 0 : y / 2);
    ctx.translate(current ? 0 : 4 * scale, 0);
    upright();
    ctx.font = '600 18px "Segoe UI", sans-serif';
    ctx.fillText(current ? 'A' : 'V', 0, 0);
    return;
  }
  if (voltageSource) {
    if (comp.triggerMode === 'wired') {
      polarity('D', -x + 12 * scale, -y / 2);
      polarity('EN', -x + 12 * scale, y / 2);
    }
    polarity('+', x - 12 * scale, -y / 2);
    polarity('−', x - 12 * scale, y / 2);
    upright();
    ctx.translate(0, -8);
    drawFunction(ctx, 'PWM');
    const low = comp.lowVoltage ? engineeringValue(comp.lowVoltage, 'V') + ' / ' : '';
    pinLabel(ctx, low + engineeringValue(comp.gateVoltage ?? 15, 'V'), 0, 25);
    return;
  }
  if (comp.type === 'Scope') {
    const count = scopeInputCount(comp);
    for (let i = 0; i < count; i++) {
      ctx.save();
      ctx.translate(-x + 13 * scale, ((i + 0.5) / count - 0.5) * height);
      upright();
      ctx.font = '600 12px "Segoe UI", sans-serif';
      ctx.fillText(String(i + 1), 0, 0);
      ctx.restore();
    }
    ctx.translate(8 * scale, 0);
    upright();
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
  if (sum) {
    const signs = sumInputSigns(comp);
    const count = sumPorts.length;
    ctx.font = count > 2 ? 'bold 13px "Segoe UI", sans-serif' : 'bold 15px "Segoe UI", sans-serif';
    sumPorts.forEach((port, i) => {
      const u = ((port.offsetRatio ?? 0.5) - 0.5) * 2;
      const v = u * y;
      const edge = sumOval ? -x * Math.sqrt(Math.max(0, 1 - u * u)) : -x;
      const px = count === 2 ? -x + 15 * width / size.width : sumOval ? edge + 10 * scale : -x + 12 * scale;
      const negative = signs[i] < 0;
      ctx.save();
      ctx.translate(px, v);
      upright();
      ctx.fillText(negative ? '−' : '+', 0, 0);
      ctx.restore();
    });
  } else if (triangle && comp.type === 'Comparator') {
    ctx.font = 'bold 15px "Segoe UI", sans-serif';
    for (const i of [0, 1]) {
      ctx.save();
      ctx.translate(-x + 15 * width / size.width, (i ? 1 : -1) * y * 0.36);
      upright();
      ctx.fillText(i === 1 ? '−' : '+', 0, 0);
      ctx.restore();
    }
  }
  if (triangle) ctx.translate(-x / 3, 0);
  if (sum && sumPorts.length > 2) ctx.translate(6 * scale, 0);
  upright();
  if (resistanceSource && (comp.type === 'Step' || comp.type === 'Constant')) {
    const step = comp.type === 'Step';
    const maxWidth = (pos.rotation ?? 0) % 180 ? size.height - 8 : size.width - 8;
    const falling = step && typeof comp.initialValue === 'number' && typeof comp.finalValue === 'number' &&
      comp.initialValue > comp.finalValue;
    ctx.save();
    ctx.translate(0, step ? -17 : -6);
    ctx.scale(0.8, falling ? -0.65 : 0.65);
    drawFunction(ctx, comp.type);
    ctx.restore();
    ctx.font = '600 13px "Segoe UI", sans-serif';
    if (step) {
      const initial = engineeringValue(comp.initialValue, 'Ω') || '—';
      const final = engineeringValue(comp.finalValue, 'Ω') || '—';
      ctx.fillText(`${initial} → ${final}`, 0, 2, maxWidth);
      ctx.fillText(`t = ${engineeringValue(comp.stepTime, 's') || '—'}`, 0, 18, maxWidth);
    } else {
      ctx.fillText(engineeringValue(comp.value, 'Ω') || '—', 0, 10, maxWidth);
    }
  } else if (triangle || sum) {
    const gain = typeof comp.gain === 'number' ? String(+comp.gain.toPrecision(4)) : 'K';
    ctx.font = '600 18px "Segoe UI", sans-serif';
    ctx.fillText(sum ? 'Σ' : comp.type === 'Comparator' ? '>' : gain, 0, 0, triangle ? 32 : 18);
  } else {
    drawFunction(ctx, comp.type);
  }
}

export const SchematicCanvas: React.FC<SchematicCanvasProps> = ({
  document: committed,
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
  onOpenPeerInstance,
  onOpenCBlock,
  onDoubleClickComponent,
}) => {
  const [preview, setPreview] = useState<{ base: SchematicDocument; next: SchematicDocument } | null>(null);
  const [review, setReview] = useState<{
    context: RouteEditContext; selected?: string; scope: RouteScope; action: RouteAction;
    plan: RoutePreview; next: SchematicDocument;
  } | null>(null);
  const active = review && !readOnly && review.context.document === committed ? review : null;
  const document = active?.next ?? (preview?.base === committed ? preview.next : committed);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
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
  const wirePress = useRef<{ start: Point; id: number; pin: WorldPortInfo; tap?: Point } | null>(null);
  const [wireError, setWireError] = useState('');
  const [selectionBox, setSelectionBox] = useState<Rect | null>(null);
  const clipboard = useRef<{ selection: CanvasSelection; pasted: number } | null>(null);
  const [hoverPointWorld, setHoverPointWorld] = useState<Point | null>(null);
  const [hoverPort, setHoverPort] = useState<WorldPortInfo | null>(null);
  const [hoverHandle, setHoverHandle] = useState<HoverWireHandle | null>(null);
  const [resizeCursor, setResizeCursor] = useState('');
  const corners = useMemo(() => readOnly || activePlacementType || pendingWireStart
    ? [] : resizeHandles(document, selectedIds), [document, selectedIds, readOnly, activePlacementType, pendingWireStart]);
  const cornerAt = (at: Point, zoom: number) => {
    const corner = corners.find(c => Math.abs(c.x - at.x) * zoom <= 6 && Math.abs(c.y - at.y) * zoom <= 6);
    // 缩小视图后，手柄的点击范围可能覆盖相邻端子，优先保留更近的接线点。
    if (corner && !hitTestPort(worldPorts, at, Math.min(10, Math.hypot(corner.x - at.x, corner.y - at.y)))) return corner;
  };
  const [alignGuide, setAlignGuide] = useState<{ axis: 'x' | 'y'; value: number } | null>(null);
  const activeSegmentRef = useRef<{ key: string; segmentIndex: number } | null>(null);
  type DragTransaction = { base: SchematicDocument; pending?: CanvasCommand; guides?: RouteGuide[] };

  const dragRef = useRef<
    | { mode: 'none' }
    | DragTransaction & { mode: 'resize'; handle: ResizeHandle; startWorld: Point; pointerId: number; wiring: MoveWiring }
    | DragTransaction & { mode: 'select'; startScreen: Point; viewport: ViewportState; pointerId: number; append: boolean }
    | DragTransaction & { mode: 'pan'; startScreen: Point; startViewport: ViewportState; original: ViewportState }
    | DragTransaction & {
        mode: 'moveNode';
        wiring: MoveWiring;
        nodes: { kind: 'component' | 'instance' | 'port'; id: string; placement: NodePlacement }[];
        startWorld: Point;
        origPlacement: NodePlacement;
      }
    | DragTransaction & {
        mode: 'dragWireHandle';
        routing: RouteEditContext;
        wire: EditableWireInfo;
        segmentIndex: number;
        basePath: Point[];
        grabWorld: Point;
        startScreen: Point;
        prevLayout: WireViewLayout | undefined;
        splitMode: boolean;
        moved: boolean;
        alignX: number[];
        alignY: number[];
      }
    | DragTransaction & {
        mode: 'dragWireCorner';
        routing: RouteEditContext;
        wire: EditableWireInfo;
        vertexIndex: number;
        basePath: Point[];
        prevLayout: WireViewLayout | undefined;
        alignX: number[];
        alignY: number[];
      }
  >({ mode: 'none' });

  const worldPorts = useMemo(() => resolveAllWorldPorts(document), [document]);
  const basePaths = useMemo(() => buildBasePaths(document, worldPorts), [document, worldPorts]);

  const scene = useMemo(() => validation.circuit
    ? buildCircuitScene(document, validation.circuit, worldPorts, basePaths)
    : undefined, [document, validation.circuit, worldPorts, basePaths]);
  const wiring = useMemo(() => buildScopeWiring(document, worldPorts, basePaths, scene),
    [document, worldPorts, basePaths, scene]);
  const { wirePaths } = wiring;
  const resolveEditableWire = (selId: string): EditableWireInfo | undefined => {
    const conductor = scene?.conductors.find((c) => c.key === selId);
    if (conductor) {
      const stored = document.view?.wires[conductor.layoutKey];
      return {
        key: conductor.key,
        layoutKey: conductor.layoutKey,
        path: conductor.path,
        netId: conductor.netId,
        tap: stored?.tap,
        tapSlide: wiring.tapParents.get(conductor.layoutKey),
      };
    }
    const signal = wiring.signalSegments.get(selId);
    if (signal) {
      const layoutKey = signal.edge.wireId ?? signal.wireIds[0] ?? selId;
      return { key: selId, layoutKey, path: signal.path,
        tap: document.view?.wires[layoutKey]?.tap, tapSlide: wiring.tapParents.get(layoutKey) };
    }
    const pts = wirePaths.get(selId);
    if (!pts || pts.length < 2) return undefined;
    const stored = document.view?.wires[selId];
    return {
      key: selId,
      layoutKey: selId,
      path: pts,
      tap: stored?.tap,
      tapSlide: wiring.tapParents.get(selId),
    };
  };
  // 只有显式的网络定位或元件选择才高亮网络，点线只高亮相邻接点间的路径。
  const activeNetIds = useMemo(() => {
    const set = new Set<string>();
    if (highlightedNetId) set.add(highlightedNetId);
    if (validation.circuit) {
      for (const id of selectedIds) {
        for (const net of validation.circuit.nets) {
          if (net.terminals.some((t) => t.componentId === id)) {
            set.add(net.netId);
          }
        }
      }
    }
    return set;
  }, [highlightedNetId, selectedIds, validation]);

  const latestRef = useRef({
    document,
    corners,
    wiring,
    scene,
    worldPorts,
    validation,
    selectedIds,
    wirePaths,
    activeNetIds,
    hoverPort,
    hoverHandle,
    alignGuide,
    pendingWireStart,
    hoverPointWorld,
  });
  latestRef.current = {
    document,
    corners,
    wiring,
    scene,
    worldPorts,
    validation,
    selectedIds,
    wirePaths,
    activeNetIds,
    hoverPort,
    hoverHandle,
    alignGuide,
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
      scene: currentScene,
      worldPorts: pins,
      validation: val,
      selectedIds: selIds,
      wirePaths: wPaths,
      activeNetIds: netSet,
      hoverPort: hovered,
      hoverHandle: hoveredHandle,
      alignGuide: currentGuide,
      pendingWireStart: wireStart,
      hoverPointWorld: hoverWorld,
    } = latestRef.current;

    const viewport = viewportFor(doc);
    canvas.dataset.zoom = String(viewport.zoom);
    canvas.dataset.panX = String(viewport.panX);
    canvas.dataset.panY = String(viewport.panY);
    canvas.dataset.ports = JSON.stringify(pins.map(p => ({ ...endpoint(p), domain: p.resolved.domain, role: p.resolved.role,
      direction: p.resolved.port.direction, ...worldToScreen(p.position, viewport) })));
    // 桌面交互测试按需读取与命中检测一致的路径，正常绘制不序列化整张线网。
    if (canvas.dataset.inspectWires === '1') {
      const address = ({ componentId, instanceId, portId }: ConnectionEndpoint) => ({ instanceId: componentId ?? instanceId, portId });
      canvas.dataset.wires = JSON.stringify((doc.connections ?? []).flatMap((conn, i) => {
        const path = wPaths.get(getConnectionId(conn, i));
        return path && path.length > 1 ? [{
          from: address(conn.from), to: address(conn.to), path: path.map(p => worldToScreen(p, viewport)),
        }] : [];
      }));
      canvas.dataset.routeGraphs = JSON.stringify([...(currentScene?.routeGraphs.values() ?? []), ...currentWiring.routeGraphs.values()]);
    } else {
      delete canvas.dataset.wires;
      delete canvas.dataset.routeGraphs;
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
    const byWire = new Map(conns.map((c, i) => [getConnectionId(c, i), c]));
    const affected = new Set(selIds.flatMap(id => currentWiring.signalSegments.get(id)?.wireIds ?? []));
    const targetPins = new Set([...affected].flatMap(id => {
      const c = byWire.get(id);
      const port = c && findWorldPortForEndpoint(pins, c.to);
      return port ? [port] : [];
    }));
    canvas.dataset.selectedSignalConnections = JSON.stringify([...affected]);

    // 3. Wires
    const drawWire = (connId: string, pts: Point[], isSelected: boolean, arrowhead: boolean) => {
      const conn = byWire.get(connId);
      if (!conn || pts.length < 2) return;

      const fromWp = findWorldPortForEndpoint(pins, conn.from);
      const measurement = currentWiring.measurements.has(connId);
      const role = measurement ? 'measurement' : fromWp?.resolved.role ?? 'signal';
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
      if (isLoop) {
        ctx.strokeStyle = COLORS.loop;
        ctx.lineWidth = 3;
        ctx.setLineDash([7, 4]);
      } else if (isSelected) {
        ctx.strokeStyle = COLORS.selected;
        ctx.lineWidth = 3.5;
      } else if (isError) {
        ctx.strokeStyle = COLORS.error;
        ctx.lineWidth = 2.6;
      } else if (isNetHighlighted) {
        ctx.strokeStyle = COLORS.selected;
        ctx.lineWidth = 2.5;
      } else {
        ctx.strokeStyle = portColor(role);
        ctx.lineWidth = role === 'terminal' ? 1.85 : 1.55;
      }

      ctx.beginPath();
      ctx.moveTo(pts[0].x, pts[0].y);
      for (let i = 1; i < pts.length; i += 1) {
        ctx.lineTo(pts[i].x, pts[i].y);
      }
      ctx.stroke();
      ctx.restore();

      // Arrowhead for directed signal/trigger connections
      if (arrowhead && role !== 'terminal' && pts.length >= 2) {
        const pEnd = pts[pts.length - 1];
        const pPrev = pts[pts.length - 2];
        const angle = Math.atan2(pEnd.y - pPrev.y, pEnd.x - pPrev.x);
        const length = Math.hypot(pEnd.x - pPrev.x, pEnd.y - pPrev.y);
        // 长直段的方向标放在线段中间，不让连接端子的圆点遮挡箭头。
        const inset = length >= 72 ? length / 2 - 6 : length > 20 ? 6 : 0;
        const arrow = length >= 24 ? 10 : 7;
        ctx.save();
        ctx.fillStyle = isLoop ? COLORS.loop : isError ? COLORS.error : isSelected ? COLORS.selected : portColor(role);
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
    };
    // 共享信号段仅画一次，在实际到达接收端的末段画箭头。
    const rendered = new Set<string>();
    for (const [id, segment] of currentWiring.signalSegments) {
      const { wireIds, targets, path, traversals } = segment;
      const key = targets[0] ?? wireIds.find(w => !currentWiring.measurements.has(w)) ?? wireIds[0];
      if (!key) continue;
      for (const wireId of wireIds) rendered.add(wireId);
      const selected = selectedSet.has(id) || wireIds.some(w => affected.has(w) || selectedSet.has(w));
      const reverse = targets.length && traversals.get(key)?.at(-1)?.reverse;
      drawWire(key, reverse ? [...path].reverse() : path, selected, !!targets.length);
    }
    for (const [id, path] of wPaths) if (!rendered.has(id)) drawWire(id, path, selectedSet.has(id), true);
    if (currentScene) drawNetLayer(ctx, currentScene, netSet, COLORS);
    const selectedConductors = new Set<string>();
    for (const id of selIds) {
      const conductor = currentScene?.conductors.find(c => c.key === id);
      if (conductor) {
        for (const key of electricalBranch(conductor.graph, id)?.keys ?? [id]) selectedConductors.add(key);
      }
    }
    for (const edge of currentScene?.conductors ?? []) {
      if (!selectedConductors.has(edge.key)) continue;
      ctx.save();
      ctx.lineJoin = 'round';
      ctx.lineCap = 'round';
      ctx.strokeStyle = COLORS.selected;
      ctx.lineWidth = 3.5;
      ctx.beginPath();
      edge.path.forEach(({ x, y }, i) => i ? ctx.lineTo(x, y) : ctx.moveTo(x, y));
      ctx.stroke();
      ctx.restore();
    }
    if (!readOnly) {
      for (const selId of selIds) {
        const edge = currentScene?.conductors.find((c) => c.key === selId);
        const pts = edge?.path ?? currentWiring.signalSegments.get(selId)?.path ?? wPaths.get(selId);
        if (pts && pts.length >= 2) drawWireHandles(ctx, selId, pts, hoveredHandle);
      }
    }
    if (currentGuide) {
      const topLeft = screenToWorld({ x: 0, y: 0 }, viewport);
      const botRight = screenToWorld({ x: width, y: height }, viewport);
      ctx.save();
      ctx.strokeStyle = COLORS.selected;
      ctx.globalAlpha = 0.55;
      ctx.lineWidth = 1 / viewport.zoom;
      ctx.setLineDash([4 / viewport.zoom, 4 / viewport.zoom]);
      ctx.beginPath();
      if (currentGuide.axis === 'x') {
        ctx.moveTo(currentGuide.value, topLeft.y);
        ctx.lineTo(currentGuide.value, botRight.y);
      } else {
        ctx.moveTo(topLeft.x, currentGuide.value);
        ctx.lineTo(botRight.x, currentGuide.value);
      }
      ctx.stroke();
      ctx.restore();
    }
    for (const gap of currentScene?.gaps ?? []) {
      ctx.save();
      ctx.fillStyle = COLORS.bg;
      ctx.strokeStyle = COLORS.error;
      ctx.lineWidth = 1.8 / viewport.zoom;
      for (const p of [gap.a, gap.b]) {
        ctx.beginPath();
        ctx.arc(p.x, p.y, 4.5 / viewport.zoom, 0, 2 * Math.PI);
        ctx.fill();
        ctx.stroke();
      }
      ctx.restore();
    }
    for (const { point: tap, wireIds } of currentWiring.signalJunctions) {
      ctx.fillStyle = wireIds.some(id => affected.has(id) || selectedSet.has(id)) ? COLORS.selected
        : wireIds.every(id => currentWiring.measurements.has(id)) ? COLORS.measurement
        : COLORS.wireSignal;
      ctx.beginPath();
      ctx.arc(tap.x, tap.y, 4, 0, Math.PI * 2);
      ctx.fill();
    }

    // 4. Live pending wire preview
    const terminalCandidate = wireStart && hovered && pins.includes(hovered) &&
      (wireStart.resolved.ownerId !== hovered.resolved.ownerId || wireStart.resolved.port.portId !== hovered.resolved.port.portId)
      ? currentWiring.connect(wireStart, hovered) : undefined;
    const origin = wirePress.current?.tap;
    const branch = wireStart && hoverWorld && !hovered && !origin
      ? currentWiring.branch(wireStart, hoverWorld, 7 / viewport.zoom) : undefined;
    const candidate = terminalCandidate ?? (branch && 'connection' in branch ? branch : undefined);
    const snap = candidate && 'tap' in candidate ? candidate.tap : undefined;
    const reject = candidate && 'error' in candidate ? candidate.error : undefined;
    if (wireStart && hoverWorld) {
      const previewPts = routeOrthogonalWire({
        start: origin ?? wireStart.position,
        startSide: origin ? undefined : wireStart.side,
        end: snap ?? (candidate && hovered ? hovered.position : hoverWorld),
        endSide: !snap && candidate && hovered ? hovered.side : undefined,
        obstacles: getDocumentObstacleRects(doc),
        gridSize,
      });
      if (previewPts.length >= 2) {
        ctx.save();
        ctx.strokeStyle = reject ? COLORS.error : portColor(wireStart.resolved.role);
        ctx.lineWidth = 1.8;
        ctx.setLineDash([5, 4]);
        ctx.beginPath();
        ctx.moveTo(previewPts[0].x, previewPts[0].y);
        for (let i = 1; i < previewPts.length; i += 1) {
          ctx.lineTo(previewPts[i].x, previewPts[i].y);
        }
        ctx.stroke();
        if (snap || origin) {
          const p = snap ?? origin!;
          ctx.fillStyle = COLORS.selected;
          ctx.beginPath();
          ctx.arc(p.x, p.y, 5 / viewport.zoom, 0, Math.PI * 2);
          ctx.fill();
        }
        ctx.restore();
      }
    }

    const bottomPins = new Set(pins.filter(p => p.side === 'bottom').map(p => p.resolved.ownerId));
    const voltageSources = new Set(pins.filter(p => p.resolved.port.portId === 'ref' && p.resolved.role === 'terminal')
      .map(p => p.resolved.ownerId));
    const switches = new Set(doc.components?.filter(c => isPowerSwitch(c.type)).map(c => c.id));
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
        drawCircuitGlyph(ctx, comp, placement, isWiringV2(doc));
        continue;
      }

      ctx.save();
      ctx.fillStyle = isSelected ? COLORS.selectedFill : COLORS.bg;
      ctx.lineWidth = isSelected || isError || isLoop ? 2.25 : 1.55;
      ctx.strokeStyle = isError ? COLORS.error : isLoop ? COLORS.loop : isSelected ? COLORS.selected : COLORS.text;
      if (isLoop) ctx.setLineDash([6, 3]);
      drawControlGlyph(ctx, comp, placement, size, currentWiring.resistanceSources.has(comp.id),
        comp.type === 'PWM' && voltageSources.has(comp.id));
      ctx.restore();
      if (!isNetworkTag(comp.type)) caption(comp.id, rect);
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
      const symbolScale = Math.min(1, rect.width / 64, rect.height / 48);
      ctx.scale(symbolScale, symbolScale);
      ctx.fillStyle = ctx.strokeStyle;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.strokeRect(-22, -12, 14, 12);
      trace(ctx, [-8, -6], [8, -6]);
      ctx.strokeRect(8, -12, 14, 12);
      ctx.font = '500 13px "Segoe UI", sans-serif';
      ctx.fillText(inst.targetProjectId, 0, 12, (rect.width - 24) / symbolScale);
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
      ctx.strokeStyle = isSelected ? COLORS.selected : portColor(classifyPort(undefined, p).role);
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
      if (wp.resolved.ownerKind === 'instance') {
        const { side, position } = wp;
        const horizontal = side === 'left' || side === 'right';
        ctx.save();
        ctx.fillStyle = COLORS.text;
        ctx.textAlign = horizontal ? side === 'left' ? 'left' : 'right' : 'center';
        ctx.textBaseline = 'middle';
        ctx.font = '500 11px "Microsoft YaHei", sans-serif';
        ctx.fillText(wp.resolved.port.name || wp.resolved.port.portId,
          position.x + (side === 'left' ? 10 : side === 'right' ? -10 : 0),
          position.y + (side === 'top' ? 11 : side === 'bottom' ? -11 : 0), 44);
        ctx.restore();
      }
      const isStart =
        wireStart &&
        wireStart.resolved.ownerId === wp.resolved.ownerId &&
        wireStart.resolved.port.portId === wp.resolved.port.portId;
      const active = isStart || wp === hovered || targetPins.has(wp);
      const selected = selectedSet.has(wp.resolved.ownerId);
      if (!active && currentScene?.connected.has(wp) && !selected && !switches.has(wp.resolved.ownerId) &&
          !voltageSources.has(wp.resolved.ownerId)) continue;
      const { role } = wp.resolved;
      const color = wp === hovered && reject ? COLORS.error : active || selected ? COLORS.selected : portColor(role);
      const r = active ? 5 : role === 'terminal' ? 3.3 : 4;
      ctx.save();
      ctx.translate(wp.position.x, wp.position.y);
      if (targetPins.has(wp)) {
        ctx.strokeStyle = COLORS.selected;
        ctx.lineWidth = 2 / viewport.zoom;
        ctx.beginPath();
        ctx.arc(0, 0, r + 4 / viewport.zoom, 0, Math.PI * 2);
        ctx.stroke();
      }
      ctx.fillStyle = active || wp.resolved.port.direction === 'output' ? color : COLORS.bg;
      ctx.strokeStyle = color;
      ctx.lineWidth = 1.6;
      ctx.beginPath();
      if (role === 'signal' || role === 'trigger') {
        const out = wp.resolved.ownerKind === 'projectPort' ? wp.resolved.port.direction === 'input' : wp.resolved.port.direction === 'output';
        ctx.rotate((['right', 'bottom', 'left', 'top'].indexOf(wp.side) + (out ? 0 : 2)) * Math.PI / 2);
        ctx.moveTo(r, 0);
        ctx.lineTo(-r, -r);
        ctx.lineTo(-r, r);
        ctx.closePath();
      } else ctx.arc(0, 0, r, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();
      ctx.restore();
    }

    ctx.restore(); // end world transform

    // 按屏幕像素绘制，画布缩放不会改变手柄的可点击大小。
    ctx.save();
    ctx.fillStyle = COLORS.bg;
    ctx.strokeStyle = COLORS.selected;
    ctx.lineWidth = 1.5;
    for (const corner of latestRef.current.corners) {
      const { x, y } = worldToScreen(corner, viewport);
      ctx.fillRect(x - 3.5, y - 3.5, 7, 7);
      ctx.strokeRect(x - 3.5, y - 3.5, 7, 7);
    }
    ctx.restore();

    if (hovered && pins.includes(hovered)) {
      const label = reject ?? portHint(hovered);
      const p = worldToScreen(hovered.position, viewport);
      ctx.font = '12px "Segoe UI", sans-serif';
      const w = Math.min(width - 8, ctx.measureText(label).width + 16);
      const x = Math.max(4, Math.min(width - w - 4, p.x - w / 2));
      const y = p.y < 42 ? p.y + 14 : p.y - 39;
      drawRoundedRect(ctx, x, y, w, 24, 4);
      ctx.fillStyle = reject ? COLORS.error : COLORS.text;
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
  }, [document, validation, selectedIds, corners, pendingWireStart, hoverPointWorld, hoverPort, hoverHandle, alignGuide, highlightedNetId]);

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
    if (dragRef.current.mode === 'select') {
      dragRef.current = { mode: 'none' };
      setSelectionBox(null);
    }
    const rect = canvasRef.current!.getBoundingClientRect();
    zoomAt(e.deltaY < 0 ? 1.15 : 1 / 1.15, { x: e.clientX - rect.left, y: e.clientY - rect.top });
  };

  const cancelWire = () => {
    wirePress.current = null;
    setPendingWireStart(null);
    setHoverPointWorld(null);
    setWireError('');
  };

  useEffect(cancelWire, [document.kind, document.projectId, activePlacementType, readOnly]);

  const [pickup, setPickup] = useState<ElectricalPickup>();
  useEffect(() => { setPickup(undefined); }, [document.kind, document.projectId, readOnly]);
  const finishWire = (result: ReturnType<typeof wiring.connect>) => {
    cancelWire();
    if ('error' in result) return setWireError(result.error);
    if (result.pickup) return setPickup(result.pickup);
    const plan = planCanvasConnection(document, result.connection, result.tap);
    if ('error' in plan) return setWireError(plan.error);
    if ('duplicate' in plan) return;
    onExecuteCommand(plan.command);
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
    const shared = isWiringV2(document) ? isWiredSignalBlock(type) : isLocalSignalBlock(type);
    if (!descriptor || descriptor.type !== type || (!shared &&
        (descriptor.domain === 'control') !== (document.kind === 'control'))) return;
    place(type, toWorldFromPointer(e));
  };

  const compatible = pendingWireStart ? (p: WorldPortInfo) => 'connection' in wiring.connect(pendingWireStart, p) : undefined;
  const selectedEdge = selectedIds.length === 1 ? scene?.conductors.find(c => c.key === selectedIds[0]) : undefined;
  const selectedEditableWire = selectedIds.length === 1 ? resolveEditableWire(selectedIds[0]) : undefined;
  const selectedHasCustomWaypoints = Boolean(
    selectedEditableWire && (document.view?.wires[selectedEditableWire.layoutKey]?.waypoints?.length ?? 0) > 0,
  );
  const lastGap = scene?.gaps.at(-1);

  const hitSelectedWireHandle = (
    worldPt: Point,
    zoom: number,
  ): { wire: EditableWireInfo; kind: 'corner' | 'midpoint' | 'segment'; index: number; orientation?: 'horizontal' | 'vertical' } | undefined => {
    if (pendingWireStart || readOnly) return undefined;
    const cornerTol = 8 / zoom;
    const midTol = 9 / zoom;
    for (const selId of selectedIds) {
      const wire = resolveEditableWire(selId);
      if (!wire) continue;
      for (const c of extractWireCornerHandles(wire.path)) {
        if (Math.hypot(worldPt.x - c.point.x, worldPt.y - c.point.y) <= cornerTol) {
          return { wire, kind: 'corner', index: c.vertexIndex };
        }
      }
      for (const h of extractWireSegmentHandles(wire.path)) {
        if (Math.hypot(worldPt.x - h.midpoint.x, worldPt.y - h.midpoint.y) <= midTol) {
          return { wire, kind: 'midpoint', index: h.segmentIndex, orientation: h.orientation };
        }
      }
    }
    if (!hitTestPort(worldPorts, worldPt, 10, compatible)) {
      const segTol = 7 / zoom;
      for (const selId of selectedIds) {
        const wire = resolveEditableWire(selId);
        if (!wire) continue;
        const nearest = findNearestWireSegment(wire.path, worldPt, segTol);
        if (nearest) {
          return { wire, kind: 'segment', index: nearest.segmentIndex, orientation: nearest.orientation };
        }
      }
    }
    return undefined;
  };

  const handlePointerDown: React.PointerEventHandler<HTMLElement> = (e) => {
    const canvas = canvasRef.current;
    if (!canvas || dragRef.current.mode === 'select') return;
    containerRef.current?.focus({ preventScroll: true });
    const rect = canvas.getBoundingClientRect();
    const screenPt: Point = { x: e.clientX - rect.left, y: e.clientY - rect.top };
    const viewport = viewportFor(document);
    const worldPt = screenToWorld(screenPt, viewport);
    wirePress.current = null;
    setWireError('');

    // Middle mouse or Alt+click -> Pan
    if (e.button === 1 || e.altKey) {
      dragRef.current = { mode: 'pan', base: committed, startScreen: screenPt, startViewport: viewport,
        original: document.view?.viewport ?? DEFAULT_VIEWPORT };
      e.currentTarget.setPointerCapture(e.pointerId);
      return;
    }

    // Placement mode
    if (activePlacementType && !readOnly) {
      place(activePlacementType, worldPt);
      return;
    }

    const corner = cornerAt(worldPt, viewport.zoom);
    if (corner && e.button === 0) {
      dragRef.current = { mode: 'resize', base: committed, handle: corner, startWorld: worldPt, pointerId: e.pointerId,
        wiring: { document, ports: worldPorts, scene, paths: wirePaths } };
      setResizeCursor(corner.cursor);
      setHoverPort(null);
      e.currentTarget.setPointerCapture(e.pointerId);
      return;
    }

    // 优先命中已选中连线的拐角手柄、中点手柄或线段本身（支持 Simulink 风格直接拖段与 Ctrl 折弯）
    const handleHit = hitSelectedWireHandle(worldPt, viewport.zoom);
    if (handleHit) {
      const { wire, kind, index } = handleHit;
      const { alignX, alignY } = collectAlignTargets(wire, worldPorts, scene);
      const stored = document.view?.wires[wire.layoutKey];
      const prevLayout = stored
        ? {
            waypoints: stored.waypoints.map((pt) => ({ x: pt.x, y: pt.y })),
            ...(stored.tap ? { tap: { x: stored.tap.x, y: stored.tap.y } } : {}),
          }
        : undefined;
      if (kind === 'corner') {
        dragRef.current = {
          mode: 'dragWireCorner',
          routing: { document, ports: worldPorts, scene, paths: wirePaths },
          wire,
          vertexIndex: index,
          basePath: wire.path.map((pt) => ({ ...pt })),
          prevLayout,
          alignX,
          alignY,
          base: committed,
        };
      } else {
        activeSegmentRef.current = { key: wire.key, segmentIndex: index };
        dragRef.current = {
          mode: 'dragWireHandle',
          routing: { document, ports: worldPorts, scene, paths: wirePaths },
          wire,
          segmentIndex: index,
          basePath: wire.path.map((pt) => ({ ...pt })),
          grabWorld: worldPt,
          startScreen: screenPt,
          prevLayout,
          splitMode: e.ctrlKey,
          moved: kind === 'midpoint',
          alignX,
          alignY,
          base: committed,
        };
      }
      e.currentTarget.setPointerCapture(e.pointerId);
      return;
    }

    const tolerance = 7 / viewport.zoom;
    const hit = hitTestDocument(document, worldPt, wirePaths, 10, tolerance, compatible);

    if (hit.kind === 'port') {
      if (readOnly) return;
      if (!pendingWireStart) {
        wirePress.current = { start: screenPt, id: e.pointerId, pin: hit.port };
        if (e.buttons & 1) e.currentTarget.setPointerCapture(e.pointerId);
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
      if (!readOnly && (hit.kind === 'wire' || (hit.kind === 'none' && (wiring.isScope(pendingWireStart) ||
          wiring.electricalAt(worldPt, tolerance))))) {
        finishWire(wiring.branch(pendingWireStart, worldPt, tolerance));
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
        : selectedIds.includes(selKey) ? [...selectedIds] : [selKey];
      onSelectionChange?.(nextSel);
      if (readOnly || !nextSel.includes(selKey)) return;

      const ownerKind = hit.kind === 'projectPort' ? 'port' : hit.kind;
      const nodeId = hit.kind === 'projectPort' ? hit.portId : hit.id;
      const origPlacement = resolveNodePlacement(document, ownerKind, nodeId);
      const nodes = [...new Set(nextSel)].flatMap(key => {
        const kind = key.startsWith('port:') ? 'port' as const
          : document.instances?.some(i => i.instanceId === key) ? 'instance' as const
          : document.components?.some(c => c.id === key) ? 'component' as const : undefined;
        if (!kind) return [];
        const id = kind === 'port' ? key.slice(5) : key;
        return [{ kind, id, placement: resolveNodePlacement(document, kind, id) }];
      });
      dragRef.current = {
        mode: 'moveNode',
        base: committed,
        wiring: { document, ports: worldPorts, scene, paths: wirePaths },
        nodes,
        startWorld: worldPt,
        origPlacement,
      };
      e.currentTarget.setPointerCapture(e.pointerId);
      return;
    }

    // 自动布出的电气线和显式线按同样的屏幕距离命中，不让附近的信号线抢走点击。
    const conductor = wiring.electricalAt(worldPt, tolerance);
    const explicit = hit.kind === 'wire' && nearestPath([{ path: wirePaths.get(hit.connectionId) ?? [] }], worldPt);
    if (conductor && (!explicit || conductor.distance <= explicit.distance)) {
      const { key, source } = conductor.target;
      onSelectionChange?.([key]);
      if (!readOnly) {
        wirePress.current = { start: screenPt, id: e.pointerId, pin: source, tap: conductor.tap };
        if (e.buttons & 1) e.currentTarget.setPointerCapture(e.pointerId);
      }
      return;
    }
    if (hit.kind === 'wire') {
      const selected = nearestPath(wiring.signalSegments.values(), worldPt, tolerance);
      onSelectionChange?.([selected?.target.edge.id ?? hit.connectionId]);
      return;
    }

    if (e.shiftKey && e.button === 0) {
      dragRef.current = {
        mode: 'select', base: committed, startScreen: screenPt, viewport,
        pointerId: e.pointerId, append: !!(e.ctrlKey || e.metaKey),
      };
      e.currentTarget.setPointerCapture(e.pointerId);
      return;
    }
    onSelectionChange?.([]);
    dragRef.current = { mode: 'pan', base: committed, startScreen: screenPt, startViewport: viewport,
      original: document.view?.viewport ?? DEFAULT_VIEWPORT };
    e.currentTarget.setPointerCapture(e.pointerId);
  };

  const handlePointerMove: React.PointerEventHandler<HTMLElement> = (e) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const screenPt: Point = { x: e.clientX - rect.left, y: e.clientY - rect.top };

    const press = wirePress.current;
    if (press?.tap && e.buttons === 1 && !pendingWireStart &&
        Math.hypot(screenPt.x - press.start.x, screenPt.y - press.start.y) >= 5) {
      setPendingWireStart(press.pin);
      setHoverPointWorld(toWorldFromPointer(e));
    } else if (pendingWireStart) {
      setHoverPointWorld(toWorldFromPointer(e));
    }

    const drag = dragRef.current;
    if (drag.mode === 'none') {
      const viewport = viewportFor(document);
      const point = screenToWorld(screenPt, viewport);
      const corner = cornerAt(point, viewport.zoom);
      setResizeCursor(corner?.cursor ?? '');
      const port = !corner && hitTestPort(worldPorts, point, 10, compatible);
      setHoverPort(port || null);
      if (!port && !activePlacementType && !pendingWireStart && !readOnly) {
        const hit = hitSelectedWireHandle(point, viewport.zoom);
        const nextHover: HoverWireHandle | null = hit
          ? hit.kind === 'corner'
            ? { kind: 'corner', wireKey: hit.wire.key, index: hit.index }
            : { kind: 'segment', wireKey: hit.wire.key, index: hit.index, orientation: hit.orientation! }
          : null;
        if (!sameHoverHandle(hoverHandle, nextHover)) setHoverHandle(nextHover);
      } else if (hoverHandle) {
        setHoverHandle(null);
      }
      return;
    }

    if (drag.mode === 'select') {
      if (drag.pointerId === e.pointerId && drag.base === committed) {
        setSelectionBox(selectionRect(drag.startScreen, screenPt));
      }
      return;
    }
    if (drag.base !== committed || (readOnly && drag.mode !== 'pan')) return;
    const previewCommand = (command?: CanvasCommand) => {
      const next = command?.apply(committed);
      if (command && next === committed && (drag.mode === 'moveNode' || drag.mode === 'resize')) {
        drag.pending = undefined;
        setPreview(null);
        setWireError('该位置的走线无法避开元件，请调整移动位置。');
        return;
      }
      if (drag.mode === 'moveNode' || drag.mode === 'resize') setWireError('');
      drag.pending = command;
      setPreview(next ? { base: committed, next } : null);
    };
    if (drag.mode === 'pan') {
      const dx = screenPt.x - drag.startScreen.x;
      const dy = screenPt.y - drag.startScreen.y;
      if (!dx && !dy) return previewCommand();
      previewCommand(
        createSetViewportCommand(drag.original, {
          ...drag.startViewport,
          panX: drag.startViewport.panX + dx,
          panY: drag.startViewport.panY + dy,
        }, ''),
      );
      return;
    }

    const viewport = viewportFor(document);
    const worldPt = screenToWorld(screenPt, viewport);
    const gridSize = document.view?.gridSize ?? DEFAULT_GRID_SIZE;
    const snap = document.view?.snapToGrid !== false;

    if (drag.mode === 'resize') {
      if (drag.pointerId !== e.pointerId) return;
      const { kind, id, placement } = drag.handle;
      const next = resizePlacement(drag.handle, {
        x: worldPt.x - drag.startWorld.x, y: worldPt.y - drag.startWorld.y,
      }, e.shiftKey);
      return previewCommand(next === placement ? undefined : {
        ...createMoveNodesCommand([{ kind, id, placement, next }], drag.wiring), label: `调整大小 ${id}`,
      });
    }

    if (drag.mode === 'moveNode') {
      const dx = worldPt.x - drag.startWorld.x;
      const dy = worldPt.y - drag.startWorld.y;
      const rawPos = { x: drag.origPlacement.x + dx, y: drag.origPlacement.y + dy };
      const finalPos = snap && !e.shiftKey ? snapPointToGrid(rawPos, gridSize) : rawPos;
      const grid = { x: finalPos.x - drag.origPlacement.x, y: finalPos.y - drag.origPlacement.y };
      const { shift, guides } = e.shiftKey ? { shift: grid, guides: [] } : alignRoutedMove(
        drag.wiring, new Set(drag.nodes.map(n => n.id)), { x: dx, y: dy }, grid, Math.min(8, 6 / viewport.zoom), drag.guides);
      const { x: shiftX, y: shiftY } = shift;
      drag.guides = guides;
      setAlignGuide(guides[0] ?? null);
      if ((!shiftX && !shiftY) || (!dx && !dy)) return previewCommand();
      previewCommand(createMoveNodesCommand(drag.nodes.map(({ kind, id, placement }) => ({
        kind, id, placement, next: { ...placement, x: placement.x + shiftX, y: placement.y + shiftY },
      })), drag.wiring));
      return;
    }

    const fineGrid = Math.max(1, Math.min(gridSize, WIRE_FINE_GRID));
    const snapOptions: WireSnapOptions = {
      gridSize: snap ? fineGrid : undefined,
      previousGuide: drag.guides?.[0],
      alignTolerance: e.shiftKey ? 0 : Math.min(8, 6 / viewport.zoom),
      disableGridSnap: e.shiftKey || !snap,
    };

    if (drag.mode === 'dragWireHandle') {
      const small = !drag.moved && Math.hypot(screenPt.x - drag.startScreen.x, screenPt.y - drag.startScreen.y) < 3;
      if (small && (drag.splitMode || e.shiftKey)) return;
      const opts: WireSnapOptions = { ...snapOptions, alignX: drag.alignX, alignY: drag.alignY };
      const planned = planRouteDrag(drag.routing, drag.wire.key, drag.basePath,
        { kind: 'segment', index: drag.segmentIndex, target: worldPt, split: drag.splitMode, grab: drag.grabWorld }, opts);
      if (small) {
        // 保留点击防抖，只在沿法向确实拖到另一条参考线时允许小于 3 像素的对齐。
        const guide = planned?.alignGuide;
        if (!planned?.command || !guide) return;
        const { axis, value } = guide;
        const delta = screenPt[axis] - drag.startScreen[axis];
        if (Math.abs(delta) < 2 || delta * (value - drag.basePath[drag.segmentIndex][axis]) <= 0 ||
            Math.abs(worldPt[axis] - value) * viewport.zoom > 0.5) return;
      }
      drag.moved = true;
      if (planned) {
        setWireError(planned.error ?? '');
        drag.guides = planned.alignGuide ? [planned.alignGuide] : [];
        setAlignGuide(planned.alignGuide ?? null);
        previewCommand(planned.command);
        return;
      }
      let nextPath: Point[];
      let nextTap: Point | undefined = drag.prevLayout?.tap;
      let guide: { axis: 'x' | 'y'; value: number } | null = null;
      if (drag.splitMode) {
        const res = splitAndDragWireSegment(drag.basePath, drag.segmentIndex, drag.grabWorld, worldPt, opts);
        nextPath = res.path;
        guide = res.alignGuide ?? null;
      } else {
        const slid = drag.wire.tapSlide
          ? computeTapSlideMove(drag.basePath, drag.segmentIndex, worldPt, drag.wire.tapSlide, opts)
          : null;
        if (slid) {
          nextPath = slid.path;
          nextTap = slid.tap;
          guide = slid.alignGuide ?? null;
        } else {
          const res = dragWireSegmentWithSnap(drag.basePath, drag.segmentIndex, worldPt, opts);
          nextPath = res.path;
          guide = res.alignGuide ?? null;
        }
      }
      setAlignGuide(guide);
      previewCommand(
        createSetWireLayoutCommand(
          drag.wire.layoutKey,
          drag.prevLayout,
          { waypoints: nextPath, ...(nextTap ? { tap: nextTap } : {}) },
        ),
      );
      return;
    }

    if (drag.mode === 'dragWireCorner') {
      const opts: WireSnapOptions = { ...snapOptions, alignX: drag.alignX, alignY: drag.alignY };
      const planned = planRouteDrag(drag.routing, drag.wire.key, drag.basePath,
        { kind: 'corner', index: drag.vertexIndex, target: worldPt }, opts);
      if (planned) {
        setWireError(planned.error ?? '');
        setAlignGuide(planned.alignGuide ?? null);
        previewCommand(planned.command);
        return;
      }
      const res = dragWireCornerHandle(drag.basePath, drag.vertexIndex, worldPt, opts);
      setAlignGuide(res.alignGuide ?? null);
      previewCommand(
        createSetWireLayoutCommand(
          drag.wire.layoutKey,
          drag.prevLayout,
          { waypoints: res.path, ...(drag.prevLayout?.tap ? { tap: drag.prevLayout.tap } : {}) },
        ),
      );
    }
  };

  const handlePointerUp: React.PointerEventHandler<HTMLElement> = (e) => {
    const press = wirePress.current;
    if (press && press.id === e.pointerId) {
      wirePress.current = null;
      if (readOnly || e.type === 'pointercancel') return cancelWire();
      const rect = canvasRef.current!.getBoundingClientRect();
      const distance = Math.hypot(e.clientX - rect.left - press.start.x, e.clientY - rect.top - press.start.y);
      if (distance < 5) {
        if (press.tap) cancelWire();
        return; // 轻点端子仍可按两次点击的方式接线。
      }
      const pt = toWorldFromPointer(e);
      const start = screenToWorld(press.start, viewportFor(document));
      const near = (p: Point, q: Point) => Math.hypot(p.x - q.x, p.y - q.y) <= 8 / viewportFor(document).zoom;
      const gap = scene?.gaps.find(({ a, b }) => (near(a, start) && near(b, pt)) || (near(b, start) && near(a, pt)));
      if (gap) {
        cancelWire();
        onExecuteCommand(editCanvasSegment(gap.graph, gap.key, true));
        onSelectionChange?.([]);
        return;
      }
      const end = hitTestPort(worldPorts, pt, 10, compatible);
      if (press.tap) {
        if (end) finishWire(wiring.branch(end, press.tap, 1e-5));
        else cancelWire();
      } else if (!end) finishWire(wiring.branch(press.pin, pt, 7 / viewportFor(document).zoom));
      else if (press.pin.resolved.ownerId === end.resolved.ownerId && press.pin.resolved.port.portId === end.resolved.port.portId) cancelWire();
      else finishWire(wiring.connect(press.pin, end));
      return;
    }
    if (dragRef.current.mode !== 'none') {
      const drag = dragRef.current;
      if (drag.mode === 'resize') {
        if (drag.pointerId !== e.pointerId) return;
        setResizeCursor('');
      }
      if (drag.mode === 'select') {
        if (e.pointerId !== drag.pointerId) return;
        setSelectionBox(null);
        if (e.type !== 'pointercancel' && drag.base === committed && canvasRef.current) {
          const rect = canvasRef.current.getBoundingClientRect();
          const end = { x: e.clientX - rect.left, y: e.clientY - rect.top };
          if (Math.hypot(end.x - drag.startScreen.x, end.y - drag.startScreen.y) >= 5) {
            const box = selectionRect(screenToWorld(drag.startScreen, drag.viewport), screenToWorld(end, drag.viewport));
            const enclosed = enclosedNodes(document, box);
            onSelectionChange?.(drag.append ? [...new Set([...selectedIds, ...enclosed])] : enclosed);
          }
        }
      }
      setPreview(null);
      if ((!readOnly || drag.mode === 'pan') && e.type !== 'pointercancel' && drag.base === committed && drag.pending) {
        onExecuteCommand(drag.pending);
      }
      dragRef.current = { mode: 'none' };
      setAlignGuide(null);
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

  const boundaryDialog = useRef<HTMLDialogElement>(null);
  const boundarySelection = document.components?.filter(c => selectedIds.includes(c.id) && isBoundaryTag(c.type)) ?? [];
  const removeSelection = (confirmed = false) => {
    cancelWire();
    if (boundarySelection.length && !confirmed) {
      boundaryDialog.current?.showModal();
      return;
    }
    const parts: string[] = [], lines: string[] = [];
    const signals = new Set<string>();
    const commands: CanvasCommand[] = [];
    for (const id of new Set(selectedIds)) {
      const edge = scene?.conductors.find(c => c.key === id);
      const signal = wiring.signalSegments.get(id);
      // 独立且完整的显式线仍直接删除原连接，分段或共享的导体按实际支路断开。
      if (edge && !wirePaths.has(id)) commands.push(editCanvasSegment(edge.graph, id));
      else if (signal) for (const wireId of signal.wireIds) signals.add(wireId);
      else if (wirePaths.has(id)) lines.push(id);
      else if (document.components?.some(c => c.id === id) || document.instances?.some(i => i.instanceId === id)) parts.push(id);
      else if (selectedIds.length > 1) return setWireError(`选区中的 ${id} 无法删除，请重新选择。`);
    }
    if (signals.size && !parts.length && !lines.length) commands.push(removeSignalConnections(wiring.signalSegments, [...signals]));
    else lines.push(...signals);
    if (parts.length || lines.length) commands.push(parts.length === 0 && lines.length === 1
      ? createRemoveConnectionCommand(lines[0]) : createRemoveSelectionCommand(parts, lines));
    if (!commands.length) return;
    const accepted = onExecuteCommand(commands.length === 1 ? commands[0] : createBatchCommand('删除所选对象', commands));
    if (accepted !== false) onSelectionChange?.([]);
  };

  const previewRoutes = (action: RouteAction, scope: RouteScope, selected?: string) => {
    if (readOnly || dragRef.current.mode !== 'none' || pendingWireStart) return;
    const context = active?.context ?? { document: committed, ports: worldPorts, scene, paths: wirePaths };
    const plan = planRouteAction(context, action, scope, selected);
    setReview({ context, selected, scope, action, plan, next: plan.command?.apply(committed) ?? committed });
  };
  const closeReview = (apply: boolean) => {
    if (apply && active?.plan.command && onExecuteCommand(active.plan.command) !== false) onSelectionChange?.([]);
    setReview(null);
    containerRef.current?.focus();
  };
  useEffect(() => {
    if (review && !active) setReview(null);
  }, [review, active]);

  const handleKeyDown: React.KeyboardEventHandler<HTMLDivElement> = (e) => {
    if (active) {
      e.stopPropagation();
      if (e.key === 'Escape') { e.preventDefault(); closeReview(false); }
      return;
    }
    if (shortcutsDisabled || e.defaultPrevented || e.currentTarget.ownerDocument.querySelector('dialog[open], [aria-modal="true"]')) return;
    if (dragRef.current.mode !== 'none') {
      if (e.key === 'Escape') {
        setSelectionBox(null);
        setResizeCursor('');
        setPreview(null);
        setAlignGuide(null);
        dragRef.current = { mode: 'none' };
      }
      return;
    }
    if (e.key === 'Escape' && (pendingWireStart || wireError)) {
      cancelWire();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !pendingWireStart) {
      const key = e.key.toLowerCase();
      if (!['c', 'v', 'd'].includes(key)) return;
      e.preventDefault();
      if (readOnly) return;
      try {
        if (key !== 'v') clipboard.current = { selection: copySelection(document, selectedIds), pasted: 0 };
        if (key === 'c') return setWireError('');
        if (!clipboard.current) return setWireError('请先在当前画布中复制元件或实例。');
        const distance = Math.max(40, 4 * (document.view?.gridSize ?? DEFAULT_GRID_SIZE)) * (clipboard.current.pasted + 1);
        const paste = planPaste(document, clipboard.current.selection, { x: distance, y: distance });
        if (onExecuteCommand(paste.command) !== false) {
          clipboard.current.pasted++;
          onSelectionChange?.(paste.ids);
          setWireError('');
        }
      } catch (err) {
        setWireError(err instanceof Error ? err.message : '无法复制或粘贴选区。');
      }
      return;
    }
    if ((e.key === 'r' || e.key === 'R') && selectedIds.length && !readOnly && !pendingWireStart) {
      const commands: CanvasCommand[] = [];
      for (const id of new Set(selectedIds)) {
        if (id.startsWith('port:')) commands.push(createRotateNodeCommand('port', id.slice(5)));
        else if (document.instances?.some(i => i.instanceId === id)) commands.push(createRotateNodeCommand('instance', id));
        else if (document.components?.some(c => c.id === id)) commands.push(createRotateNodeCommand('component', id));
        else return setWireError('选区包含无法旋转的对象。');
      }
      onExecuteCommand(commands.length === 1 ? commands[0] : createBatchCommand('旋转所选对象', commands));
      return;
    }
    if ((e.key === 'Delete' || e.key === 'Backspace') && !readOnly && selectedIds.length > 0) {
      e.preventDefault();
      removeSelection();
      return;
    }
    if (
      !readOnly &&
      !pendingWireStart &&
      selectedIds.length === 1 &&
      (e.key === 'ArrowUp' || e.key === 'ArrowDown' || e.key === 'ArrowLeft' || e.key === 'ArrowRight')
    ) {
      const wire = resolveEditableWire(selectedIds[0]);
      if (!wire || wire.path.length < 2) return;
      e.preventDefault();
      const targetOrient: 'horizontal' | 'vertical' =
        e.key === 'ArrowUp' || e.key === 'ArrowDown' ? 'horizontal' : 'vertical';
      const gridSize = document.view?.gridSize ?? DEFAULT_GRID_SIZE;
      const step = e.shiftKey ? 1 : Math.max(1, Math.min(gridSize, WIRE_FINE_GRID));
      const dx = e.key === 'ArrowLeft' ? -step : e.key === 'ArrowRight' ? step : 0;
      const dy = e.key === 'ArrowUp' ? -step : e.key === 'ArrowDown' ? step : 0;
      const handles = extractWireSegmentHandles(wire.path, 0);
      const preferred = activeSegmentRef.current?.key === wire.key
        ? handles.find((h) => h.segmentIndex === activeSegmentRef.current!.segmentIndex && h.orientation === targetOrient)
        : undefined;
      const fallback = handles
        .filter((h) => h.orientation === targetOrient)
        .sort((a, b) => b.length - a.length)[0];
      const chosen = preferred ?? fallback ?? handles[0];
      if (!chosen) return;
      const targetPos: Point = { x: chosen.midpoint.x + dx, y: chosen.midpoint.y + dy };
      const stored = document.view?.wires[wire.layoutKey];
      const prevLayout = stored
        ? {
            waypoints: stored.waypoints.map((pt) => ({ x: pt.x, y: pt.y })),
            ...(stored.tap ? { tap: { x: stored.tap.x, y: stored.tap.y } } : {}),
          }
        : undefined;
      const opts: WireSnapOptions = { disableGridSnap: true, alignTolerance: 0 };
      const planned = planRouteDrag({ document, ports: worldPorts, scene, paths: wirePaths }, wire.key, wire.path,
        { kind: 'segment', index: chosen.segmentIndex, target: targetPos, grab: chosen.midpoint }, opts);
      if (planned) {
        setWireError(planned.error ?? '');
        if (planned.command) onExecuteCommand(planned.command);
        return;
      }
      const slid = wire.tapSlide
        ? computeTapSlideMove(wire.path, chosen.segmentIndex, targetPos, wire.tapSlide, opts)
        : null;
      const nextPath = slid
        ? slid.path
        : dragWireSegmentWithSnap(wire.path, chosen.segmentIndex, targetPos, opts).path;
      const nextTap = slid ? slid.tap : prevLayout?.tap;
      activeSegmentRef.current = { key: wire.key, segmentIndex: chosen.segmentIndex };
      onExecuteCommand(
        createSetWireLayoutCommand(
          wire.layoutKey,
          prevLayout,
          { waypoints: nextPath, ...(nextTap ? { tap: nextTap } : {}) },
          undefined,
          `微调连线路径 ${wire.layoutKey}`,
        ),
      );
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
      {pickup && !readOnly && <MeterDialog doc={document} pickup={pickup} execute={onExecuteCommand} close={() => setPickup(undefined)} />}
      {!!boundarySelection.length && !readOnly && <dialog ref={boundaryDialog} data-testid="delete-boundary-confirm"
        aria-label="删除对外端口" onKeyDown={event => event.stopPropagation()}
        style={{ width: 360, maxWidth: '90vw', padding: 20, borderRadius: 8, border: '1px solid #94a3b8', color: '#1e334e' }}>
        <strong>删除对外端口</strong>
        <p>删除「{boundarySelection.map(c => String(c.tagName)).join('、')}」后，引用该模板的上一级实例将失去对应端口。
          如果只想修改名称，请在属性面板中改名，以保留已有接线。</p>
        <form method="dialog" style={{ display: 'flex', gap: 8, justifyContent: 'flex-end' }}>
          <button className="btn" type="submit" data-testid="cancel-boundary-delete">取消</button>
          <button className="btn btn-primary" type="button" data-testid="apply-boundary-delete" onClick={() => {
            boundaryDialog.current?.close();
            removeSelection(true);
          }}>确认删除</button>
        </form>
      </dialog>}
      <canvas
        ref={canvasRef}
        data-testid="schematic-canvas"
        aria-label={document.kind === 'circuit' ? '电路原理图' : '控制框图'}
        title="选中导线后拖动可平移整条直线，按住 Ctrl 只调整局部，按住 Shift 微调。移动元件时按住 Shift 可解除吸附。单选后拖动四角调整大小，按住 Shift 等比缩放。拖动空白处平移，滚轮缩放画布。按住 Shift 点击对象切换选中，拖动空白处框选。按住 Ctrl + Shift 拖动追加框选，按 Esc 取消。"
        data-selection-count={selectedIds.length}
        data-net-count={scene?.networks.length}
        data-selected-net={selectedEdge?.netId}
        data-selected-segment={selectedEdge && JSON.stringify(selectedEdge.path)}
        data-wire-gaps={scene?.gaps.length}
        data-electrical-taps={scene?.electricalTaps.size}
        data-junction-count={scene?.networks.reduce((n, net) => n + net.junctions.length, 0)}
        data-drive-count={scene?.driveCount}
        data-ref-count={scene?.refCount}
        data-sample-count={scene?.sampleCount}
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
        onLostPointerCapture={e => {
          const drag = dragRef.current;
          if (drag.mode !== 'none' && (!('pointerId' in drag) || drag.pointerId === e.pointerId)) {
            setAlignGuide(null);
            dragRef.current = { mode: 'none' };
            setSelectionBox(null);
            setResizeCursor('');
            setPreview(null);
          }
        }}
        onPointerLeave={() => {
          setHoverPort(null);
          if (dragRef.current.mode !== 'resize') setResizeCursor('');
          if (hoverHandle) setHoverHandle(null);
        }}
        onDoubleClick={handleDoubleClick}
        style={{
          display: 'block',
          width: '100%',
          height: '100%',
          touchAction: 'none',
          cursor: resizeCursor && corners.length ? resizeCursor
            : hoverHandle?.kind === 'corner'
              ? 'move'
              : hoverHandle?.kind === 'segment'
                ? hoverHandle.orientation === 'horizontal'
                  ? 'ns-resize'
                  : 'ew-resize'
                : activePlacementType || pendingWireStart || hoverPort
                  ? 'crosshair'
                  : 'default',
        }}
      />
      <div className="schematic-view-tools" data-testid="canvas-view-tools" role="group" aria-label="画布视图">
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
      {!readOnly && !pendingWireStart && !wireError && selectedIds.length === 1 && selectedEditableWire &&
        <button type="button" className="schematic-delete-wire" data-testid="canvas-delete-wire"
          onClick={() => removeSelection()} title="删除选中连线（Delete 或 Backspace）">删除连线</button>}
      {!readOnly && lastGap && !pendingWireStart && !wireError &&
        <button type="button" className="schematic-delete-wire" data-testid="canvas-reconnect-wire"
          style={{ left: selectedEditableWire ? 118 : 12, color: COLORS.selected, borderColor: COLORS.selected }}
          onClick={() => { onExecuteCommand(editCanvasSegment(lastGap.graph, lastGap.key, true)); onSelectionChange?.([]); }}
          title="接回最近断开的电气线段">接回线段</button>}
      {!readOnly && !pendingWireStart && !wireError && selectedEditableWire && selectedHasCustomWaypoints &&
        <button type="button" className="schematic-delete-wire" data-testid="canvas-reset-wire"
          style={{
            left: 118 + (lastGap ? 106 : 0),
            color: COLORS.selected,
            borderColor: COLORS.selected,
          }}
          onClick={() => {
            const routed = planRouteReset({ document, ports: worldPorts, scene, paths: wirePaths }, selectedEditableWire.key, selectedEditableWire.layoutKey);
            if (routed) { onExecuteCommand(routed); return; }
            const stored = document.view?.wires[selectedEditableWire.layoutKey];
            if (!stored) return;
            const prevLayout: WireViewLayout = {
              waypoints: stored.waypoints.map((pt) => ({ x: pt.x, y: pt.y })),
              ...(stored.tap ? { tap: { x: stored.tap.x, y: stored.tap.y } } : {}),
            };
            const nextLayout = stored.tap ? { waypoints: [], tap: { x: stored.tap.x, y: stored.tap.y } } : undefined;
            onExecuteCommand(createSetWireLayoutCommand(selectedEditableWire.layoutKey, prevLayout, nextLayout, undefined, '重置连线走线'));
          }}
          title="恢复自动布线">重置走线</button>}
      {!active && !readOnly && !pendingWireStart && !wireError && !preview && !activePlacementType &&
        <div className="schematic-view-tools schematic-route-tools" role="group" aria-label="走线操作">
          <button type="button" data-testid="canvas-tidy-routes" title="清理多余折点，保留手调通道和分叉"
            onClick={() => previewRoutes('tidy', selectedEditableWire ? 'wire' : 'sheet', selectedEditableWire?.key)}>整理走线</button>
          <button type="button" data-testid="canvas-reroute" title="预览新路径，整网操作可调整分叉和共用主干"
            onClick={() => previewRoutes('reroute', selectedEditableWire ? 'network' : 'sheet', selectedEditableWire?.key)}>重新布线</button>
        </div>}
      {active && <div className="schematic-route-review" onWheel={e => e.stopPropagation()}>
        <section role="dialog" aria-label="走线预览" data-testid="canvas-route-preview">
          <strong>{active.action === 'tidy' ? '整理走线' : '重新布线'}预览</strong>
          <label>范围
            <select autoFocus data-testid="canvas-route-scope" value={active.scope}
              onChange={e => previewRoutes(active.action, e.target.value as RouteScope, active.selected)}>
              <option value="wire" disabled={!active.selected}>选中导线</option>
              <option value="network" disabled={!active.selected}>选中网络</option>
              <option value="sheet">整个原理图</option>
            </select>
          </label>
          <p>{active.action === 'tidy' ? '保留手调通道和分叉。' : active.scope === 'wire'
            ? '只重算选中导线，固定两端。' : '可更换手调路径、调整分叉和共用主干。'}</p>
          <div role="status" data-testid="canvas-route-summary">
            {active.plan.changed.length ? '调整 ' + active.plan.changed.join('、') : '当前范围内没有更合适的路径。'}
            {active.plan.branches.map(line => <p key={line}>{line}</p>)}
            {active.plan.preserved.length > 0 && <p>保留原状　{active.plan.preserved.join('、')}</p>}
          </div>
          <footer>
            <button type="button" className="btn" data-testid="canvas-route-cancel" onClick={() => closeReview(false)}>取消</button>
            <button type="button" className="btn btn-primary" disabled={!active.plan.command}
              data-testid="canvas-route-apply" onClick={() => closeReview(true)}>应用</button>
          </footer>
        </section>
      </div>}
      {(wireError || pendingWireStart) && <div className="schematic-wire-hint" data-testid="canvas-wire-hint" role="status">
        {wireError || (pendingWireStart && `${portHint(pendingWireStart)}。点击目标完成连线，按 Esc 取消。`)}
      </div>}
      {!wireError && !pendingWireStart && !preview && !active && !!scene?.blockedPins.length &&
        <div className="schematic-wire-hint" data-testid="canvas-blocked-pins" role="status">
          引脚 {scene.blockedPins.join('、')} 被元件遮挡。电气连接已保留，移开重叠元件即可重新布线。
        </div>}
      {selectionBox && <div data-testid="canvas-selection-box" aria-hidden="true" style={{
        position: 'absolute', pointerEvents: 'none', boxSizing: 'border-box', zIndex: 4,
        left: selectionBox.x, top: selectionBox.y, width: selectionBox.width, height: selectionBox.height,
        border: `1px dashed ${COLORS.selected}`, background: 'rgba(33, 129, 224, 0.12)',
      }} />}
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
