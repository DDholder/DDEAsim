import type { ComponentDecl, NodePlacement, Point } from './types.js';
import type { buildCircuitScene } from './circuitScene.js';

const units = new Map([['Voltage', 'V'], ['Current', 'A'], ['R', 'Ω'], ['L', 'H'], ['C', 'F']]);
const symbols = new Set([...units.keys(), 'VariableResistor', 'VCVS', 'VCCS', 'ControlledSource', 'Switch', 'IGBT', 'MOSFET', 'Ground', 'Diode']);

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

export function drawPartLabel(ctx: CanvasRenderingContext2D, comp: ComponentDecl, pos: NodePlacement, colors: Palette) {
  const igbt = comp.type === 'Switch' || comp.type === 'IGBT';
  const variable = comp.type === 'VariableResistor';
  const vertical = ['Voltage', 'Current', 'C', 'VCVS', 'VCCS', 'ControlledSource'].includes(comp.type) !==
    !!((pos.rotation ?? 0) % 180);
  const ground = comp.type === 'Ground';
  // 可变电阻的标识始终放在阻值信号端的对侧。
  const left = comp.type === 'Voltage' || comp.type === 'Current' || (variable && pos.rotation === 90) || (igbt && pos.rotation === 270);
  const value = engineeringLabel(comp);
  const x = vertical || ground ? pos.x + (left ? -27 : 24) : pos.x;
  const y = ground ? pos.y + 5 : vertical ? pos.y - (value ? 9 : 0)
    : (variable && !pos.rotation) || (igbt && pos.rotation === 180) ? pos.y + 32 : pos.y - (value ? 43 : 32);
  ctx.save();
  ctx.textAlign = vertical || ground ? (left ? 'right' : 'left') : 'center';
  ctx.textBaseline = 'middle';
  ctx.font = '600 15px Consolas, monospace';
  ctx.fillStyle = colors.text;
  ctx.fillText(igbt ? `${comp.id} · IGBT` : comp.id, x, y, 96);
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
  for (const { role, path, label, pwm } of scene.signals) {
    // 信号跨越回流线留空隙，不画结点；只有实际采样端有抽头。
    ctx.lineWidth = 8;
    ctx.strokeStyle = colors.bg;
    strokePath(ctx, path);
    ctx.lineWidth = 1.8;
    ctx.strokeStyle = ctx.fillStyle = role === 'legacyPwm' ? colors.wirePhysical : colors.wireSignal;
    strokePath(ctx, path);
    ctx.setLineDash([]);
    if (role === 'sample') {
      ctx.fillStyle = colors.wirePhysical;
      dot(ctx, path[0]);
    }
    const end = path[path.length - 1], prev = path[path.length - 2];
    if (!prev) continue;
    ctx.fillStyle = ctx.strokeStyle;
    ctx.save();
    ctx.translate(end.x, end.y);
    ctx.rotate(Math.atan2(end.y - prev.y, end.x - prev.x));
    ctx.beginPath();
    ctx.moveTo(-5, 0);
    ctx.lineTo(-18, -5.8);
    ctx.lineTo(-18, 5.8);
    ctx.fill();
    ctx.restore();
    const near = role === 'legacyPwm' ? path[0] : end;
    const other = role === 'legacyPwm' ? path[1] : prev;
    if (near.y - other.y >= 55 && !pwm) {
      ctx.font = '13px Segoe UI, sans-serif';
      ctx.textAlign = role === 'legacyPwm' ? 'left' : 'right';
      ctx.fillText(label, near.x + (role === 'legacyPwm' ? 10 : -10), near.y - 34);
    }
  }
  ctx.restore();
}
