import { afterEach, describe, expect, it, vi } from 'vitest';
import { PcbClient, pcbExtensions } from '@ddea/pcb';
import { WorkbenchBridge } from '../src/bridge.js';

function harness() {
  const postMessage=vi.fn();
  vi.stubGlobal('window',{chrome:{webview:{postMessage}}});
  const bridge=new WorkbenchBridge({
    onFixtureLoaded:vi.fn(),onFixtureError:vi.fn(),onExportCompleted:vi.fn(),onExportError:vi.fn(),
    onPcbMessage:(type,payload)=>client.receive(type,payload),
  });
  const client=new PcbClient((type,payload)=>bridge.send(type,payload));
  const last=()=>postMessage.mock.calls.at(-1)![0];
  const send=(payload:object,type='pcb.result.v1')=>bridge.dispatchIncoming({protocolVersion:'1.0',type,payload});
  return {client,last,send};
}

describe('工作台多物理消息',()=>{
  afterEach(()=>vi.unstubAllGlobals());
  it('登记全部分析入口且路由值不冲突',()=>{
    expect(pcbExtensions.map(item=>item.id).sort()).toEqual(['buck','dpt','emi','load','parasitics','pdn','replay','thermal']);
  });
  it('波形读数按运行编号和帧、原始偏移、步幅路由',async()=>{
    const {client,last,send}=harness();
    const input={runId:'甲',key:'waveform' as const,offset:3,limit:9,frame:2,stride:4};
    const done=client.request('experimentPart',input);
    const request=last();
    expect(request.type).toBe('pcb.request.v1');
    expect(request.payload).toMatchObject({action:'experimentPart',...input});
    const data={offset:3,total:8000,items:[{timeS:1e-9}]};
    send({action:'experimentPart',requestId:'过期',ok:true,data:{items:[]}});
    send({...request.payload,ok:true,data});
    await expect(done).resolves.toEqual(data);
  });
  it('接收机作业只消费同一请求的递增进度和真实终态',async()=>{
    const {client,last,send}=harness();
    const progress=vi.fn();
    const done=client.request('experimentRun',{study:{
      schemaVersion:1,boardPath:'演示.kicad_pcb',boardSha256:'a'.repeat(64),temperatureC:20,
      schematicPath:null,researchVariable:null,paths:[],
      material:{resistivityOhmM:1.72e-8,temperatureC:20,source:'试验',thicknessM:{},zM:{},platingM:null,
        diameterKind:null,viaPlatingM:{}},
      mesh:{edgeM:0.0016,levels:3,maxTriangles:100000,maxIterations:5000,tolerance:1e-8},
    },preset:'emi',sourceRunId:'上游'},progress);
    const source=last().payload;
    expect(source.sourceRunId).toBe('上游');
    for (const sequence of [2,2,1,3]) send({...source,progress:{sequence,stage:'receiver'}},'pcb.progress.v1');
    expect(progress.mock.calls.map(v=>v[0].sequence)).toEqual([2,3]);
    client.cancel();
    expect(last().payload).toMatchObject({action:'cancel',targetId:source.requestId});
    send({...last().payload,ok:true,data:{accepted:true}});
    send({...source,ok:false,diagnostic:{code:'pcb.cancelled',message:'已取消'}});
    await expect(done).rejects.toThrow('已取消');
  });
});
