import { describe, expect, it } from 'vitest';
import type { ThermalCell } from '../src/experiment.js';
import { colors } from '../src/fields.js';
import type { Board, Point } from '../src/model.js';
import { thermalGrid, thermalRaster } from '../src/thermal3d.js';

const p=(x:number,y:number):Point=>[(17+x)/1000,(y-6)/1000];
const board:Board={
  version:'20241229',sha256:'a'.repeat(64),thicknessM:0.0016,diagnostics:[],ties:[],footprints:0,zones:0,
  layers:['F.Cu','B.Cu'].map((name,i)=>({name,zM:i*0.0016,thicknessM:35e-6})),
  outline:[[p(0,0),p(2,0),p(2,2),p(0,2)]],holes:[],copper:[],
};
const cell=(x:number,y:number,t:number,layer=0,areaM2=1e-6):ThermalCell=>({
  layer,centerM:p(x+0.5,y+0.5),areaM2,copperAreaM2:0,temperatureC:t,riseK:t-25,
  gradientKpm:[0,0],fluxWpm2:[0,0],throughW:0,sourceW:0,
});
const build=(cells:ThermalCell[],layer=0,b=board,frame?:number[])=>{
  const data=Float64Array.from(cells,(c,i)=>frame?frame[i]:c.temperatureC);
  const valid=cells.flatMap((c,i)=>c.layer===layer&&Number.isFinite(data[i])?[data[i]]:[]);
  return thermalGrid(b,layer,[0.001,0.001],cells,{data,min:Math.min(...valid),max:Math.max(...valid)});
};
function pixel(image:ReturnType<typeof thermalRaster>,x:number,y:number) {
  const i=(y*image.width+x)*4;
  return Array.from(image.pixels.slice(i,i+4));
}
const rgba=(index:number)=>[...colors[index].match(/\d+/g)!.map(Number),255];
const empty=[0,0,0,0];

describe('热场分层纹理和原始单元定位',()=>{
  it('非零板原点、层间乱序和从上向下的坐标方向均与板面一致',()=>{
    const cells=[cell(0,0,999,1),cell(1,1,120),cell(0,0,0),cell(0,1,80),cell(1,0,40)];
    const grid=build(cells);
    const image=thermalRaster(grid,5);
    expect(pixel(image,0,0)).toEqual(rgba(0));
    expect(pixel(image,4,0)).toEqual(rgba(80));
    expect(pixel(image,0,4)).toEqual(rgba(160));
    expect(pixel(image,4,4)).toEqual(rgba(240));
    // 先插值温度再映射色阶，中心温度为 60 ℃。
    expect(pixel(image,2,2)).toEqual(rgba(120));
    expect(grid.pick(p(0.96,0.96))).toBe(2);
    expect(grid.pick(p(1.11,1.01))).toBe(1);
    expect(build(cells,1).pick(p(0.4,0.3))).toBe(0);
    expect(build(cells,1).pick(p(1.5,1.5))).toBe(-1);
    expect(grid.pick(p(-0.01,0.1))).toBe(-1);
  });
  it('孔洞按跨层范围挖空，残余单元保留自身读数，选点不穿孔',()=>{
    const drilled:Board={...board,holes:[{id:'盲孔',center:p(0.5,0.5),diameterM:0.0003,layers:[0,0],plated:true,net:'GND'}]};
    const cells=[cell(0,0,20,0,9e-7),cell(1,0,60),cell(0,0,40,1)];
    const front=build(cells,0,drilled),back=build(cells,1,drilled);
    const image=thermalRaster(front,20);
    expect(pixel(image,4,4)).toEqual(empty);
    expect(pixel(image,9,4)).toEqual(rgba(0));
    expect(pixel(image,10,4)).toEqual(rgba(240));
    expect(front.pick(p(0.5,0.5))).toBe(-1);
    expect(front.pick(p(0.95,0.5))).toBe(0);
    expect(back.pick(p(0.5,0.5))).toBe(2);
    expect(pixel(thermalRaster(back,20),4,4)).toEqual(rgba(120));
  });
  it('裁掉内部挖槽和缺失单元，单独的对角数据不参与插值',()=>{
    const cut={...board,outline:[...board.outline,[p(0.1,0.1),p(0.4,0.1),p(0.4,0.4),p(0.1,0.4)]]};
    const grid=build([cell(0,0,30),cell(1,1,80)],0,cut);
    const image=thermalRaster(grid,20);
    expect(pixel(image,2,2)).toEqual(empty);
    expect(grid.pick(p(0.25,0.25))).toBe(-1);
    expect(pixel(image,13,5)).toEqual(empty);
    expect(grid.pick(p(1.35,0.55))).toBe(-1);
    expect(pixel(image,9,9)).toEqual(rgba(0));
    expect(pixel(image,10,10)).toEqual(rgba(240));
  });
  it('帧切换更新温度，缺测处透明且不能回填稳态值',()=>{
    const cells=[cell(0,0,20),cell(1,0,40),cell(0,1,80)];
    const frame=build(cells,0,board,[80,40,NaN]);
    const image=thermalRaster(frame,8);
    expect(pixel(image,0,0)).toEqual(rgba(240));
    expect(pixel(image,7,0)).toEqual(rgba(0));
    expect(pixel(image,0,7)).toEqual(empty);
    expect(frame.pick(p(0.5,1.5))).toBe(-1);
    expect(cells[0].temperatureC).toBe(20);
  });
  it('多层共享色标，等温值同色且选点仍使用所在层的原始序号',()=>{
    const cells=[cell(0,0,10),cell(1,0,40),cell(0,0,40,1),cell(1,0,70,1)];
    const range={data:Float64Array.from(cells,c=>c.temperatureC),min:10,max:70};
    const [a,b]=[0,1].map(i=>thermalGrid(board,i,[0.001,0.001],cells,range));
    expect(pixel(thermalRaster(a,10),8,1)).toEqual(rgba(120));
    expect(pixel(thermalRaster(b,10),1,1)).toEqual(rgba(120));
    expect(a.pick(p(1.7,0.3))).toBe(1);
    expect(b.pick(p(0.3,0.3))).toBe(2);
  });
  it('长边默认 1600 像素，等温场使用色带中值且边缘没有留白',()=>{
    const narrow={...board,outline:[[p(0,0),p(4,0),p(4,1),p(0,1)]]};
    const image=thermalRaster(build([0,1,2,3].map(x=>cell(x,0,30)),0,narrow));
    expect([image.width,image.height]).toEqual([1600,400]);
    expect(pixel(image,0,0)).toEqual(rgba(120));
    expect(pixel(image,1599,399)).toEqual(rgba(120));
  });
});
