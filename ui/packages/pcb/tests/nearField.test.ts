import { describe, expect, it } from 'vitest';
import {
  fieldUnit, hotspots, makeEvaluator, maxHeight, samplePlane, solveField,
  type FieldBox, type FieldGrid, type FieldJob,
} from '../src/nearField.js';

type Vec=[number,number,number];
type Phasor=[number,number];
type Segment={a:Vec;b:Vec;i:Phasor};
type Charge={p:Vec;q:Phasor};
// 解析对照直接输入有效值相量，绕开从实际版图提取场源的步骤。
function sources(segments:Segment[]=[],charges:Charge[]=[]) {
  return {segments,charges} as FieldJob['spectrum'];
}
const straight:Segment={a:[-0.015,0,0],b:[0.015,0,0],i:[3,4]};
const charge:Charge={p:[0.017,-0.005,-0.002],q:[3e-12,4e-12]};
const box:FieldBox={center:[0.017,-0.005],width:0.0016,height:0.0032};
const k=8.9875517923e9;
const eJob:FieldJob={box,quantity:'E',spectrum:sources([],[charge])};

describe('整板电磁近场解析对照',()=>{
  it('有限直导线中垂线和端点垂线的磁场符合解析式，坐标轴轮换保留幅值',()=>{
    expect(fieldUnit('H')).toBe('A/m');
    const r=0.005,L=0.03,I=5;
    // H = I(sin α + sin β)/(4πr)，夹角自垂线起算。
    const mid=I/(2*Math.PI*r)*Math.sin(Math.atan(L/(2*r)));
    const end=I/(4*Math.PI*r)*Math.sin(Math.atan(L/r));
    const alongX=makeEvaluator(sources([straight]),'H');
    expect(alongX(0,0,r)).toBeCloseTo(mid,11);
    expect(alongX(0,r,0)).toBeCloseTo(mid,11);
    expect(alongX(-L/2,r,0)).toBeCloseTo(end,11);
    expect(alongX(L/2,0,r)).toBeCloseTo(end,11);
    expect(alongX(L,0,0)).toBe(0);
    const alongY=makeEvaluator(sources([{a:[0,L/2,0],b:[0,-L/2,0],i:[-3,4]}]),'H');
    const alongZ=makeEvaluator(sources([{a:[0,0,0],b:[0,0,L],i:[0,I]}]),'H');
    expect(alongY(r,0,0)).toBeCloseTo(mid,11);
    expect(alongZ(r,0,L/2)).toBeCloseTo(mid,11);
    expect(alongZ(0,r,0)).toBeCloseTo(end,11);
  });

  it('电荷偏离原点时仍符合库仑平方反比，使用复电荷有效值',()=>{
    expect(fieldUnit('E')).toBe('V/m');
    const field=makeEvaluator(eJob.spectrum,'E');
    // 相对位移 (3,4,12) mm，距离 13 mm。
    const e=field(0.020,-0.001,0.010);
    expect(e/(k*5e-12/0.013**2)).toBeCloseTo(1,9);
    expect(field(0.023,0.003,0.022)/e).toBeCloseTo(0.25,12);
    expect(field(0.014,-0.009,-0.014)/e).toBeCloseTo(1,12);
  });

  it('电流先按三分量与相位叠加，再取模；共相、反相、正交相和反向电流各自可辨',()=>{
    const read=(...segments:Segment[])=>makeEvaluator(sources(segments),'H')(0,0,0.003);
    const base=read(straight);
    expect(read(straight,straight)/base).toBeCloseTo(2,12);
    expect(read(straight,{...straight,i:[-3,-4]})).toBe(0);
    expect(read(straight,{a:straight.b,b:straight.a,i:straight.i})).toBeCloseTo(0,12);
    expect(read(straight,{...straight,i:[-4,3]})/base).toBeCloseTo(Math.SQRT2,12);
    expect(read(straight,{a:[0,-0.015,0],b:[0,0.015,0],i:straight.i})/base).toBeCloseTo(Math.SQRT2,12);
  });

  it('点电荷保留相位，关于返回平面对称的一对异号电荷在平面上仅留下法向场',()=>{
    const read=(...charges:Charge[])=>makeEvaluator(sources([],charges),'E')(0.003,0.004,0);
    const source:Charge={p:[0,0,0.012],q:[5e-12,0]};
    const base=read(source);
    expect(read(source,{...source,q:[-5e-12,0]})).toBe(0);
    expect(read(source,{...source,q:[0,-5e-12]})/base).toBeCloseTo(Math.SQRT2,12);
    const image:Charge={p:[0,0,-0.012],q:[-5e-12,0]};
    expect(read(source,image)/base).toBeCloseTo(2*12/13,12);
  });

  it('缺失场源、非有限相量、奇异点和非法板框给出诊断',()=>{
    expect(()=>makeEvaluator(sources([],[charge]),'H')).toThrow('场源');
    expect(()=>makeEvaluator(sources([straight]),'E')).toThrow('场源');
    expect(()=>makeEvaluator(sources([{...straight,b:straight.a}]),'H')).toThrow('场源');
    expect(()=>makeEvaluator(sources([{...straight,i:[0,NaN]}]),'H')).toThrow('场源');
    expect(()=>makeEvaluator(sources([],[{...charge,q:[Infinity,0]}]),'E')).toThrow('场源');
    const h=makeEvaluator(sources([straight]),'H');
    expect(()=>h(0,0,0)).toThrow('电流段');
    expect(()=>h(...straight.a)).toThrow('电流段');
    expect(()=>makeEvaluator(eJob.spectrum,'E')(...charge.p)).toThrow('电荷');
    expect(()=>solveField({...eJob,box:{...box,width:0}})).toThrow('板框');
    expect(()=>solveField({...eJob,box:{...box,center:[0,NaN]}})).toThrow('板框');
    expect(()=>solveField({...eJob,spectrum:sources([],[{...charge,q:[1e35,0]}])})).toThrow('有效范围');
  });
});

describe('整板三维网格、读数和热点',()=>{
  it('沿原板坐标逐行、逐高度存储 1 至 20 mm 平面，每个采样点都与点电荷解析解一致',()=>{
    // 将电荷移至左上角，避免对称场掩盖坐标轴或扫描顺序错误。
    const origin:Vec=[0.0162,-0.0066,0];
    const grid=solveField({...eJob,spectrum:sources([],[{...charge,p:origin}])});
    expect(maxHeight).toBe(20);
    expect(grid).toMatchObject({nx:3,ny:5,nz:20,center:box.center});
    expect(grid.values).toBeInstanceOf(Float32Array);
    expect(grid.values.length).toBe(300);
    let n=0;
    for(let z=1;z<=20;z++) for(let y=0;y<5;y++) for(let x=0;x<3;x++) {
      const dx=0.0008*x,dy=0.0008*y;
      const expected=k*5e-12/(dx**2+dy**2+(z*0.001)**2);
      expect(grid.values[n++]/expected).toBeCloseTo(1,6);
      expect(samplePlane(grid,z,[origin[0]+dx,origin[1]+dy])/expected).toBeCloseTo(1,6);
    }
    expect(grid.max).toBe(grid.values[0]);
    expect(hotspots(grid,1)).toHaveLength(1);
    const [peak]=hotspots(grid,20);
    expect(peak.point[0]).toBeCloseTo(origin[0],13);
    expect(peak.point[1]).toBeCloseTo(origin[1],13);
    expect(peak.value/grid.max).toBeCloseTo(1/400,9);
  });

  it('磁场峰值在导线中点正上方，探头高度改变时按有限导线解衰减',()=>{
    const grid=solveField({box:{...box,center:[0,0]},quantity:'H',spectrum:sources([straight])});
    for(const height of [1,5,12,20]) {
      const r=height/1000;
      const expected=5*0.015/(2*Math.PI*r*Math.hypot(0.015,r));
      const [peak]=hotspots(grid,height);
      expect(peak.point).toEqual([0,0]);
      expect(peak.value/expected).toBeCloseTo(1,6);
      expect(samplePlane(grid,height,peak.point)).toBe(peak.value);
    }
    expect(hotspots(grid,1)[0].value).toBe(grid.max);
    const cancelled=solveField({...eJob,quantity:'H',spectrum:sources([straight,{...straight,i:[-3,-4]}])});
    expect(cancelled.max).toBe(0);
    expect(hotspots(cancelled,1)).toEqual([]);
  });

  it('板内双线性取值，封闭边界可读，越界、非法高度和非有限坐标不产生伪读数',()=>{
    const grid:FieldGrid={center:[1,3],width:2,height:4,nx:2,ny:2,nz:2,max:40,
      values:Float32Array.from([1,2,3,5,10,20,30,40])};
    expect(samplePlane(grid,1,[0,1])).toBe(1);
    expect(samplePlane(grid,1,[2,5])).toBe(5);
    expect(samplePlane(grid,1,[1,3])).toBe(2.75);
    expect(samplePlane(grid,1,[0.5,4])).toBe(1.25*0.25+3.5*0.75);
    expect(samplePlane(grid,2,[1,3])).toBe(25);
    for(const h of [0,1.5,3,NaN]) expect(samplePlane(grid,h,[1,3])).toBeNaN();
    expect(samplePlane(grid,1,[2.01,5])).toBeNaN();
    expect(samplePlane(grid,1,[1,0.99])).toBeNaN();
    expect(samplePlane(grid,1,[Infinity,3])).toBeNaN();
  });

  it('八邻域识别并去除 5 mm 内重复峰，峰值排序、数量和相对门限均落在当前层',()=>{
    const grid:FieldGrid={center:[0,0],width:0.02,height:0.014,nx:21,ny:15,nz:2,max:100,
      values:new Float32Array(21*15*2)};
    const put=(x:number,y:number,v:number)=>{grid.values[y*21+x]=v;};
    put(1,1,100);put(2,1,100);put(1,4,90);
    put(15,5,50);put(16,6,49);
    put(20,14,3);put(0,14,2.9);
    grid.values[21*15]=1;
    const tops=hotspots(grid,1);
    expect(tops.map(p=>p.value)).toEqual([100,50,3]);
    expect(tops[0].point[0]).toBeCloseTo(-0.009,12);
    expect(tops[0].point[1]).toBeCloseTo(-0.006,12);
    expect(hotspots(grid,1,2)).toEqual(tops.slice(0,2));
    expect(hotspots(grid,2)).toEqual([{point:[-0.01,-0.007],value:1}]);
    for(const peak of tops) expect(samplePlane(grid,1,peak.point)).toBeCloseTo(peak.value,10);
  });
});
