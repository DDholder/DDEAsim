import { describe, expect, it, vi } from 'vitest';
import { boardHeatRuns, boardHeatSource, boardHeatValues, boardHotArea, readBoardHeat } from '../src/BoardHeat.js';
import type { ExperimentRequests, ExperimentSnapshot, ThermalCell } from '../src/experiment.js';
import type { Lab } from '../src/lab.js';
import type { Board } from '../src/model.js';
import { thermalGrid } from '../src/thermal3d.js';

const board:Board={
  version:'20241229',sha256:'a'.repeat(64),thicknessM:0.0016,diagnostics:[],ties:[],footprints:0,zones:0,
  layers:['F.Cu','B.Cu'].map((name,i)=>({name,zM:i*0.0016,thicknessM:35e-6})),
  outline:[[[0,0],[0.002,0],[0.002,0.001],[0,0.001]]],holes:[],copper:[],
};
const cell=(layer:number,x:number,t:number,areaM2=1e-6):ThermalCell=>({
  layer,centerM:[(x+0.5)/1000,0.0005],areaM2,copperAreaM2:0,temperatureC:t,riseK:t-25,
  gradientKpm:[0,0],fluxWpm2:[0,0],throughW:0,sourceW:0,
});
const cells=[cell(1,0,98),cell(0,1,80,7e-7),cell(0,0,15)];
const frameData=[[101,0,30],[102,42,31]];
function record(runId='r') {
  const boardSha256=board.sha256;
  return {runId,record:{runId,boardSha256},board,study:{boardSha256},
    experiment:{kind:'thermal',settings:{ambientC:25,transient:{windows:[
      {startS:0,endS:60,ambientC:20},{startS:60,endS:180,ambientC:null},
    ]}}},
    output:{layers:['F.Cu','B.Cu'],cellCount:cells.length,levels:[{cellSizeM:[0.001,0.001]}],
      transient:{frames:[{timeS:60},{timeS:180}],finished:false}},
  } as unknown as ExperimentSnapshot;
}
const run=()=>boardHeatRuns([record()],board)[0];
function makeClient(mesh=cells,temperatures=frameData) {
  const request=vi.fn(async(action:string,{key,runId,frame,offset,limit}:ExperimentRequests['experimentPart'][0])=>{
    expect(action).toBe('experimentPart');
    expect(runId).toBe('r');
    const items=key==='cells'?mesh:temperatures[frame!];
    return {offset,total:items.length,items:items.slice(offset,offset+limit)};
  });
  return {request,client:{request} as unknown as Lab['client']};
}
const keep=()=>false;

describe('整板三维热场叠加',()=>{
  it('只列同板热分析并保留最新优先的归档顺序，其他板摘要或分析类型不能混入',()=>{
    const other=record(),badStudy=record(),badBoard=record(),badDigest='b'.repeat(64);
    other.record.boardSha256=badDigest;
    badStudy.study.boardSha256=badDigest;
    badBoard.board={...board,sha256:badDigest};
    const pdn={...record(),experiment:{kind:'pdn'}} as ExperimentSnapshot;
    const records=[other,pdn,record('new'),badStudy,badBoard,record('old')];
    expect(boardHeatRuns(records,board).map(r=>r.runId)).toEqual(['new','old']);
    expect(boardHeatRuns(records,badBoard.board)).toEqual([]);
  });

  it('默认显示稳态，优先热页明确选择的本板运行和已读取帧，新归档替换过期的手选记录',()=>{
    const [latest,selected]=[record('new'),record('old')];
    const records=[latest,selected];
    const heat={id:'old',cells,frame:0,temperature:frameData[0]};
    expect(boardHeatSource({records,selected:undefined,heat},board)).toMatchObject({current:latest,frame:-1});
    expect(boardHeatSource({records,selected,heat},board)).toMatchObject({current:selected,frame:0});
    expect(boardHeatSource({records,selected,heat:{...heat,frame:2}},board).frame).toBe(-1);
    const choice={head:'old',id:'new'};
    expect(boardHeatSource({records,selected,heat},board,choice)).toMatchObject({current:latest,frame:-1});
    const added=record('added');
    expect(boardHeatSource({records:[added,...records],selected:added,heat},board,choice))
      .toMatchObject({current:added,frame:-1});
  });

  it('稳态仅显示本层单元，拾取定位原始单元，阈值按实际面积和严格大于计入',async()=>{
    const {client,request}=makeClient();
    const source=await readBoardHeat(client,run(),-1,undefined,keep,vi.fn());
    expect(request).toHaveBeenCalledOnce();
    const field=boardHeatValues(source,0,'temperature');
    expect(field).toMatchObject({peak:1,min:15,max:80});
    expect(field.data[0]).toBeNaN();
    const grid=thermalGrid(board,0,[0.001,0.001],source.cells,field);
    expect(grid.pick([0.0014,0.00051])).toEqual(field.peak);
    expect(field.data[grid.pick([0.0009,0.00051])]).toEqual(15);
    expect(boardHeatValues(source,0,'rise')).toMatchObject({peak:1,min:-10,max:55});
    expect(boardHeatValues(source,1,'temperature')).toMatchObject({peak:0,min:98,max:98});
    expect(boardHotArea(source,0,80)).toBe(0);
    expect(boardHotArea(source,0,15)).toBeCloseTo(0.7);
    expect(boardHotArea(source,0,10)).toBeCloseTo(1.7);
    expect(boardHotArea(source,1,80)).toBe(1);
  });

  it('瞬态使用已保存帧，热窗边沿按步末环境温度计算温升，零摄氏度不能退回稳态',async()=>{
    const {client,request}=makeClient();
    const progress=vi.fn();
    const first=await readBoardHeat(client,run(),0,undefined,keep,progress);
    expect(first.ambientC).toBe(20);
    expect(boardHeatValues(first,0,'temperature')).toMatchObject({peak:2,min:0,max:30});
    expect(boardHeatValues(first,0,'rise')).toMatchObject({peak:2,min:-20,max:10});
    expect(boardHotArea(first,0,20)).toBe(1);
    expect(progress.mock.calls).toEqual([[0.5],[1]]);
    const next=await readBoardHeat(client,run(),1,first,keep,vi.fn());
    expect(next.ambientC).toBe(25);
    expect(boardHeatValues(next,0,'rise')).toMatchObject({peak:1,min:6,max:17});
    expect(next.cells).toBe(first.cells);
    expect(next.temperature).not.toBe(first.temperature);
    await readBoardHeat(client,run(),1,next,keep,vi.fn());
    const steady=await readBoardHeat(client,run(),-1,next,keep,vi.fn());
    expect(boardHeatValues(steady,0,'temperature').max).toBe(80);
    expect(request.mock.calls.map(([,a])=>[a.key,a.frame])).toEqual([
      ['cells',undefined],['temperatures',0],['temperatures',1],
    ]);
  });

  it('拒绝异次运行缓存，检查点以外的帧或无效网格在请求前拒绝',async()=>{
    const {client,request}=makeClient();
    const cache={id:'old',cells:[],frame:0,temperature:[Infinity]};
    await readBoardHeat(client,run(),0,cache,keep,vi.fn());
    expect(request).toHaveBeenCalledTimes(2);
    await expect(readBoardHeat(client,run(),2,cache,keep,vi.fn())).rejects.toThrow('温度帧');
    const mismatch=run();
    mismatch.output.layers.reverse();
    await expect(readBoardHeat(client,mismatch,-1,cache,keep,vi.fn())).rejects.toThrow('网格或图层');
    const oversize=run();
    oversize.output.levels[0].cellSizeM=[1e-9,1e-9];
    await expect(readBoardHeat(client,oversize,-1,cache,keep,vi.fn())).rejects.toThrow('网格或图层');
    expect(request).toHaveBeenCalledTimes(2);
  });

  it('缺损温度、非有限数和无效面积均拒绝展示',async()=>{
    for(const bad of [[0,1],[0,NaN,1]]) {
      await expect(readBoardHeat(makeClient(cells,[bad]).client,run(),0,undefined,keep,vi.fn())).rejects.toThrow();
    }
    const badCell={...cells[0],areaM2:0};
    const {client,request}=makeClient([badCell,...cells.slice(1)]);
    await expect(readBoardHeat(client,run(),0,undefined,keep,vi.fn())).rejects.toThrow('面积');
    expect(request).toHaveBeenCalledOnce();
  });

  it('按单元和帧顺序分块读取，切页后中止剩余请求',async()=>{
    const count=4097;
    const {client,request}=makeClient(Array(count).fill(cells[0]),[Array(count).fill(33)]);
    const many=run();
    many.output.cellCount=count;
    await readBoardHeat(client,many,0,undefined,keep,vi.fn());
    expect(request.mock.calls.map(([,a])=>[a.key,a.offset,a.limit])).toEqual([
      ['cells',0,4096],['cells',4096,1],['temperatures',0,4096],['temperatures',4096,1],
    ]);
    request.mockClear();
    await expect(readBoardHeat(client,many,0,undefined,()=>request.mock.calls.length>0,vi.fn())).rejects.toThrow('已停止读取');
    expect(request).toHaveBeenCalledOnce();
  });
});
