import type { ThermalCell } from './experiment.js';
import { colors, contains } from './fields.js';
import { boardBounds } from './geometry.js';
import type { Board, Point } from './model.js';

interface Field { data:Float64Array; min:number; max:number }

// 与热求解器的矩形有限体积网格对齐。单元顺序跨层且可能稀疏，不能直接按行号寻址。
export function thermalGrid(board:Board,layer:number,[dx,dy]:Point,cells:ThermalCell[],field:Field) {
  const {center,width,height}=boardBounds(board);
  const x0=center[0]-width/2,y0=center[1]-height/2;
  const cols=Math.round(width/dx),rows=Math.round(height/dy);
  const indices=new Int32Array(cols*rows).fill(-1);
  const full=new Uint8Array(indices.length);
  cells.forEach((c,i)=>{
    if (c.layer!==layer || !(c.areaM2>0) || !Number.isFinite(field.data[i])) return;
    const x=Math.floor((c.centerM[0]-x0)/dx),y=Math.floor((c.centerM[1]-y0)/dy);
    if (x<0||x>=cols||y<0||y>=rows) return;
    const k=y*cols+x;
    indices[k]=i;
    // 钻孔、槽口、异形边界切过的单元仅显示自身读数，不让插值跨越空洞。
    if (c.areaM2>=dx*dy*(1-1e-8)) full[k]=1;
  });
  const holes=board.holes.filter(h=>h.layers[0]<=layer&&layer<=h.layers[1]);
  function pick(point:Point) {
    const [x,y]=point;
    const col=Math.floor((x-x0)/dx),row=Math.floor((y-y0)/dy);
    if (col<0||col>=cols||row<0||row>=rows) return -1;
    let inside=false;
    for (const ring of board.outline) if (contains(ring,point)) inside=!inside;
    if (!inside || holes.some(h=>Math.hypot(x-h.center[0],y-h.center[1])<=h.diameterM/2)) return -1;
    return indices[row*cols+col];
  }
  return {x0,y0,width,height,cols,rows,indices,full,holes,outline:board.outline,field,pick};
}

type Grid=ReturnType<typeof thermalGrid>;
const palette=colors.map(color=>color.match(/\d+/g)!.map(Number));

// 在原始物理量上做双线性插值，再应用与二维一致的色阶。缺少对角时只用同侧三角形。
function sample(g:Grid,x:number,y:number) {
  const col=Math.floor(x),row=Math.floor(y),k=row*g.cols+col;
  const {field:{data},indices,full}=g;
  const a=data[indices[k]];
  if (!full[k]) return a;
  const u=x-col-0.5,v=y-row-0.5;
  const ix=u<0?-1:1,iy=v<0?-g.cols:g.cols;
  const fx=col+ix>=0&&col+ix<g.cols&&full[k+ix]?Math.abs(u):0;
  const fy=full[k+iy]?Math.abs(v):0;
  const b=fx?data[indices[k+ix]]:a,c=fy?data[indices[k+iy]]:a;
  const result=a+fx*(b-a)+fy*(c-a);
  return fx&&fy&&full[k+ix+iy]?result+fx*fy*(data[indices[k+ix+iy]]-b-c+a):result;
}

// 像素中心对应原板坐标，左上角为板框最小坐标，无二维画布的边距、缩放和文字。
export function thermalRaster(g:Grid,longSide=1600) {
  const scale=longSide/Math.max(g.width,g.height);
  const width=Math.max(1,Math.round(g.width*scale)),height=Math.max(1,Math.round(g.height*scale));
  const sx=width/g.width,sy=height/g.height;
  const {min,max}=g.field;
  const pixels=new Uint8ClampedArray(width*height*4);
  const pixelX=(x:number)=>Math.max(0,Math.min(width,Math.ceil((x-g.x0)*sx-0.5)));
  const edges:number[]=[];
  for (let row=0;row<height;row++) {
    const y=g.y0+(row+0.5)/sy;
    // 逐行按奇偶规则裁切外框和内部挖槽，避免给板外或缺测区域补色。
    edges.length=0;
    for (const ring of g.outline) {
      for (let i=0,j=ring.length-1;i<ring.length;j=i++) {
        const [x1,y1]=ring[j],[x2,y2]=ring[i];
        if ((y1>y)!==(y2>y)) edges.push(pixelX(x1+(x2-x1)*(y-y1)/(y2-y1)));
      }
    }
    edges.sort((a,b)=>a-b);
    const gy=(row+0.5)*g.rows/height;
    for (let span=1;span<edges.length;span+=2) {
      for (let col=edges[span-1];col<edges[span];col++) {
        const v=sample(g,(col+0.5)*g.cols/width,gy);
        if (!Number.isFinite(v)) continue;
        const fraction=max===min?0.5:Math.max(0,Math.min(1,(v-min)/(max-min)));
        const rgb=palette[Math.round(fraction*(palette.length-1))];
        const k=4*(row*width+col);
        pixels[k]=rgb[0];pixels[k+1]=rgb[1];pixels[k+2]=rgb[2];pixels[k+3]=255;
      }
    }
    for (const h of g.holes) {
      const d=(h.diameterM/2)**2-(h.center[1]-y)**2;
      if (d<=0) continue;
      const half=Math.sqrt(d),start=pixelX(h.center[0]-half),end=pixelX(h.center[0]+half);
      pixels.fill(0,4*(row*width+start),4*(row*width+end));
    }
  }
  return {width,height,pixels};
}

export function thermalTexture(grid:Grid,longSide=1600) {
  const {width,height,pixels}=thermalRaster(grid,longSide);
  const canvas=document.createElement('canvas');
  canvas.width=width;canvas.height=height;
  const ctx=canvas.getContext('2d');
  if (ctx) ctx.putImageData(new ImageData(pixels,width,height),0,0);
  return canvas;
}
