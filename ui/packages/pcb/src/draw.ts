import { colors, type Fields, type Quantity, type View } from './fields.js';
import { holeVisible, layerColor, portPoint, type Selection, type projection } from './geometry.js';
import type { Board, Path, Point, Sample } from './model.js';
import { fmt } from './model.js';

export interface Scene {
  board: Board;
  path: Path;
  layer: number;
  net: string;
  view: View;
  preview?: Sample[];
  fields?: Fields;
  range?: [number, number];
  threshold?: number;
  labels: boolean;
  grid: boolean;
  selection?: Selection;
  section?: Point[];
}
type Context = CanvasRenderingContext2D;
type Transform = ReturnType<typeof projection>;

function segment(ctx: Context, a: Point, b: Point) {
  ctx.beginPath(); ctx.moveTo(a[0],a[1]); ctx.lineTo(b[0],b[1]); ctx.stroke();
}

function ring(ctx: Context, points: Point[]) {
  if (points.length===0) return;
  ctx.moveTo(...points[0]);
  for (let i=1;i<points.length;i++) ctx.lineTo(...points[i]);
  ctx.closePath();
}

function label(ctx: Context, at: Point, caption: string, color: string) {
  ctx.font='600 11px "Segoe UI", "Microsoft YaHei UI", sans-serif';
  ctx.textAlign='center';
  ctx.textBaseline='middle';
  ctx.lineWidth=3.5;
  ctx.lineJoin='round';
  ctx.strokeStyle='#0c1924';
  ctx.strokeText(caption,...at);
  ctx.fillStyle=color;
  ctx.fillText(caption,...at);
}

function drawScale(ctx: Context, t: Transform, width: number, height: number, show: boolean) {
  const decade=Math.pow(10,Math.floor(Math.log10(105/t.scale)));
  const len=decade*(105/(t.scale*decade)>=5?5:105/(t.scale*decade)>=2?2:1);
  const step=len*t.scale;
  ctx.lineWidth=1;
  if (show) {
    ctx.strokeStyle='#264052';
    for (let x=t.x0%step;x<width;x+=step) segment(ctx,[x,0],[x,height]);
    for (let y=t.y0%step;y<height;y+=step) segment(ctx,[0,y],[width,y]);
    ctx.fillStyle='#4c6577';
    for (let x=t.x0%step-step;x<width;x+=step/5) {
      for (let y=t.y0%step-step;y<height;y+=step/5) ctx.fillRect(x,y,1,1);
    }
  }
  return () => {
    ctx.strokeStyle='#e5f6fa';
    ctx.lineWidth=1.5;
    segment(ctx,[16,height-13],[16+step,height-13]);
    segment(ctx,[16,height-17],[16,height-10]);
    segment(ctx,[16+step,height-17],[16+step,height-10]);
    label(ctx,[16+step/2,height-26],fmt(len*1000)+' mm','#dceef5');
  };
}

function drawCopper(ctx: Context, scene: Scene, t: Transform) {
  const { board, layer, net, view }=scene;
  const layerTone=layerColor(layer,board.layers.length);
  const hasField=!!scene.fields && view!=='layout';
  const order: Record<string,number>={fill:0,bridge:1,via:3,pad:4};
  const shapes=board.copper.filter(c=>c.layer===layer).sort((a,b)=>(order[a.kind]??2)-(order[b.kind]??2));
  ctx.save();
  ctx.translate(t.x0,t.y0); ctx.scale(t.scale,t.scale);
  if (board.outline.length) {
    ctx.beginPath();
    for (const loop of board.outline) ring(ctx,loop);
    ctx.fillStyle='#102f37'; ctx.fill('evenodd');
    ctx.clip('evenodd');
  }
  for (const shape of shapes) {
    ctx.beginPath(); ring(ctx,shape.polygon);
    const dim=net!=='' && shape.net!==net;
    const fill=shape.kind==='fill';
    ctx.globalAlpha=hasField?0.1:dim?0.18:fill?0.57:0.92;
    ctx.fillStyle=dim?'#8ca8b4':shape.pad?'#ffdc8e':shape.kind==='via'?'#ffd477':layerTone;
    ctx.fill('evenodd');
    if (shape.pad && !dim && !hasField) {
      ctx.lineWidth=0.6/t.scale;
      ctx.strokeStyle='#fff3c688';
      ctx.stroke();
    }
  }
  ctx.restore();
}

function drawFields(ctx: Context, f: Fields, scene: Scene, t: Transform, width: number, height: number) {
  const [lo,hi]=scene.range??[0,0];
  const isMesh=scene.view==='mesh', arrows=scene.view==='direction';
  const occupied=new Set<number>();
  const vectors: [number,number,number,number][]=[];
  ctx.lineWidth=isMesh?0.6:0.85;
  ctx.lineJoin='round';
  ctx.strokeStyle='#67e4f2';
  // 分档仅影响颜色，查询与阈值统计均使用未舍入的原始单元值。
  const stride=13, d=f.data, s=t.scale;
  for (let i=0;i<f.count;i++) {
    if (f.layers[i]!==scene.layer) continue;
    const j=i*stride;
    const ax=d[j]*s+t.x0, ay=d[j+1]*s+t.y0, bx=d[j+2]*s+t.x0, by=d[j+3]*s+t.y0;
    const cx=d[j+4]*s+t.x0, cy=d[j+5]*s+t.y0;
    if (Math.max(ax,bx,cx)<0 || Math.min(ax,bx,cx)>width || Math.max(ay,by,cy)<0 || Math.min(ay,by,cy)>height) continue;
    ctx.beginPath(); ctx.moveTo(ax,ay); ctx.lineTo(bx,by); ctx.lineTo(cx,cy); ctx.closePath();
    if (!isMesh) {
      const value=f.value(i,scene.view as Quantity);
      const relative=hi===lo?0.5:Math.min(1,Math.max(0,(value-lo)/(hi-lo)));
      const color=colors[Math.round(240*relative)];
      ctx.fillStyle=color; ctx.strokeStyle=color;
      ctx.fill();
      if (arrows && value>0) {
        const x=(ax+bx+cx)/3, y=(ay+by+cy)/3;
        const key=Math.floor(x/26)+Math.floor(y/26)*100000;
        if (!occupied.has(key)) {
          const v=f.vector(i);
          vectors.push([x,y,v[0]/value,v[1]/value]);
          occupied.add(key);
        }
      }
    }
    ctx.stroke();
  }
  for (const [x,y,dx,dy] of vectors) {
    ctx.beginPath();
    ctx.moveTo(x-7*dx,y-7*dy); ctx.lineTo(x+7*dx,y+7*dy);
    ctx.lineTo(x+2*dx-3*dy,y+2*dy+3*dx);
    ctx.moveTo(x+7*dx,y+7*dy); ctx.lineTo(x+2*dx+3*dy,y+2*dy-3*dx);
    ctx.lineWidth=3.5; ctx.strokeStyle='#163041aa'; ctx.stroke();
    ctx.lineWidth=1.6; ctx.strokeStyle='white'; ctx.stroke();
  }
}

function marks(ctx: Context, scene: Scene, t: Transform) {
  const { board,layer,labels,net,selection,section,path }=scene;
  if (board.outline.length) {
    ctx.beginPath();
    for (const line of board.outline) ring(ctx,line.map(t.fromBoard));
    ctx.lineWidth=1.5; ctx.strokeStyle='#9ed6e9'; ctx.stroke();
  }
  for (const hole of board.holes) {
    if (!holeVisible(hole,layer)) continue;
    ctx.beginPath();
    ctx.arc(...t.fromBoard(hole.center),hole.diameterM*t.scale/2,0,2*Math.PI);
    ctx.fillStyle='#0d1c29'; ctx.fill();
    if (hole.plated && (!net || net===hole.net)) {
      ctx.lineWidth=0.85; ctx.strokeStyle='#f6d283'; ctx.stroke();
    }
  }
  if (labels) {
    const used=new Set<string>(), boxes:number[][]=[];
    for (const c of board.copper) {
      if (!c.pad || c.layer!==layer || (net && net!==c.net) || used.has(c.pad.reference)) continue;
      const [x,y]=t.fromBoard(c.pad.center), caption=c.pad.reference;
      const w=caption.length*3.4;
      if (boxes.some(([a,b,l])=>Math.abs(a-x)<l+w+5 && Math.abs(b-y)<15)) continue;
      boxes.push([x,y,w]);
      used.add(caption);
      label(ctx,[x,y-10],caption,'#eefaff');
    }
  }
  [path.inlet,path.outlet].forEach((p,i)=>{
    const center=portPoint(board,p);
    if (!center || board.layers[layer]?.name!==p.layer) return;
    const [x,y]=t.fromBoard(center);
    const color=i===0?'#68f6bc':'#ff99ab';
    ctx.beginPath(); ctx.arc(x,y,8,0,2*Math.PI);
    ctx.lineWidth=2.5; ctx.strokeStyle=color; ctx.stroke();
    label(ctx,[x,y+20],(i===0?'注入 ':'流出 ')+p.reference+'.'+p.pin,color);
  });
  const cuts=path.sections.filter(s=>s.layer===board.layers[layer]?.name).map(s=>[s.start,s.end]);
  if (section) cuts.push(section);
  ctx.setLineDash([5,3]);
  for (const points of cuts) {
    const a=t.fromBoard(points[0]), b=points[1] && t.fromBoard(points[1]);
    ctx.strokeStyle='#fff'; ctx.lineWidth=2;
    if (b) { segment(ctx,a,b); label(ctx,b,'终','#fff'); }
    label(ctx,a,'始','#fff');
  }
  ctx.setLineDash([]);
  if (!selection) return;
  const c=selection.copper!==undefined ? board.copper[selection.copper] : undefined;
  if (c?.layer===layer) {
    ctx.beginPath(); ring(ctx,c.polygon.map(t.fromBoard)); ctx.lineWidth=1.75; ctx.strokeStyle='#63f3ff'; ctx.stroke();
  }
  if (selection.cell!==undefined && scene.fields) {
    ctx.beginPath(); ring(ctx,[0,1,2].map(i=>t.fromBoard(scene.fields!.point(selection.cell!,i))));
    ctx.lineWidth=1.75; ctx.strokeStyle='#f8fbff'; ctx.stroke();
  }
  const [x,y]=t.fromBoard(selection.at);
  ctx.beginPath(); ctx.arc(x,y,10,0,Math.PI*2); ctx.lineWidth=2; ctx.strokeStyle='#fafdff'; ctx.stroke();
  segment(ctx,[x-14,y],[x-6,y]); segment(ctx,[x+6,y],[x+14,y]);
  segment(ctx,[x,y-14],[x,y-6]); segment(ctx,[x,y+6],[x,y+14]);
}

export function draw(ctx: Context, scene: Scene, t: Transform, width: number, height: number) {
  ctx.fillStyle='#0d1c29';
  ctx.fillRect(0,0,width,height);
  const scale=drawScale(ctx,t,width,height,scene.grid);
  drawCopper(ctx,scene,t);
  if (scene.view!=='layout' && scene.fields) drawFields(ctx,scene.fields,scene,t,width,height);
  else if (scene.view==='mesh' && scene.preview) {
    ctx.beginPath();
    for (const cell of scene.preview) if (cell.layer===scene.layer) ring(ctx,cell.points.map(t.fromBoard));
    ctx.lineWidth=0.8; ctx.strokeStyle='#98f3ff'; ctx.stroke();
  }
  marks(ctx,scene,t);
  scale();
}
