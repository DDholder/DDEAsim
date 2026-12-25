import type { Board, Hole, Point, Port } from './model.js';
import { contains } from './fields.js';
import { resolvePort } from './model.js';

export type Focus = { point: Point; size: number };
export type Selection = { copper?: number; hole?: number; cell?: number; at: Point };
export type Camera = { zoom: number; center: Point };
export const clamp = (v: number, min: number, max: number) => Math.min(max, Math.max(min, v));
export const layerColor = (index: number, count: number) =>
  index === 0 ? '#f39758' : index === count - 1 ? '#58aff7' : ['#7dddab','#d098ff'][(index-1)%2];

export function bounds(rings: Point[][]) {
  let x1=Infinity, y1=Infinity, x2=-Infinity, y2=-Infinity;
  for (const ring of rings) for (const [x,y] of ring) {
    x1=Math.min(x1,x); y1=Math.min(y1,y); x2=Math.max(x2,x); y2=Math.max(y2,y);
  }
  if (!Number.isFinite(x1)) { x1=y1=0; x2=y2=0.01; }
  const center: Point=[(x1+x2)/2,(y1+y2)/2];
  return { center, width: Math.max(x2-x1,1e-6), height: Math.max(y2-y1,1e-6) };
}

export function boardBounds(board: Board) {
  return bounds(board.outline.length ? board.outline : board.copper.map(c => c.polygon));
}

export function projection(extent: ReturnType<typeof bounds>, width: number, height: number, camera: Camera) {
  const unit=Math.max(1, Math.min((width-58)/extent.width, (height-76)/extent.height));
  const scale=unit*camera.zoom;
  const [cx,cy]=camera.center;
  const x0=width/2-cx*scale, y0=height/2-cy*scale;
  return {
    unit, scale, x0, y0,
    fromBoard: ([x,y]: Point): Point => [x*scale+x0,y*scale+y0],
    toBoard: ([x,y]: Point): Point => [(x-x0)/scale,(y-y0)/scale],
    zoomBy(ratio: number, [x,y]: Point): Camera {
      const zoom=clamp(camera.zoom*ratio,0.4,256);
      const d=1/scale-1/(zoom*unit);
      return {zoom, center: [cx+(x-width/2)*d,cy+(y-height/2)*d]};
    },
  };
}

export function holeVisible(hole: Hole, layer: number) {
  return hole.layers[0]<=layer && layer<=hole.layers[1];
}

export function hitBoard(board: Board, layer: number, at: Point): Selection {
  // 通孔焊盘可作为端口，普通过孔优先查询其孔筒。
  const candidates: number[]=[];
  board.copper.forEach((c,i) => {
    if (c.layer===layer && contains(c.polygon,at)) candidates.push(i);
  });
  const hole=board.holes.findIndex(h => holeVisible(h,layer) && Math.hypot(h.center[0]-at[0],h.center[1]-at[1])<=h.diameterM/2);
  let copper=candidates.find(i=>board.copper[i].pad)
    ?? candidates.find(i=>board.copper[i].kind==='via')
    ?? candidates.find(i=>board.copper[i].kind!=='fill')
    ?? candidates[0];
  const via=hole<0 ? board.holes.findIndex(h=>h.id===board.copper[copper]?.id) : hole;
  if (hole>=0 && !board.copper[copper]?.pad && board.copper[copper]?.kind!=='via') {
    return { at,hole };
  }
  return { at,copper,hole:via<0?undefined:via };
}

export function portPoint(board: Board, port: Port): Point | undefined {
  if (board.copper[0]?.kind==='strip' && port.reference==='EDGE') {
    const { center: [x,y],width }=boardBounds(board);
    if (port.pin==='1' || port.pin==='2') return [x+(port.pin==='1'?-width:width)/2,y];
  }
  return board.copper[resolvePort(board,port)]?.pad?.center;
}

export function componentFocus(board: Board, id: string, pin?: string) {
  const indices: number[]=[];
  board.copper.forEach((c,i) => {
    if (c.pad?.reference===id && (!pin||c.pad.pin===pin)) indices.push(i);
  });
  if (!indices.length) return;
  const b=bounds(indices.map(i=>board.copper[i].polygon));
  return { indices, point:b.center, size: Math.max(b.width,b.height)*3 };
}
