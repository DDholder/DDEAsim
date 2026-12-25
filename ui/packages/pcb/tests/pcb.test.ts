import { describe, expect, it, vi } from 'vitest';
import { binding, emptyPort, resolvePort, sameInputs, startStudy } from '../src/model.js';
import type { Board, Chunk, DocumentData, Point } from '../src/model.js';
import { Fields, contains, loadFields } from '../src/fields.js';
import { PcbClient } from '../src/client.js';
import { boardBounds, componentFocus, hitBoard, projection } from '../src/geometry.js';
import { canRebind, withPort } from '../src/Setup.js';
import { validNumbers } from '../src/workspace.js';

const point: Point=[0.01,0.01];
const doc:DocumentData={
  name:'四层试片',boardPath:'试片.kicad_pcb',study:null,stale:false,
  board:{version:'20241229',sha256:'a'.repeat(64),thicknessM:0.0016,diagnostics:[],ties:[],
    layers:['F.Cu','In1.Cu','In2.Cu','B.Cu'].map((name,i)=>({name,zM:i/2000,thicknessM:35e-6})),
    footprints:2,zones:0,outline:[[[0,0],[0.02,0],[0.02,0.02],[0,0.02]]],
    holes:[{id:'孔',center:[0.002,0.002],diameterM:0.0003,net:'GND',plated:true,layers:[0,3]}],
    copper:[0,1,2].map(i=>({id:'焊盘'+i,kind:'pad',layer:i===2?1:0,net:'OUT',
      pad:{reference:i===2?'J4':'Q1',pin:'1',center:point,schematicPath:'/a'},polygon:[[0,0],[0.02,0],[0.02,0.02],[0,0.02]]})),
  } as Board,
};
const chunk:Chunk={offset:0,total:1,cells:[{
  points:[[0,0],[0.02,0],[0,0.01]],potentials:[0,0.001,0.002],sources:[2,5],layer:1,
  field:{currentDensityApm2:[3e6,-4e6],lossDensityWpm2:2e6,areaM2:0.0001},
}]};

describe('PCB 版图、输入和场量',()=>{
  it('缩放锚点、层对和焊盘 ID 不受屏幕坐标影响',()=>{
    const bounds=boardBounds(doc.board),anchor:Point=[123,201];
    const a=projection(bounds,850,620,{zoom:1,center:bounds.center});
    const b=projection(bounds,850,620,a.zoomBy(3,anchor));
    expect(b.toBoard(anchor)[0]).toBeCloseTo(a.toBoard(anchor)[0],14);
    expect(b.toBoard(anchor)[1]).toBeCloseTo(a.toBoard(anchor)[1],14);
    expect(hitBoard(doc.board,1,point).copper).toBe(2);
    expect(hitBoard(doc.board,3,[0.002,0.002]).hole).toBe(0);
    expect(componentFocus(doc.board,'Q1')?.indices).toEqual([0,1]);
    expect(componentFocus(doc.board,'不存在')).toBeUndefined();
  });
  it('剖分和命中保留带切缝的铜区孔洞',()=>{
    const ring:Point[]=[[0,0],[10,0],[10,10],[0,10],[0,0],[4,4],[4,6],[6,6],[6,4],[4,4]];
    expect(contains(ring,[5,5])).toBe(false);
    expect(contains(ring,[3,5])).toBe(true);
  });
  it('多焊盘拒绝歧义，位号和原始 ID 任一变化皆须重绑',()=>{
    const board=doc.board, study=startStudy(doc);
    const src=binding(board,0),dst=binding(board,2);
    expect(resolvePort(board,{...src,id:null})).toBe(-1);
    expect(resolvePort(board,{...src,id:dst.id})).toBe(-1);
    expect(resolvePort(board,src)).toBe(0);
    expect(canRebind(board,study)).toBe(false);
    const path=withPort(withPort(study.paths[0],'inlet',src),'outlet',dst);
    expect(canRebind(board,{...study,paths:[path]})).toBe(true);
    const trial=withPort({...path,probes:[[emptyPort(),emptyPort()]]},{index:0,pole:1},dst);
    expect(canRebind(board,{...study,paths:[trial]})).toBe(false);
    expect(study.paths[0].inlet.reference).toBe('');
  });
  it('只读路径、导航、研究变量不改变数值口径，材料和激励变更使历史过期',()=>{
    const study=startStudy(doc);
    expect(sameInputs(study,{...study,boardPath:'a',schematicPath:'b',researchVariable:'x'})).toBe(true);
    expect(sameInputs(study,{...study,paths:[{...study.paths[0],currentA:0.5}]})).toBe(false);
    expect(sameInputs(study,{...study,material:{...study.material,platingM:1e-6}})).toBe(false);
    expect(validNumbers({...study,mesh:{...study.mesh,maxTriangles:NaN}})).toBe(false);
  });
  it('按原始单元统计层、矢量、面积和单位，拒绝缺块和非有限值',()=>{
    const f=new Fields(1);f.append(chunk);
    expect(f.value(0,'voltage')).toBe(1);
    expect(f.value(0,'current')).toBe(5);
    expect(f.vector(0)).toEqual([3,-4]);
    expect(f.summary(1,'loss',1.99)).toEqual({min:2,max:2,peak:0,area:100});
    expect(f.summary(0,'loss',1.99).area).toBe(0);
    expect(f.hit(1,[0.001,0.001])).toBe(0);
    expect(f.hit(0,[0.001,0.001])).toBe(-1);
    expect(()=>f.append(chunk)).toThrow('不连续');
    expect(()=>new Fields(1).append({...chunk,cells:[{...chunk.cells[0],potentials:[0,NaN,1]}]})).toThrow('无效单元');
  });
  it('分块读取取消不返回部分场量',async()=>{
    const request=vi.fn().mockResolvedValue(chunk);
    await expect(loadFields({request} as never,{runId:'1',record:{paths:[{levels:[{stats:{triangles:1}}]}]}} as never,
      0,0,vi.fn(),()=>true)).rejects.toThrow('已停止读取场量');
    expect(request.mock.calls[0][1].limit).toBe(4096);
  });
});

describe('PCB 作业通道',()=>{
  it('只处理同请求递增进度，取消回执不抢终态',async()=>{
    const post=vi.fn(),progress=vi.fn(),client=new PcbClient(post);
    const pending=client.request('run',{study:startStudy(doc)},progress);
    const req=post.mock.calls[0][1];
    await expect(client.request('open',undefined)).rejects.toThrow('请等待');
    for (const sequence of [2,1,2,3]) client.receive('pcb.progress.v1',{...req,progress:{sequence}});
    expect(progress).toHaveBeenCalledTimes(2);
    client.cancel();
    const cancel=post.mock.calls[1][1];
    expect(cancel.targetId).toBe(req.requestId);
    client.receive('pcb.result.v1',{...cancel,ok:true,data:{accepted:true}});
    client.receive('pcb.result.v1',{...req,ok:false,diagnostic:{code:'pcb.cancelled',message:'已取消'}});
    await expect(pending).rejects.toThrow('已取消');
    const current=client.request('demo',{case:'t04-gnd-a'});
    client.receive('pcb.result.v1',{...req,ok:true,data:{runId:'过时'}});
    client.receive('pcb.result.v1',{...post.mock.calls[2][1],ok:true,data:doc});
    expect(await current).toEqual(doc);
  });
});
