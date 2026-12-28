import type { ComponentDecl, NodePlacement, Point } from './types.js';
import type { buildCircuitScene } from './circuitScene.js';

const units = new Map([['Voltage', 'V'], ['Current', 'A'], ['R', 'Ω'], ['L', 'H'], ['C', 'F']]);
const verticalSources = ['Voltage', 'Current', 'VCVS', 'VCCS', 'CCVS', 'CCCS', 'ControlledSource', 'ControlledVoltage', 'ControlledCurrent'];
const symbols = new Set([...units.keys(), 'VariableResistor', ...verticalSources, 'Switch', 'IGBT', 'MOSFET', 'Mosfet', 'Ground', 'Diode']);

export function hasCircuitGlyph(comp: ComponentDecl) {
  return symbols.has(comp.type) && !comp.ports?.length;
}

export function engineeringLabel(comp: ComponentDecl) {
  const unit = units.get(comp.type);
  return unit ? engineeringValue(comp.value, unit) : '';
}

export function engineeringValue(value: unknown, unit: string) {
  if (typeof value !== 'number' || !Number.isFinite(value)) return '';
  const scales = ['p', 'n', 'µ', 'm', '', 'k', 'M', 'G', 'T'];
  const power = value === 0 ? 0 : Math.max(-4, Math.min(4, Math.floor(Math.log10(Math.abs(value)) / 3)));
  const scaled = +(value / 1000 ** power).toPrecision(6);
  return `${scaled} ${scales[power + 4]}${unit}`;
}

interface Palette {
  text: string; muted: string; wireSignal: string; wirePhysical: string; bg: string; selected: string;
}

export function drawPartLabel(ctx: CanvasRenderingContext2D, comp: ComponentDecl, pos: NodePlacement, colors: Palette,
  scale: Point = { x: 1, y: 1 }, wiringV2 = false) {
  const igbt = comp.type === 'Switch' || comp.type === 'IGBT';
  const variable = comp.type === 'VariableResistor';
  const vertical = (comp.type === 'C' || verticalSources.includes(comp.type)) !==
    !!((pos.rotation ?? 0) % 180);
  const ground = comp.type === 'Ground';
  // 可变电阻的标识始终放在阻值信号端的对侧。
  const left = comp.type === 'Voltage' || comp.type === 'Current' || (variable && pos.rotation === 90) || (igbt && pos.rotation === 270);
  const value = engineeringLabel(comp);
  const sx = (pos.rotation ?? 0) % 180 ? scale.y : scale.x;
  const sy = (pos.rotation ?? 0) % 180 ? scale.x : scale.y;
  const x = vertical || ground ? pos.x + (left ? -27 : 24) * sx : pos.x;
  const y = ground ? pos.y + 5 : vertical ? pos.y - (value ? 9 : 0)
    : (variable && !pos.rotation) || (igbt && pos.rotation === 180) ? pos.y + 24 * sy + 8
    : pos.y - 18 * sy - (value ? 25 : 14);
  ctx.save();
  ctx.textAlign = vertical || ground ? (left ? 'right' : 'left') : 'center';
  ctx.textBaseline = 'middle';
  ctx.font = '600 15px Consolas, monospace';
  ctx.fillStyle = colors.text;
  ctx.fillText(igbt ? `${comp.id} · ${wiringV2 && comp.type === 'Switch' ? '开关' : 'IGBT'}` : comp.id, x, y, 96);
  if (value) {
    ctx.font = '14px Segoe UI, sans-serif';
    ctx.fillStyle = colors.muted;
    ctx.fillText(value, x, y + 18, 96);
  }
  ctx.restore();
}

function strokePath(ctx: CanvasRenderingContext2D, path: Point[]) {
  ctx.beginPath();
  ctx.moveTo(path[0].x, path[0].y);
  for (const p of path.slice(1)) ctx.lineTo(p.x, p.y);
  ctx.stroke();
}

function dot(ctx: CanvasRenderingContext2D, p: Point) {
  ctx.beginPath();
  ctx.arc(p.x, p.y, 4, 0, 2 * Math.PI);
  ctx.fill();
}

export function drawNetLayer(ctx: CanvasRenderingContext2D, scene: ReturnType<typeof buildCircuitScene>,
  highlighted: ReadonlySet<string>, colors: Palette) {
  ctx.save();
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  for (const net of scene.networks) {
    const active = highlighted.has(net.netId);
    ctx.strokeStyle = ctx.fillStyle = active ? colors.selected : colors.wirePhysical;
    ctx.lineWidth = active ? 3 : 2;
    for (const branch of net.branches) strokePath(ctx, branch);
    for (const p of net.junctions) dot(ctx, p);
    if (net.ground) {
      const { x, y } = net.ground;
      ctx.strokeStyle = active ? colors.selected : colors.text;
      if (!net.separateGroundLead) strokePath(ctx, [{ x, y }, { x, y: y + 24 }]);
      for (let i = 0; i < 3; i++) {
        const half = 14 - 5 * i;
        strokePath(ctx, [{ x: x - half, y: y + 24 + 5 * i }, { x: x + half, y: y + 24 + 5 * i }]);
      }
    }
  }
  ctx.restore();
}
