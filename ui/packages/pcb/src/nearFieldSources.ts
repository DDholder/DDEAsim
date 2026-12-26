import type { Board, Point } from './model.js';
import type { BuckSample, EmiSettings } from './experiment.js';
import { ekaPlacements } from './ekaPlacements.js';

export type NearFieldInput =
  | {kind:'emi';settings:EmiSettings;source:Point[];buckSamples?:BuckSample[]}
  | {kind:'buck';samples:BuckSample[];tickS:number;periodTicks:number};
type XYZ=[number,number,number];
// 板坐标（m），Y 向下，顶铜 z=0。电流和电荷均为 exp(+jωt) 约定的有效值相量。
export interface NearFieldSpectrum {
  segments:{a:XYZ;b:XYZ;i:Point;ref:string}[];
  charges:{p:XYZ;q:Point;ref:string}[];
}
export interface NearFieldSource {
  fundamentalHz:number;
  maxHz:number;
  description:string;
  warnings:string[];
  spectrum(frequencyHz:number):NearFieldSpectrum;
}
const phases=[0,1] as const;
const pi=Math.PI;
function check(ok:unknown,message:string):asserts ok {
  if(!ok) throw Error(message);
}
function traces(n:number) {
  return phases.map(()=>({high:new Float64Array(n),load:new Float64Array(n),sw:new Float64Array(n)}));
}
function verify(row:Point,line:number,ground:number) {
  check(row?.length===2&&Math.abs(row[0]+line+ground/2)<1e-8&&Math.abs(row[1]-line+ground/2)<1e-8,
    '双线端电流与分相门极、电流或位移电流不一致，请重新加载同一运行的全速归档。');
}

// 与 emi.rs 的同步双相激励相同，在接入 LISN 前逐点校验原始两线电流。
function analytic(settings:EmiSettings,source:Point[]) {
  const e=settings.excitation,fs=settings.sampleHz;
  check(e.type==='buck','需要双相 Buck 激励');
  const n=e.samples,f=e.frequencyHz,w=e.edgeS*f,cycles=f*n/fs;
  check(n===source.length&&cycles>=1&&Math.abs(cycles-Math.round(cycles))<1e-8&&
    e.ripplePpA>=0&&phases.every(j=>e.phaseA[j]>=0&&e.caseF[j]>=0)&&
    e.inputV>0&&e.edgeS*fs>=2&&w<Math.min(e.duty,1-e.duty),'开关周期、边沿或记录长度不符。');
  const waves=traces(n);
  for(let k=0;k<n;k++) {
    let line=0,ground=0;
    for(const j of phases) {
      const x=(k*f/fs+j*0.5)%1;
      const rise=x<e.duty,t=rise?x:x-e.duty;
      const theta=pi*Math.min(1,t/w);
      const d=(1+(rise?-1:1)*Math.cos(theta))/2;
      const v=waves[j];
      v.load[k]=e.phaseA[j]+e.ripplePpA*((rise?x/e.duty:(1-x)/(1-e.duty))-0.5);
      v.high[k]=v.load[k]*d;
      v.sw[k]=e.inputV*d;
      line+=v.high[k];
      ground+=(rise?1:-1)*e.caseF[j]*e.inputV*pi*Math.sin(theta)/(2*e.edgeS);
    }
    verify(source[k],line,ground);
  }
  return {waves,fs,f,description:'传导 EMI 归档的双相开关激励，已逐点核对两线输入电流'};
}

// 保持与 experiment/driven.rs 相同的周期卷积、群延迟和位移电流差分。
function committed(samples:BuckSample[],tickS:number,n:number,source?:Point[]) {
  check(n===400&&tickS===1e-8&&samples.length>=4*n,'需要 10 ns 时钟下最后四个完整的双相周期。');
  const tail=samples.slice(-4*n),cycle=tail.slice(-n),start=tail[0].tick;
  check(Number.isSafeInteger(start)&&start>=0&&start%n===0,'开关周期起点未对齐。');
  for(const [k,s] of tail.entries()) {
    check(s.tick===start+k&&Math.abs(s.timeS-s.tick*tickS)<=1e-15&&Number.isFinite(s.outputV)&&
      phases.every(j=>typeof s.high[j]==='boolean'&&s.low[j]===!s.high[j]&&
        Number.isFinite(s.currentA[j])&&Number.isFinite(s.switchV[j])),'双相采样存在缺拍、门极不互补或无效初值。');
    if(k<n) continue;
    const old=tail[k-n];
    check(Math.abs(s.outputV-old.outputV)<=1e-4&&phases.every(j=>s.high[j]===old.high[j]&&
      Math.abs(s.currentA[j]-old.currentA[j])<=1e-4&&Math.abs(s.switchV[j]-old.switchV[j])<=1e-4),
    '双相记录尚未达到逐周期稳态，请选用稳态运行。');
  }
  const taps=Array.from({length:81},(_,i)=>{
    const x=(i-40)*pi;
    return (x===0?0.7:Math.sin(0.7*x)/x)*(0.42+0.5*Math.cos(x/40)+0.08*Math.cos(x/20));
  });
  const dc=taps.reduce((s,x)=>s+x,0);
  const edge=Array.from({length:4},(_,i)=>(Math.cos(pi*i/4)-Math.cos(pi*(i+1)/4))/2);
  const waves=traces(n);
  for(const j of phases) {
    const v=waves[j];
    for(let i=0;i<n;i++) for(const [lag,w] of edge.entries()) {
      const s=cycle[(i+n-lag)%n];
      v.high[i]+=s.high[j]?w*s.currentA[j]:0;
      v.load[i]+=w*s.currentA[j];
      v.sw[i]+=w*s.switchV[j];
    }
    for(const a of [v.high,v.sw,v.load]) {
      const raw=a.slice();
      for(let k=0;k<n;k++) a[k]=taps.reduce((sum,h,q)=>sum+h*raw[(k+n+40-q)%n],0)/dc;
    }
  }
  if(source) {
    check(source.length===128*n,'双线激励未保留 128 个完整的同步周期。');
    for(let i=0;i<source.length;i++) {
      const k=i%n;
      const ground=waves.reduce((s,v,j)=>s+[30e-12,22e-12][j]*(v.sw[k]-v.sw[(k+n-1)%n])/tickS,0);
      verify(source[i],waves[0].high[k]+waves[1].high[k],ground);
    }
  }
  return {waves,fs:1/tickS,f:1/(n*tickS),description:(source?'传导 EMI 与原双相记录已逐点配对':'双相联算末周期')+'，40 ns 升余弦边沿、35 MHz 低通'};
}
function excitation(input:NearFieldInput) {
  if(input.kind==='buck') return committed(input.samples,input.tickS,input.periodTicks);
  const {settings,source,buckSamples}=input,e=settings.excitation;
  if(e.type==='buck') return analytic(settings,source);
  check(e.type==='currents'&&buckSamples,'接收机电压或两线总电流无法独立确定板内各相，请加载原双相记录。');
  check(settings.sampleHz===1e8&&e.antiAliasHz===35e6&&e.synchronous,'关联双相记录的采样率或低通设置不符。');
  return committed(buckSamples,1e-8,400,source);
}
function rms(samples:Float64Array,ratio:number):Point {
  let re=0,im=0;
  for(let k=0;k<samples.length;k++) {
    const angle=2*pi*ratio*k;
    re+=samples[k]*Math.cos(angle);
    im-=samples[k]*Math.sin(angle);
  }
  const scale=Math.SQRT2/samples.length;
  return [re*scale,im*scale];
}

// 两个功率级的局部铜面栅格。按扫描线的奇偶规则保留避空和热焊盘，焊环中心代表孔筒端口。
const pitch=0.000125,nx=288,ny=320;
const x0=0.129,y0=0.052;
function cell([x,y]:Point) {
  const col=Math.floor((x-x0)/pitch),row=Math.floor((y-y0)/pitch);
  return col>=0&&col<nx&&row>=0&&row<ny?row*nx+col:-1;
}
const xy=(k:number):Point=>[x0+(k%nx+0.5)*pitch,y0+(Math.floor(k/nx)+0.5)*pitch];
function raster(b:Board,net:string,layer:number) {
  const cells=new Uint8Array(nx*ny);
  for(const c of b.copper) {
    if(c.net!==net||c.layer!==layer) continue;
    const rows:number[][]=[];
    const poly=c.polygon;
    for(let i=0,j=poly.length-1;i<poly.length;j=i++) {
      const [x,y]=poly[i],[u,v]=poly[j];
      const first=Math.max(0,Math.ceil((Math.min(y,v)-y0)/pitch-0.5));
      const end=Math.min(ny,Math.ceil((Math.max(y,v)-y0)/pitch-0.5));
      for(let r=first;r<end;r++) (rows[r]??=[]).push(x+(u-x)*(y0+(r+0.5)*pitch-y)/(v-y));
    }
    rows.forEach((hits,r)=>{
      hits.sort((a,b)=>a-b);
      for(let i=0;i+1<hits.length;i+=2) {
        const left=Math.max(0,Math.ceil((hits[i]-x0)/pitch-0.5));
        const right=Math.min(nx,Math.ceil((hits[i+1]-x0)/pitch-0.5));
        if(left<right) cells.fill(1,r*nx+left,r*nx+right);
      }
    });
  }
  return cells;
}
type Leg={a:XYZ;b:XYZ;ref:string};
type Sheet={p:XYZ;image:XYZ;weight:number;ref:string};
const at=(p:Point,z=0):XYZ=>[...p,z];

// 在同网铜面内寻路，再用可见直线压缩成等效中心线。仅能沿连通的铜栅格行进。
function route(mask:Uint8Array,a:Point,b:Point):Point[]|null {
  const first=cell(a),last=cell(b);
  if(!mask[first]||!mask[last]) return null;
  const visible=(p:Point,q:Point)=>{
    const dx=q[0]-p[0],dy=q[1]-p[1],n=Math.ceil(3*Math.hypot(dx,dy)/pitch);
    for(let i=1;i<n;i++) if(!mask[cell([p[0]+dx*i/n,p[1]+dy*i/n])]) return false;
    return true;
  };
  if(visible(a,b)) return [a,b];
  const prev=new Int32Array(mask.length).fill(-1);
  const queue=[first];
  prev[first]=first;
  for(let k=0;k<queue.length&&prev[last]<0;k++) {
    const p=queue[k];
    for(const next of [p+1,p-1,p+nx,p-nx]) {
      if(!mask[next]||prev[next]>=0||Math.abs(p%nx-next%nx)>1) continue;
      prev[next]=p;
      queue.push(next);
    }
  }
  if(prev[last]<0) return null;
  const path:Point[]=[b];
  for(let k=last;k!==first;k=prev[k]) path.push(xy(k));
  path.push(xy(first),a);
  const out=[a];
  for(let i=path.length-1;i>0;) {
    let j=0;
    while(j<i-1&&!visible(path[i],path[j])) j++;
    out.push(path[j]);
    i=j;
  }
  return out;
}

function layout(board:Board) {
  check(board.sha256===ekaPlacements.boardSha256,'当前场源只匹配冻结的 EKA 原板。');
  const z=board.layers.map(l=>-(l.zM??NaN));
  check(z.length===4&&z[0]===0&&z.slice(1).every((v,i)=>Number.isFinite(v)&&v<z[i])&&
    board.layers.every((l,i)=>l.name===['F.Cu','In1.Cu','In2.Cu','B.Cu'][i]),'EKA 铜层顺序或中心高度无效。');
  const masks=new Map<string,Uint8Array>();
  function copper(net:string,layer=0) {
    const key=layer+'/'+net;
    if(!masks.has(key)) masks.set(key,raster(board,net,layer));
    return masks.get(key)!;
  }
  const gnd=copper('GND'),plane=copper('GND',1);
  const vias=board.holes.filter(h=>h.plated&&h.net==='GND'&&h.layers[0]===0&&h.layers[1]>=1);
  function toPlane(p:Point) {
    const distance=(q:Point)=>Math.hypot(p[0]-q[0],p[1]-q[1]);
    const candidates=vias.map(h=>h.center).filter(q=>distance(q)<0.005&&plane[cell(q)])
      .sort((a,b)=>distance(a)-distance(b));
    for(const v of candidates) {
      const path=route(gnd,p,v);
      if(path) return {v,path};
    }
    throw Error('未找到从 EKA 地焊盘连至内层的真实镀孔。');
  }
  return phases.map(j=>{
    const id=j+1,sw='/Buck Stage '+id+'/HS',sense='Net-(NT'+id+'01-Pad1)',out='/Buck Stage 1/OUT';
    const cap='C'+id+'03',hi='Q'+id+'01',lo='Q'+id+'02',r='R'+id+'03',l='L'+id+'01',co='C'+id+'06';
    function pad(ref:string,pin:string,net:string):Point {
      const group=board.copper.filter(c=>c.layer===0&&c.pad?.reference===ref&&c.pad.pin===pin&&c.net===net);
      check(group.length,'缺少 EKA 焊盘或网络不符 '+ref+'.'+pin);
      // 同号漏极焊盘取面积最大的散热焊盘，源极采用中间引脚的中心。
      const size=(p:Point[])=>Math.abs(p.reduce((s,[x,y],k)=>{
        const q=p[(k+1)%p.length];
        return s+x*q[1]-y*q[0];
      },0));
      return group.sort((a,b)=>size(b.polygon)-size(a.polygon))[0].pad!.center;
    }
    const vin=pad(cap,'1','VIN'),cg=pad(cap,'2','GND'),d=pad(hi,'5','VIN'),s=pad(hi,'2',sw);
    const tap=pad(lo,'5',sw),ls=pad(lo,'2',sense),rs=pad(r,'1',sense),rg=pad(r,'2','GND');
    const lin=pad(l,'1',sw),lout=pad(l,'2',out),cout=pad(co,'1',out),ret=pad(co,'2','GND');
    const high:Leg[]=[],low:Leg[]=[],load:Leg[]=[];
    function wire(dst:Leg[],ref:string,points:XYZ[]) {
      for(let i=1;i<points.length;i++) {
        const a=points[i-1],b=points[i];
        if(a.some((v,k)=>v!==b[k])) dst.push({a,b,ref});
      }
    }
    function track(dst:Leg[],net:string,a:Point,b:Point,layer=0) {
      const pts=route(copper(net,layer),a,b);
      check(pts,'铜面通路中断 '+net+' · '+board.layers[layer].name);
      wire(dst,net,pts.map(p=>at(p,z[layer])));
    }
    function bridge(dst:Leg[],ref:string,a:Point,b:Point) {
      wire(dst,ref,[at(a),at(a,0.0005),at(b,0.0005),at(b)]);
    }
    function ground(dst:Leg[],a:Point,b:Point) {
      const u=toPlane(a),v=toPlane(b);
      wire(dst,'GND 过孔',[...u.path.map(p=>at(p)),at(u.v,z[1])]);
      track(dst,'GND',u.v,v.v,1);
      wire(dst,'GND 过孔',[at(v.v,z[1]),...v.path.reverse().map(p=>at(p))]);
    }
    // 公共节点只有低侧漏极与采样电阻回流端。三支路分别承载 IH、IH−IL 和 IL。
    ground(high,rg,cg);bridge(high,cap,cg,vin);track(high,'VIN',vin,d);
    bridge(high,hi,d,s);track(high,sw,s,tap);
    bridge(low,lo,tap,ls);track(low,sense,ls,rs);bridge(low,r,rs,rg);
    track(load,sw,tap,lin);bridge(load,l,lin,lout);track(load,out,lout,cout);
    bridge(load,co,cout,ret);ground(load,ret,rg);

    const sheets:Sheet[]=[];
    for(const layer of [0,3]) {
      const ref=layer===0?1:2,signal=copper(sw,layer),g=copper('GND',ref);
      const groups=new Map<number,{x:number;y:number;n:number}>();
      for(let k=0;k<signal.length;k++) if(signal[k]&&g[k]) {
        const key=Math.floor(k%nx/8)+Math.floor(k/(8*nx))*(nx/8);
        const piece=groups.get(key)??{x:0,y:0,n:0};
        const [x,y]=xy(k);
        piece.x+=x;piece.y+=y;piece.n++;
        groups.set(key,piece);
      }
      // 等效面偶极矩 ε₀ A V。库仑场在空气中求值，含介质极化抵消后的净等效电荷。
      for(const {x,y,n} of groups.values()) {
        const point:Point=[x/n,y/n];
        sheets.push({p:at(point,z[layer]),image:at(point,z[ref]),ref:sw,
          weight:8.8541878128e-12*n*pitch*pitch/Math.abs(z[layer]-z[ref])});
      }
    }
    check(sheets.length&&sheets.length<=500,'开关节点与相邻 GND 铜面的重叠区域缺失或超出离散范围。');
    return {high,low,load,sheets};
  });
}

export function createNearFieldSource(board:Board,input:NearFieldInput):NearFieldSource {
  const {waves,fs,f,description}=excitation(input);
  const paths=layout(board);
  const maxHz=Math.min(30e6,Math.floor((waves[0].sw.length-1)/2)*fs/waves[0].sw.length);
  check(f<=maxHz,'开关基频超出近场分析可用范围。');
  return {
    fundamentalHz:f,maxHz,description,
    warnings:[
      '由真实焊盘、铜面与过孔构造等效中心线，封装跨接高 0.5 mm。纹波经 C106/C206 和 In1.Cu 回流，忽略磁芯、分流和线缆。',
      'SW 与相邻地铜重叠区按 1 mm 分块，成对等效电荷估算空气中的电场。未计入外壳与介质边缘效应。',
      '仅用于比较板上近场分布，未使用 LISN 后电压或接收机读数。',
    ],
    spectrum(frequencyHz:number) {
      const order=frequencyHz/f;
      check(order>=1-1e-8&&frequencyHz<=maxHz&&Math.abs(order-Math.round(order))<1e-8,'请选择频带内的正整数次开关谐波。');
      const result:NearFieldSpectrum={segments:[],charges:[]};
      const ratio=frequencyHz/fs;
      paths.forEach((path,j)=>{
        const h=rms(waves[j].high,ratio),l=rms(waves[j].load,ratio),v=rms(waves[j].sw,ratio);
        const add=(legs:Leg[],i:Point)=>legs.forEach(s=>result.segments.push({...s,i}));
        add(path.high,h);add(path.low,[h[0]-l[0],h[1]-l[1]]);add(path.load,l);
        for(const {p,image,weight,ref} of path.sheets) {
          const a=v[0]*weight,b=v[1]*weight;
          result.charges.push({p,q:[a,b],ref},{p:image,q:[-a,-b],ref:'GND · '+ref});
        }
      });
      return result;
    },
  };
}
