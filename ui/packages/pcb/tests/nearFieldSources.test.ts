import {describe,expect,it} from 'vitest';
import {createNearFieldSource,type NearFieldInput,type NearFieldSpectrum} from '../src/nearFieldSources.js';
import {ekaPlacements} from '../src/ekaPlacements.js';
import type {Board,Point} from '../src/model.js';
import type {BuckSample,EmiSettings} from '../src/experiment.js';

const mm=(x:number,y:number):Point=>[x/1000,y/1000];
// 只取 EKA 的功率级端点，使用矩形测试铜片便于按面积、间距独立计算偶极矩。
function coupon():Board {
  const board:Board={
    version:'20241229',sha256:ekaPlacements.boardSha256,thicknessM:0.0016,
    layers:['F.Cu','In1.Cu','In2.Cu','B.Cu'].map((name,i)=>({
      name,zM:[0,0.000135,0.00141,0.001545][i],thicknessM:35e-6,
    })),
    footprints:14,zones:0,copper:[],holes:[],outline:[],ties:[],diagnostics:[],
  };
  function fill(layer:number,net:string,x:number,y:number,w:number,h:number) {
    board.copper.push({
      id:'铜片'+board.copper.length,layer,net,kind:'fill',pad:null,
      polygon:[mm(x,y),mm(x+w,y),mm(x+w,y+h),mm(x,y+h)],
    });
  }
  function pad(ref:string,pin:string,net:string,x:number,y:number) {
    board.copper.push({
      id:ref+'.'+pin,kind:'pad',net,layer:0,
      pad:{reference:ref,pin,center:mm(x,y),schematicPath:null},
      polygon:[mm(x-0.2,y-0.2),mm(x+0.2,y-0.2),mm(x+0.2,y+0.2),mm(x-0.2,y+0.2)],
    });
  }
  fill(1,'GND',130,54,34,36);
  fill(2,'GND',130,54,34,36);
  for(const j of [1,2]) {
    const y=j===1?75:57,sw='/Buck Stage '+j+'/HS',out='/Buck Stage 1/OUT',sense='Net-(NT'+j+'01-Pad1)';
    pad('C'+j+'03','1','VIN',134,y+12);
    pad('C'+j+'03','2','GND',134,y+9);
    pad('Q'+j+'01','5','VIN',144,y+10);
    pad('Q'+j+'01','2',sw,144,y+6);
    pad('Q'+j+'02','5',sw,143,y+2);
    pad('Q'+j+'02','2',sense,140,y+1);
    pad('R'+j+'03','1',sense,138,y+1);
    pad('R'+j+'03','2','GND',135,y+1);
    pad('L'+j+'01','1',sw,149,y+6);
    pad('L'+j+'01','2',out,156,y+6);
    pad('C'+j+'06','1',out,160,y+5);
    pad('C'+j+'06','2','GND',162,y+5);
    fill(0,sw,142,y+1,8,6);
    fill(3,sw,143,y+2,2,1);
    fill(0,sense,137,y,4,2);
    fill(0,out,155,y+4,6,3);
    // VIN 只能沿折线铜带连接。
    fill(0,'VIN',133,y+11.5,12,1);
    fill(0,'VIN',143.5,y+9.5,1,3);
    for(const [x,v] of [[134,y+9],[135,y+1],[162,y+5]]) {
      fill(0,'GND',x-1,v-0.5,2,1);
      board.holes.push({id:'孔'+board.holes.length,net:'GND',plated:true,diameterM:0.0003,
        layers:[0,3],center:mm(x+0.5,v)});
    }
  }
  return board;
}
const f=250e3;
const current=(field:NearFieldSpectrum,ref:string)=>field.segments.find(s=>s.ref===ref)!.i;
function pair(actual:Point,expected:Point,digits=10) {
  expect(actual[0]).toBeCloseTo(expected[0],digits);
  expect(actual[1]).toBeCloseTo(expected[1],digits);
}

// 占空比 1/2、零纹波使两相总输入电流恒等于 4 A。两个相反开关沿仍各自存在。
function emi():Extract<NearFieldInput,{kind:'emi'}> {
  const settings={
    sampleHz:100e6,excitation:{type:'buck',samples:400,inputV:24,frequencyHz:f,edgeS:40e-9,
      phaseA:[4,4],caseF:[30e-12,22e-12],duty:0.5,ripplePpA:0},
  } as EmiSettings;
  const source=Array.from({length:400},(_,k):Point=>{
    const l=k%200;
    const cm=l>=4?0:(k<200?1:-1)*24*8e-12*Math.PI*Math.sin(Math.PI*l/4)/(2*40e-9);
    return [-4-cm/2,4-cm/2];
  });
  return {kind:'emi',settings,source};
}
function buck():Extract<NearFieldInput,{kind:'buck'}> {
  const samples=Array.from({length:1600},(_,k):BuckSample=>{
    const tick=6400+k,h=tick%400<200;
    return {tick,timeS:tick*1e-8,high:[h,!h],low:[!h,h],currentA:[4,4],switchV:h?[24,0]:[0,24],
      active:[200,200],groundV:0,outputV:12,adc:[null,null]};
  });
  return {kind:'buck',samples,tickS:1e-8,periodTicks:400};
}

describe('三维近场的板上等效源',()=>{
  it('总电流交流分量为零时仍保留两相基频电流，验证有效值、相位和有限边沿',()=>{
    const input=emi();
    expect(input.source.every(([p,m])=>Math.abs((m-p)/2-4)<1e-12)).toBe(true);
    const src=createNearFieldSource(coupon(),input),field=src.spectrum(f);
    expect([src.fundamentalHz,src.maxHz]).toEqual([250e3,30e6]);
    // 400 点半占空矩形脉冲的基频闭式解，叠加四个升余弦离散阶跃增量。
    const theta=2*Math.PI/400,a=(1-Math.SQRT1_2)/2;
    const amplitude=4*Math.SQRT2/400/Math.sin(theta/2)*
      (2*a*Math.cos(1.5*theta)+(1-2*a)*Math.cos(0.5*theta));
    const phase=-(99.5+2.5)*theta;
    const ih:Point=[amplitude*Math.cos(phase),amplitude*Math.sin(phase)];
    pair(current(field,'Q101'),ih);
    pair(current(field,'Q201'),[-ih[0],-ih[1]]);
    pair(current(field,'L101'),[0,0]);
    pair(current(src.spectrum(2*f),'Q101'),[0,0]);
    expect(()=>src.spectrum(0)).toThrow(/谐波/);
    expect(()=>src.spectrum(1.5*f)).toThrow(/谐波/);
    expect(()=>src.spectrum(121*f)).toThrow(/谐波/);
  });

  it('各节点复数电流守恒，旁路经过实际镀孔、地层和折线铜带，等效器件低于探测层',()=>{
    const b=coupon(),field=createNearFieldSource(b,emi()).spectrum(f);
    const kcl=new Map<string,Point>();
    const vias=new Set(b.holes.map(h=>h.center.join(',')));
    const used=new Set<string>();
    for(const {a,b,i} of field.segments) {
      expect(a).not.toEqual(b);
      expect(Math.max(a[2],b[2])).toBeLessThanOrEqual(0.0005);
      for(const [p,sign] of [[a,1],[b,-1]] as const) {
        const key=p.join(','),sum=kcl.get(key)??[0,0];
        kcl.set(key,[sum[0]+i[0]*sign,sum[1]+i[1]*sign]);
      }
      if(Math.min(a[2],b[2])<0&&a[2]!==b[2]) {
        expect(a.slice(0,2)).toEqual(b.slice(0,2));
        expect(Math.min(a[2],b[2])).toBe(-0.000135);
        used.add(a.slice(0,2).join(','));
      }
    }
    expect(used).toEqual(vias);
    expect(field.segments.filter(s=>s.ref==='VIN').length).toBeGreaterThanOrEqual(4);
    for(const sum of kcl.values()) pair(sum,[0,0]);
  });

  it('两面开关铜片按相邻 GND 重叠面积形成电偶极，净电荷为零且正反方向相反',()=>{
    const field=createNearFieldSource(coupon(),emi()).spectrum(f);
    expect(field.charges.length).toBeLessThanOrEqual(2000);
    const ih=current(field,'Q101');
    const q:Point=[0,0],moment:Point=[0,0];
    for(const {p,q:value,ref} of field.charges) {
      for(const j of [0,1]) {
        q[j]+=value[j];
        if(ref.includes('Stage 1')) moment[j]+=p[2]*value[j];
      }
    }
    pair(q,[0,0],22);
    // 正面 48 mm² 减底面 2 mm²，SW 相量为高侧电流的 24/4 倍。
    const k=8.8541878128e-12*(48-2)*1e-6*6;
    pair([moment[0]/k,moment[1]/k],ih);
  });

  it('板摘要、铜层、镀孔、支路焊盘和同网连通性任一缺失均拒绝推断回路',()=>{
    const b=coupon();
    expect(()=>createNearFieldSource({...b,sha256:'0'.repeat(64)},emi())).toThrow(/原板/);
    expect(()=>createNearFieldSource({...b,layers:b.layers.slice(1)},emi())).toThrow(/铜层/);
    expect(()=>createNearFieldSource({...b,holes:[]},emi())).toThrow(/镀孔/);
    expect(()=>createNearFieldSource({...b,copper:b.copper.filter(c=>c.pad?.reference!=='R203')},emi())).toThrow(/焊盘/);
    expect(()=>createNearFieldSource({...b,copper:b.copper.filter(c=>c.kind!=='fill'||c.net!=='VIN')},emi())).toThrow(/铜面通路/);
  });

  it('原始电流配对不符、接收机实测电压和缺失分相归档均不可充当空间场源',()=>{
    const b=coupon(),input=emi();
    input.source[38][1]+=0.0001;
    expect(()=>createNearFieldSource(b,input)).toThrow(/双线端电流/);
    input.settings.excitation={type:'measured',synchronous:true,antiAliasHz:35e6};
    expect(()=>createNearFieldSource(b,input)).toThrow(/接收机电压/);
    input.settings.excitation.type='currents';
    expect(()=>createNearFieldSource(b,input)).toThrow(/两线总电流/);
  });

  it('直接双相记录复现联算归档的有效值，拒绝抽样、错拍和非稳态',()=>{
    const b=coupon(),input=buck();
    for(const row of input.samples) {
      const i=row.tick%400;
      row.currentA[0]=1+(Math.min(i,400-i)-100)*6/1100;
      row.currentA[1]=2-row.currentA[0];
    }
    const s=createNearFieldSource(b,input);
    // 24 V 理想双相、20 周期、每相 1 A 对应的实际 L1 归档参考相量。
    pair(current(s.spectrum(f),'Q101'),[-0.1633299249749,-0.4463782538380],8);
    pair(current(s.spectrum(2*f),'Q101'),[0.0038548761629,0.1226641484401],8);
    expect(()=>createNearFieldSource(b,{...input,samples:input.samples.filter((_,k)=>k%2===0)})).toThrow(/最后四个/);
    input.samples[900].tick++;
    expect(()=>createNearFieldSource(b,input)).toThrow(/缺拍/);
    input.samples[900].tick--;
    input.samples[1500].currentA[1]+=0.01;
    expect(()=>createNearFieldSource(b,input)).toThrow(/稳态/);
  });

  it('关联 currents 时对照整条周期延拓记录，不能仅凭相同的首周期认定配对',()=>{
    const b=coupon(),raw=buck(),input=emi();
    input.settings.excitation={type:'currents',synchronous:true,antiAliasHz:35e6};
    input.buckSamples=raw.samples;
    // 两相恒流互补，位移电流仅来自相反极性的 8 pF 电容差。
    const kernel=Array.from({length:81},(_,i)=>{
      const x=(i-40)*Math.PI;
      return (x===0?0.7:Math.sin(x*0.7)/x)*(0.42+0.5*Math.cos(x/40)+0.08*Math.cos(x/20));
    });
    const dc=kernel.reduce((a,b)=>a+b);
    const edge=[1-Math.SQRT1_2,Math.SQRT1_2,Math.SQRT1_2,1-Math.SQRT1_2];
    const ground=new Float64Array(400);
    for(const [i,v] of kernel.entries()) for(const [k,w] of edge.entries()) {
      const amp=24*8e-12/1e-8*v/dc*w/2;
      ground[(i+k+360)%400]+=amp;
      ground[i+k+160]-=amp;
    }
    input.source=Array.from({length:128*400},(_,i)=>[-4-ground[i%400]/2,4-ground[i%400]/2]);
    const a=createNearFieldSource(b,input).spectrum(f),direct=createNearFieldSource(b,raw).spectrum(f);
    expect(a).toEqual(direct);
    input.source.at(-1)![0]+=0.001;
    expect(()=>createNearFieldSource(b,input)).toThrow(/两线|双线/);
  });
});
