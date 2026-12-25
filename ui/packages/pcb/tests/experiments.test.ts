import { describe, expect, it, vi } from 'vitest';
import { PcbClient } from '../src/client.js';
import { compareReason, readExperimentPart } from '../src/lab.js';
import { chartScales } from '../src/Plot.js';
import { heatValues, overThreshold } from '../src/ThermalView.js';
import { defaultMap, presets, replayLabel, type ExperimentSnapshot, type ThermalCell } from '../src/experiment.js';
import { validNumbers } from '../src/workspace.js';

const cell=(layer:number,temperatureC:number,areaM2:number):ThermalCell=>({
  layer,temperatureC,areaM2,centerM:[0,0],copperAreaM2:0,riseK:temperatureC-25,
  gradientKpm:[3000,4000],fluxWpm2:[3e6,4e6],throughW:-1e-3,sourceW:0.01,
});
const snapshot=(kind:string,settings:unknown,record:Record<string,unknown>={})=>({
  record:{boardSha256:'相同版图',studyDigest:'相同基础输入',parent:null,converged:true,...record},
  experiment:{kind,settings},
}) as ExperimentSnapshot;

describe('多物理工作台',()=>{
  it('热场使用当前层与时刻，阈值按真实单元面积积分',()=>{
    const cells=[cell(0,30,1e-6),cell(1,80,3e-6),cell(0,46,2e-6)];
    const heat=heatValues(cells,0,'temperatureC',30);
    expect([heat.min,heat.max,heat.peak,heat.area]).toEqual([30,46,2,2]);
    const frame=heatValues(cells,0,'temperatureC',35,[51,28,33]);
    expect([frame.min,frame.max,frame.peak,frame.area]).toEqual([33,51,0,1]);
    expect(heatValues(cells,1,'fluxWpm2',25).max).toBe(5);
    expect(heatValues(cells,0,'gradientKpm',45).max).toBe(5);
    expect(heatValues(cells,0,'throughW',25).min).toBe(-1);
    expect(heatValues(cells,4,'sourceW',25).peak).toBe(-1);
  });
  it('两等面积温区在 40 ℃ 时命中一半',()=>{
    const cells=[cell(0,30,2e-6),cell(0,50,2e-6)];
    const result=heatValues(cells,0,'temperatureC',40);
    expect(result.area/4).toBeCloseTo(0.5,5);
    expect(result.peak).toBe(1);
  });
  it('以已提交原始采样计算两段越限和窄峰',()=>{
    const samples:Point[]=[[0,25],[1,45],[1.001,95],[1.002,45],[2,25],[3,25],[4,45],[5,25]];
    const all=overThreshold(samples,35);
    expect(all.ranges).toEqual([[0.5,1.501],[3.5,4.5]]);
    expect(all.duration).toBeCloseTo(2.001,8);
    expect(samples[all.peak]).toEqual([1.001,95]);
  });
  it('冷热对照不能同时改变去耦装配',()=>{
    const out=(hot:boolean,installed:boolean)=>snapshot('output',{temperature:hot?{meanC:53}:null,includeC106:installed});
    expect(compareReason(out(false,true),out(true,true))).toBe('');
    expect(compareReason(out(false,true),out(true,false))).toBeTruthy();
  });
  it('正频对数轴去除直流点，线性轴不折叠常值',()=>{
    const s=chartScales([{name:'阻抗',values:[[0,10000],[10,1],[1000,1],[1e6,NaN]]}],true)!;
    expect(s.read(0.5)).toBeCloseTo(100,8);
    expect(s.py(1)).toBeCloseTo(119.5,8);
    expect(s.px(100)).toBeCloseTo(383,8);
    expect(chartScales([{name:'无效输入',values:[[0,0]]}],true)).toBeUndefined();
    expect(chartScales([{name:'单点',values:[[0,0]]}],false)?.py(0)).toBeCloseTo(119.5,8);
  });
  it('允许相同受控工况的单变量，其他参数变动禁止叠加',()=>{
    const heat=(top:number,bottom:number,feedback:boolean)=>snapshot('thermal',{topHWpm2k:top,bottomHWpm2k:bottom,
      transient:{feedback},continuation:{stopS:null}});
    expect(compareReason(heat(10,10,false),heat(10,20,false))).toBe('');
    expect(compareReason(heat(10,10,false),heat(10,10,true))).toBe('');
    expect(compareReason(heat(10,10,false),heat(10,20,true))).toBeTruthy();
    expect(compareReason(heat(10,10,false),heat(20,20,false))).toBeTruthy();
    const a=snapshot('emi',{receiver:{rbwHz:9000},filter:null});
    const b=snapshot('emi',{receiver:{rbwHz:9000},filter:{seriesOhm:0.2}});
    expect(compareReason(a,b)).toBe('');
    expect(compareReason(a,snapshot('emi',{receiver:{rbwHz:10000},filter:null}))).toBeTruthy();
    expect(compareReason(a,snapshot('emi',a.experiment.settings,{converged:false}))).toBeTruthy();
    expect(compareReason(a,snapshot('emi',a.experiment.settings,{studyDigest:'不同'}))).toBeTruthy();
    expect(compareReason(a,snapshot('emi',a.experiment.settings,{parent:{inputDigest:'铜损'}}))).toBeTruthy();
  });
  it('派生版与快速模型只忽略布局摘要，保留端口、网格和参考阻抗',()=>{
    const e=(key:string,ohm:number)=>snapshot('parasitics',{parameters:{boardSha256:key,referenceOhm:ohm},
      c103OffsetM:key==='原版'?null:[-1e-3,0],frozenModel:key});
    expect(compareReason(e('原版',50),e('移动',50))).toBe('');
    expect(compareReason(e('原版',50),e('移动',100))).toBeTruthy();
    expect(validNumbers({settings:{step:[0,NaN]}})).toBe(false);
    expect(defaultMap.endCommit).toBe(11);
    expect(presets.replay[0][0]).toBe('replay');
    expect(replayLabel).toBe('开环重放（不向 L1 反馈）');
  });
  it('双脉冲波形按原始下标抽样，跨页不重复点',async()=>{
    const calls:{offset:number;limit:number;stride?:number}[]=[];
    const client=new PcbClient((_type,p)=>{
      const payload=p as {requestId:string;action:string;offset:number;stride:number;frame:number;limit:number};
      const {offset,stride,limit,frame}=payload;
      expect(frame).toBe(2);calls.push({offset,stride,limit});
      client.receive('pcb.result.v1',{...payload,ok:true,data:{total:50000,offset,
        items:Array.from({length:limit},(_,i)=>offset+i*stride)}});
    });
    const progress=vi.fn();
    const data=await readExperimentPart<number>(client,'运行','waveform',50000,()=>false,progress,2,{start:3,end:9005,stride:2});
    expect(calls).toEqual([{offset:3,stride:2,limit:4096},{offset:8195,stride:2,limit:405}]);
    expect(data.length).toBe(4501);
    expect(data.at(-1)).toBe(9003);
    expect(progress).toHaveBeenLastCalledWith(1);
  });
  it('拒绝乱序、无效窗口与取消后的分块',async()=>{
    const client=new PcbClient((_type,p)=>client.receive('pcb.result.v1',{...p,ok:true,data:{total:2,offset:1,items:[7]}}));
    await expect(readExperimentPart(client,'运行','cells',2,()=>false,vi.fn())).rejects.toThrow('不连续');
    await expect(readExperimentPart(client,'运行','cells',2,()=>true,vi.fn())).rejects.toThrow('已停止读取');
    await expect(readExperimentPart(client,'运行','waveform',2,()=>false,vi.fn(),0,{stride:0})).rejects.toThrow('范围无效');
    await expect(readExperimentPart(client,'运行','waveform',2,()=>false,vi.fn(),0,{start:3})).rejects.toThrow('范围无效');
  });
});
