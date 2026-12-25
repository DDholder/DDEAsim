import type { PcbClient } from './client.js';
import type { Chunk, Point, Snapshot } from './model.js';

export const quantities = {
  voltage: ['电位', 'mV'],
  current: ['电流密度', 'A/mm²'],
  direction: ['电流方向', 'A/mm²'],
  loss: ['面损耗', 'W/mm²'],
} as const;
export type Quantity = keyof typeof quantities;
export type View = 'layout' | 'mesh' | Quantity;
export const colorStops = ['#112a66','#205fa6','#18a3aa','#77cd8f','#f8e266','#ff8e38','#be2436'];
export const colors = Array.from({ length: 241 }, (_, i) => {
  const k = Math.min(5, Math.floor(i / 40));
  const rgb = [1,3,5].map(j => {
    const a = parseInt(colorStops[k].slice(j,j+2),16);
    const b = parseInt(colorStops[k+1].slice(j,j+2),16);
    return Math.round(a + (b-a)*(i/40-k));
  });
  return 'rgb('+rgb.join(',')+')';
});

export function contains(points: Point[], [x,y]: Point) {
  let inside = false;
  for (let i=0,j=points.length-1; i<points.length; j=i++) {
    const [x1,y1] = points[i], [x2,y2] = points[j];
    if ((y1>y) !== (y2>y) && x < x1 + (x2-x1)*(y-y1)/(y2-y1)) inside = !inside;
  }
  return inside;
}

// 对全部原始单元做统计。压紧存储，避免保留几十万份分块 JSON 对象。
const stride = 13;
export class Fields {
  readonly data: Float64Array;
  readonly layers: Uint8Array;
  readonly sources: number[][] = [];
  count = 0;
  constructor(readonly total: number) {
    if (!Number.isSafeInteger(total) || total < 1 || total > 2_000_000) throw new Error('归档网格规模无效');
    this.data = new Float64Array(total * stride);
    this.layers = new Uint8Array(total);
  }
  append(chunk: Chunk) {
    if (chunk.total !== this.total || chunk.offset !== this.count || !chunk.cells.length
        || this.count + chunk.cells.length > this.total) throw new Error('场量分块不连续，已停止绘图');
    for (const c of chunk.cells) {
      const i = this.count++;
      this.layers[i] = c.layer;
      const f = c.field;
      const row = [...c.points[0], ...c.points[1], ...c.points[2], ...c.potentials,
        ...f.currentDensityApm2, f.lossDensityWpm2, f.areaM2];
      if (row.length !== stride || row.some(x => !Number.isFinite(x)) || f.areaM2 <= 0)
        throw new Error('场量含无效单元，请核验运行记录');
      this.data.set(row, i * stride);
      this.sources.push(c.sources);
    }
  }
  point(i: number, vertex: number): Point {
    const j = i * stride + vertex*2;
    return [this.data[j], this.data[j+1]];
  }
  center(i: number): Point {
    const d=this.data,j=i*stride;
    return [(d[j]+d[j+2]+d[j+4])/3,(d[j+1]+d[j+3]+d[j+5])/3];
  }
  vector(i: number): Point { return [this.data[i*stride+9]*1e-6, this.data[i*stride+10]*1e-6]; }
  value(i: number, q: Quantity) {
    const j=i*stride, d=this.data;
    if (q==='voltage') return (d[j+6]+d[j+7]+d[j+8])*1000/3;
    if (q==='loss') return d[j+11]*1e-6;
    return Math.hypot(d[j+9], d[j+10])*1e-6;
  }
  summary(layer: number, q: Quantity, threshold: number) {
    let min = Infinity, max = -Infinity, peak = -1, over = 0;
    for (let i=0;i<this.count;i++) {
      if (this.layers[i]!==layer) continue;
      const v = this.value(i,q);
      if (v>max) { max=v; peak=i; }
      min=Math.min(min,v);
      if (v>threshold) over+=this.data[i*stride+12];
    }
    return { min, max, peak, area: over*1e6 };
  }
  hit(layer: number, p: Point) {
    for (let i=0;i<this.count;i++) {
      if (this.layers[i]===layer && contains([this.point(i,0),this.point(i,1),this.point(i,2)],p)) return i;
    }
    return -1;
  }
}

export async function loadFields(client: PcbClient, run: Snapshot, pathIndex: number, levelIndex: number,
    progress: (fraction: number) => void, cancelled: () => boolean) {
  const values = new Fields(run.record.paths[pathIndex].levels[levelIndex].stats.triangles);
  while (values.count < values.total) {
    const chunk = await client.request('level', { runId: run.runId, pathIndex, levelIndex, offset: values.count, limit: 4096 });
    if (cancelled()) throw new Error('已停止读取场量，原始运行记录仍可打开');
    values.append(chunk);
    progress(values.count / values.total);
  }
  return values;
}
