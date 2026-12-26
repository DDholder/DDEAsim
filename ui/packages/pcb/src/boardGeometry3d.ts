import { Shape, ShapeGeometry, Path, Vector2, ExtrudeGeometry, Float32BufferAttribute } from 'three';
import { boardBounds } from './geometry.js';
import type { Board, Point } from './model.js';
import { ekaPlacements, ekaSilk, type EkaSilkLayer } from './ekaPlacements.js';

export type Placement = typeof ekaPlacements.parts[number];
export const assembled = ekaPlacements.parts.filter(part => part.models.length || part.name.endsWith(':Infineon_PG-TDSON-8'));
export function modelsFor(board:Board) {
  return board.sha256===ekaPlacements.boardSha256 ? assembled : [];
}
export function modelKey(part:Placement) {
  const path=part.models[0]?.path;
  if (path?.startsWith('Fuse.')) return 'Keystone-3517';
  return path ?? 'DFN5x6-8L';
}
export function sourceFor(part:Placement) {
  const path=part.models[0]?.path;
  return !path || path.startsWith('Fuse.')?'尺寸建模':path.startsWith('Crystal.')?'STEP 转换':'KiCad WRL';
}

export function coordinates(board:Board) {
  const bounds=boardBounds(board);
  const [ox,oy]=bounds.center.map(v=>v*1000);
  const width=bounds.width*1000, height=bounds.height*1000;
  const toWorld=([x,y]:Point)=>new Vector2(x*1000-ox,oy-y*1000);
  const toBoard=(x:number,y:number):Point=>[(x+ox)*0.001,(oy-y)*0.001];
  const depth=board.thicknessM && board.thicknessM>0 ? board.thicknessM*1000 : 1.6;
  return {width,height,ox,oy,depth,toWorld,toBoard};
}

function inside(ring:Vector2[],point:Vector2) {
  let yes=false;
  for(let i=0,j=ring.length-1;i<ring.length;j=i++) {
    const a=ring[i],b=ring[j];
    if ((a.y>point.y)!==(b.y>point.y) &&
        point.x < (b.x-a.x)*(point.y-a.y)/(b.y-a.y)+a.x) yes=!yes;
  }
  return yes;
}

// 板面、铜面和热场沿用相同的 UV。内切口和钻孔在三角剖分前扣除。
export function substrate(board:Board) {
  const {toWorld,width,height,depth}=coordinates(board);
  const rings=board.outline.filter(r=>r.length>=3).map(r=>r.map(toWorld));
  if (!rings.length) throw Error('缺少闭合板框，不能生成整板实体。');
  const level=rings.map(r=>rings.filter(s=>r!==s&&inside(s,r[0])).length);
  const shapes:Shape[]=[];
  const holes=board.holes.filter(h=>h.layers[0]===0&&h.layers[1]===board.layers.length-1);
  const cuts=new Set<string>();
  rings.forEach((ring,i)=>{
    if (level[i]%2) return;
    const shape=new Shape(ring);
    const slots=rings.filter((s,j)=>level[j]===level[i]+1&&inside(ring,s[0]));
    for(const slot of slots) shape.holes.push(new Path(slot));
    for(const h of holes) {
      const p=toWorld(h.center), r=h.diameterM*500;
      const id=[p.x,p.y,r].join('/');
      if (cuts.has(id)||!(r>0)||!inside(ring,p)||slots.some(s=>inside(s,p))) continue;
      cuts.add(id);
      const path=new Path();
      path.absarc(p.x,p.y,r,0,Math.PI*2,true);
      shape.holes.push(path);
    }
    shapes.push(shape);
  });
  if (!shapes.length) throw Error('板框轮廓无效，无法生成三维视图。');
  const face=new ShapeGeometry(shapes,10);
  const pos=face.attributes.position;
  const uv=new Float32Array(pos.count*2);
  for(let i=0;i<pos.count;i++) {
    uv[i*2]=pos.getX(i)/width+0.5;uv[i*2+1]=pos.getY(i)/height+0.5;
  }
  face.setAttribute('uv',new Float32BufferAttribute(uv,2));
  const body=new ExtrudeGeometry(shapes,{depth,bevelEnabled:false,curveSegments:10});
  body.translate(0,0,-depth);
  // 上下表面由独立的贴图网格负责，基板只保留外壁与孔壁。
  const sides=body.groups.filter(g=>g.materialIndex===1);
  body.clearGroups();
  for(const group of sides) body.addGroup(group.start,group.count,0);
  return {body,face,cuts:cuts.size};
}

function silk(ctx:CanvasRenderingContext2D,layer:EkaSilkLayer,labels:boolean) {
  ctx.fillStyle=ctx.strokeStyle='#fafbee';ctx.lineCap='round';ctx.lineJoin='round';
  for(const [x,y,u,v,w] of layer.lines) {
    ctx.lineWidth=w;ctx.beginPath();ctx.moveTo(x,y);ctx.lineTo(u,v);ctx.stroke();
  }
  for(const [x,y,r,w] of layer.circles) {
    ctx.lineWidth=w;ctx.beginPath();ctx.arc(x,y,r,0,Math.PI*2);ctx.stroke();
  }
  for(const [ax,ay,mx,my,bx,by,w] of layer.arcs) {
    const x=mx-ax,y=my-ay,u=bx-ax,v=by-ay,den=2*(x*v-y*u);
    if(Math.abs(den)<1e-10) continue;
    const cx=ax+((x*x+y*y)*v-(u*u+v*v)*y)/den, cy=ay+((u*u+v*v)*x-(x*x+y*y)*u)/den;
    ctx.lineWidth=w;ctx.beginPath();
    ctx.arc(cx,cy,Math.hypot(ax-cx,ay-cy),Math.atan2(ay-cy,ax-cx),Math.atan2(by-cy,bx-cx),den<0);
    ctx.stroke();
  }
  for(const {points,width} of layer.polys) {
    ctx.beginPath();for(let i=0;i<points.length;i+=2) ctx.lineTo(points[i],points[i+1]);
    ctx.closePath();ctx.fill('evenodd');
    if(width>0){ctx.lineWidth=width;ctx.stroke();}
  }
  if(labels) for(const text of layer.texts) {
    ctx.save();ctx.translate(text.x,text.y);ctx.rotate(-text.angle*Math.PI/180);
    if(text.mirror) ctx.scale(-1,1);
    ctx.font='bold '+(text.size*1.33)+'px Arial, sans-serif';
    ctx.textBaseline=text.valign;ctx.textAlign=text.align;
    const lines=text.text.replaceAll('\t','    ').split('\n');
    const offset=text.valign==='middle'?0.5:text.valign==='bottom'?1:0;
    lines.forEach((line,i)=>ctx.fillText(line,0,(i-offset*(lines.length-1))*text.size*1.65));
    ctx.restore();
  }
}

export function artwork(board:Board,back:boolean,labels:boolean) {
  const {ox,oy,width,height}=coordinates(board);
  const canvas=document.createElement('canvas');
  const scale=2560/Math.max(width,height);
  canvas.width=Math.max(1,Math.round(width*scale));canvas.height=Math.max(1,Math.round(height*scale));
  const ctx=canvas.getContext('2d')!;
  ctx.fillStyle='#073f38';ctx.fillRect(0,0,canvas.width,canvas.height);
  ctx.scale(canvas.width/width,canvas.height/height);ctx.translate(width/2-ox,height/2-oy);
  const layer=back?board.layers.length-1:0;
  const items=board.copper.filter(c=>c.layer===layer);
  const rank=(kind:string)=>kind==='fill'?0:kind==='pad'?3:kind==='via'?2:1;
  items.sort((a,b)=>rank(a.kind)-rank(b.kind));
  for(const c of items) {
    if(c.polygon.length<3) continue;
    ctx.beginPath();
    for(const [x,y] of c.polygon) ctx.lineTo(1000*x,1000*y);
    ctx.closePath();
    ctx.fillStyle=c.pad?'#e9b758':c.kind==='via'?'#a89762':c.kind==='fill'?'#10755c':'#23906e';
    ctx.fill('evenodd');
    if(c.pad) {ctx.strokeStyle='#f5d694';ctx.lineWidth=0.048;ctx.stroke();}
  }
  for(const hole of board.holes) {
    if(!hole.plated||hole.layers[0]>layer||hole.layers[1]<layer) continue;
    ctx.beginPath();ctx.arc(hole.center[0]*1000,hole.center[1]*1000,hole.diameterM*500+0.042,0,Math.PI*2);
    ctx.lineWidth=0.082;ctx.strokeStyle='#ebc782';ctx.stroke();
  }
  if(modelsFor(board).length) silk(ctx,back?ekaSilk.back:ekaSilk.front,labels);
  return canvas;
}
