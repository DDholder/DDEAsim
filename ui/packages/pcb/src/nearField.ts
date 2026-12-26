import type { NearFieldSpectrum } from './nearFieldSources.js';
import type { Point } from './model.js';

export type Quantity='H'|'E';
export type Probe={point:Point;value:number};
export type FieldBox={center:Point;width:number;height:number};
export interface FieldGrid extends FieldBox {
  nx:number;ny:number;nz:number;values:Float32Array;max:number;
}
export type FieldJob={spectrum:NearFieldSpectrum;box:FieldBox;quantity:Quantity};
export const maxHeight=20;
export const fieldUnit=(q:Quantity)=>q==='H'?'A/m':'V/m';
export const fieldName=(q:Quantity)=>q==='H'?'磁场强度 H':'电场强度 E';
export const fieldStops=['#284dab','#1886df','#12c5cf','#54dfa8','#ffd34a','#ff6924','#eb1b46'];
export const dynamicRangeDb=54;
const epsilon0=8.8541878128e-12;

// 源和探头均为板坐标（m），先翻转 Y 得到右手系。实部、虚部分量分别累加，
// 各相的磁通抵消必须发生在取模之前。输入相量均已采用有效值。
export function makeEvaluator({segments,charges}:NearFieldSpectrum,quantity:Quantity) {
  const magnetic=quantity==='H';
  const data:number[]=[];
  if(magnetic) {
    for(const {a,b,i} of segments) {
      const dx=b[0]-a[0],dy=a[1]-b[1],dz=b[2]-a[2];
      const length=Math.hypot(dx,dy,dz);
      if(length===0) continue;
      data.push(a[0],-a[1],a[2],dx/length,dy/length,dz/length,length,i[0]/(4*Math.PI),i[1]/(4*Math.PI));
    }
  } else {
    const k=1/(4*Math.PI*epsilon0);
    for(const {p,q} of charges) data.push(p[0],-p[1],p[2],q[0]*k,q[1]*k);
  }
  if(!data.length||!data.every(Number.isFinite)) throw Error('缺少有效场源或场源包含非有限值');
  const a=Float64Array.from(data);
  return (x:number,y:number,z:number)=>{
    let xr=0,xi=0,yr=0,yi=0,zr=0,zi=0;
    if(magnetic) {
      // 有限直线段的毕奥–萨伐尔积分，沿线投影 s，垂距平方 r²。
      for(let j=0;j<a.length;j+=9) {
        const u=x-a[j],v=-y-a[j+1],w=z-a[j+2];
        const dx=a[j+3],dy=a[j+4],dz=a[j+5],l=a[j+6];
        const cx=dy*w-dz*v,cy=dz*u-dx*w,cz=dx*v-dy*u;
        const s=dx*u+dy*v+dz*w,t=s-l,r2=cx*cx+cy*cy+cz*cz;
        if(r2<1e-30) {
          if(s>=0&&t<=0) throw Error('探测点与等效电流段相交，请提高探测面');
          continue;
        }
        const weight=(s/Math.sqrt(r2+s*s)-t/Math.sqrt(r2+t*t))/r2;
        const r=weight*a[j+7],i=weight*a[j+8];
        xr+=cx*r;xi+=cx*i;yr+=cy*r;yi+=cy*i;zr+=cz*r;zi+=cz*i;
      }
    } else {
      // 库仑场叠加，电荷与返回平面像电荷均由同一份版图场源提供。
      for(let j=0;j<a.length;j+=5) {
        const u=x-a[j],v=-y-a[j+1],w=z-a[j+2],rr=u*u+v*v+w*w;
        if(rr<1e-30) throw Error('探测点与等效电荷重合，请提高探测面');
        const weight=1/(rr*Math.sqrt(rr)),r=weight*a[j+3],i=weight*a[j+4];
        xr+=u*r;xi+=u*i;yr+=v*r;yi+=v*i;zr+=w*r;zi+=w*i;
      }
    }
    return Math.sqrt(xr*xr+xi*xi+yr*yr+yi*yi+zr*zr+zi*zi);
  };
}

// 样点从原板左上角到右下角，Z 从顶铜上方 1 mm 至 20 mm。水平方向不超过 0.8 mm 间距（EKA）。
export function solveField(job:FieldJob):FieldGrid {
  const field=makeEvaluator(job.spectrum,job.quantity);
  const {width,height,center}=job.box;
  if(!(width>0&&height>0)||![width,height,...center].every(Number.isFinite)) throw Error('板框尺寸无效');
  const n=(v:number)=>Math.min(160,Math.ceil(v/0.0008))+1;
  const nx=n(width),ny=n(height),nz=maxHeight;
  const values=new Float32Array(nx*ny*nz);
  let max=0,k=0;
  for(let iz=0;iz<nz;iz++) for(let iy=0;iy<ny;iy++) {
    const y=center[1]+(iy/(ny-1)-0.5)*height;
    for(let ix=0;ix<nx;ix++) {
      const x=center[0]+(ix/(nx-1)-0.5)*width;
      values[k]=field(x,y,(iz+1)*0.001);
      max=Math.max(max,values[k++]);
    }
  }
  if(!Number.isFinite(max)) throw Error('场量超出有效范围，请检查激励与探头位置');
  return {...job.box,nx,ny,nz,values,max};
}

export function samplePlane(g:FieldGrid,heightMm:number,[x,y]:Point) {
  const {width,height,center,nx,ny,values}=g;
  const fx=((x-center[0])/width+0.5)*(nx-1),fy=((y-center[1])/height+0.5)*(ny-1);
  if(!Number.isInteger(heightMm)||heightMm<1||heightMm>g.nz||!Number.isFinite(fx+fy)||
    fx< -1e-7||fx>nx-1+1e-7||fy< -1e-7||fy>ny-1+1e-7) return NaN;
  const ix=Math.max(0,Math.min(nx-2,Math.floor(fx))),iy=Math.max(0,Math.min(ny-2,Math.floor(fy)));
  const k=((heightMm-1)*ny+iy)*nx+ix;
  const a=fx-ix,b=fy-iy;
  return (1-b)*((1-a)*values[k]+a*values[k+1])+b*((1-a)*values[k+nx]+a*values[k+nx+1]);
}

// 在实际扫描层找八邻域极大值，按米制距离抑制同一峰附近的重复标记。
export function hotspots(g:FieldGrid,heightMm:number,limit=5) {
  const {nx,ny,width,height,center,values}=g;
  if(!Number.isInteger(heightMm)||heightMm<1||heightMm>g.nz||!Number.isInteger(limit)||limit<1) return [];
  const peaks:Probe[]=[];
  const base=(heightMm-1)*nx*ny;
  for(let y=0;y<ny;y++) next:for(let x=0;x<nx;x++) {
    const k=base+y*nx+x,v=values[k];
    if(!(v>0)) continue;
    for(let j=Math.max(0,y-1);j<=Math.min(ny-1,y+1);j++)
      for(let i=Math.max(0,x-1);i<=Math.min(nx-1,x+1);i++) {
        const p=base+j*nx+i;
        if(values[p]>v||(values[p]===v&&p<k)) continue next;
      }
    peaks.push({point:[center[0]+(x/(nx-1)-0.5)*width,center[1]+(y/(ny-1)-0.5)*height],value:v});
  }
  peaks.sort((a,b)=>b.value-a.value);
  const out:Probe[]=[];
  for(const p of peaks) {
    if(p.value<peaks[0].value*0.03) break;
    if(out.every(v=>Math.hypot(v.point[0]-p.point[0],v.point[1]-p.point[1])>=0.005)) out.push(p);
    if(out.length>=limit) break;
  }
  return out;
}

export type CloudMode='cloud'|'slice'|'volume';
export type NearOverlay={
  grid:FieldGrid;quantity:Quantity;heightMm:number;frequency:number;mode:CloudMode;
  opacity:number;peaks:Probe[];selected?:Point;pick:(p:Point)=>void;
};
