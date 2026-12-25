import { useMemo, useRef, useState } from 'react';
import { PcbError, type PcbClient } from './client.js';
import { loadFields, type Fields } from './fields.js';
import type { Comparison, Diagnostic, DocumentData, Point, Preview, Progress, Run, Snapshot, Study } from './model.js';
import { sameInputs, startStudy } from './model.js';

const stages:Record<string,string>={prepare:'检查输入',mesh:'生成网格',solve:'求解直流场',write:'保存场量'};
export const demoCases=[
  ['t04-gnd-a','回流 A · 20 µm'],['t04-gnd-b','回流 B · 单孔 10 µm'],
  ['t04-l101-a','第一相 A'],['t04-l101-b','第一相 B'],
  ['t04-l201-a','第二相 A'],['t04-l201-b','第二相 B'],
] as const;

export const sameStudy = (s:Study, b:Study) => JSON.stringify(s)===JSON.stringify(b);
export function validNumbers(study: unknown) {
  const valid=(v:unknown):boolean=>typeof v==='number'?Number.isFinite(v)
    :v===null||typeof v!=='object'||Object.values(v).every(valid);
  return valid(study);
}

export function useWorkspace(client:PcbClient) {
  const [doc,bind]=useState<DocumentData|null>(null);
  const [initial,setInitial]=useState<Study|null>(null);
  const [draft,edit]=useState<Study|null>(null);
  const [runs,remember]=useState<Snapshot[]>([]);
  const [last,setLast]=useState<Snapshot|null>(null);
  const [replay,setReplay]=useState<Snapshot|null>(null);
  const [preview,setPreview]=useState<{study:Study;data:Preview}|null>(null);
  const [status,say]=useState('就绪');
  const [diagnostic,warn]=useState<Diagnostic>();
  const [busy,block]=useState(false);
  const [fraction,setFraction]=useState<number>();
  const [demo,setDemo]=useState<string>(demoCases[0][0]);
  const [a,setA]=useState(''),[b,setB]=useState('');
  const [comparison,setComparison]=useState<Comparison>();
  const [pair,setPair]=useState<[Fields,Fields]>();
  const [cache,setCache]=useState<{key:string;data:Fields}>();
  const job=useRef({locked:false,cancel:false});
  const study=replay?.record.study??draft;
  const dirty=!!(draft && initial && !sameStudy(initial,draft));
  const valid=!!(study && validNumbers(study));
  const activeRun=replay??(last&&valid&&study&&sameInputs(study,last.record.study)?last:null);
  const currentPreview=!replay&&study&&valid&&preview&&sameInputs(study,preview.study)?preview.data:undefined;
  const board=replay?.board??doc?.board;
  const frozen=!!replay;
  const stale=!frozen && !!last && !activeRun;
  const sourceChanged=study?.boardSha256!==board?.sha256;
  const left=runs.find(r=>r.runId===a), right=runs.find(r=>r.runId===b);
  const diagnostics=useMemo(()=>{
    const list=[...diagnostic?[diagnostic]:[],...board?.diagnostics??[],...currentPreview?.diagnostics??[],...activeRun?.record.diagnostics??[]];
    return [...new Map(list.map(d=>[JSON.stringify(d),d])).values()];
  },[diagnostic,board,currentPreview,activeRun]);

  async function runTask(title:string,task:()=>Promise<void>) {
    if (job.current.locked) return false;
    job.current={locked:true,cancel:false};
    block(true);say(title);warn(undefined);setFraction(undefined);
    try {
      await task();
      return true;
    } catch (error) {
      if (error instanceof PcbError) {
        const d=error.diagnostic;
        if (d.code!=='pcb.cancelled') warn(d);
        say(d.code==='pcb.cancelled'?'已取消，保留上次完整结果':d.message);
      } else {
        const message=error instanceof Error?error.message:'请求未完成，请核对当前输入';
        say(message);
        if (!job.current.cancel) warn({stage:'desktop',code:'pcb.ui',severity:'error',message,
          suggestion:'请检查分析配置或重开完整记录',object:null,net:null});
      }
      return false;
    } finally {
      job.current.locked=false;
      block(false);
    }
  }

  function cancel() {
    job.current.cancel=true;
    say('正在取消，等待宿主确认');
    client.cancel();
  }

  function selectPair(idA:string,idB:string) {
    setA(idA);setB(idB);setComparison(undefined);setPair(undefined);
  }
  function register(board:DocumentData['board'],output:Run) {
    const snapshot: Snapshot={runId:output.runId,record:output.record,dir:output.dir,board};
    remember(old=>[snapshot,...old.filter(r=>r.runId!==snapshot.runId)]);
    setLast(snapshot);
    selectPair(a||snapshot.runId,snapshot.runId);
    setCache(undefined);
  }

  function bindDocument(data:DocumentData) {
    const s=startStudy(data);
    if (!s.paths.length) s.paths=startStudy({...data,study:null}).paths;
    bind(data);edit(s);setInitial(s);setReplay(null);
    setLast(null);setPreview(null);setCache(undefined);setPair(undefined);
  }
  function open(action:'open'|'history'|'demo', chosen=demo) {
    return runTask(action==='history'?'正在校验运行记录':'正在读取版图',async()=>{
      const previous=action==='history'?await client.request('history',undefined):undefined;
      const data=previous??(action==='demo'?await client.request('demo',{case:chosen}):await client.request('open',undefined));
      bindDocument(data);
      if (action==='demo') setDemo(chosen);
      if (previous) register(previous.board,previous);
      say(data.stale?'源板已变更，请核对映射':'已读取 '+data.name);
    });
  }

  function save() {
    return runTask('正在另存配置',async()=>{
      const data=await client.request('save',{study:draft!});
      const name=data.path.split(/[\\/]/).pop()??data.path;
      bind({...doc!,study:data.study,name,boardPath:data.study.boardPath,stale:false});
      edit(data.study);setInitial(data.study);
      say('已另存 '+data.path);
    });
  }

  function compute(action:'preview'|'run') {
    return runTask(action==='run'?'准备运行':'正在生成预览网格',async()=>{
      const s=draft!;
      if (action==='preview') {
        const data=await client.request('preview',{study:s});
        setPreview({study:s,data});
        say('网格预览完成，图中仅显示抽样单元');
      } else {
        const data=await client.request('run',{study:s},(p:Progress)=>{
          if (job.current.cancel) return;
          const ix=p.path??0, level=p.level??0;
          const step=['mesh','solve','write'].indexOf(p.stage);
          setFraction(step<0?0:((ix*s.mesh.levels+level)*3+step)/(s.paths.length*s.mesh.levels*3));
          say((stages[p.stage]??'正在运行')+(p.path===null?'':' · 路径 '+(ix+1)+' · 第 '+(level+1)+' 档'));
        });
        register(doc!.board,data);
        say(data.record.converged?'三档复算完成，末两档收敛':s.mesh.levels===1?'单档试算完成':'末两档尚未收敛');
      }
    });
  }

  function readFields(run:Snapshot,pathIndex:number,levelIndex:number,start=0,weight=1) {
    return loadFields(client,run,pathIndex,levelIndex,v=>{
      const n=start+v*weight;
      setFraction(n);say('正在读取原始场量 · '+Math.round(n*100)+'%');
    },()=>job.current.cancel);
  }
  function fieldsFor(path:number,level:number) {
    if (cache?.key===activeRun?.runId+'/'+path+'/'+level) return cache.data;
  }
  function fetchFields(path:number,level:number) {
    const run=activeRun!;
    if (fieldsFor(path,level)) return Promise.resolve(true);
    return runTask('正在校验场量',async()=>{
      const data=await readFields(run,path,level);
      setCache({key:run.runId+'/'+path+'/'+level,data});
      say('已读取 '+data.count.toLocaleString('zh-CN')+' 个单元');
    });
  }

  function compare(exportFile:boolean) {
    return runTask(exportFile?'正在导出对照报告':'正在校验两份运行记录',async()=>{
      if (exportFile) {
        const result=await client.request('export',{a,b});
        setComparison(result.comparison);say('已导出 '+result.path);
      } else {
        const result=await client.request('compare',{a,b});
        setComparison(result);
        say(result.comparable?'已比较两版最细档结果':'两版不可比较，请检查差异');
      }
    });
  }

  function compareFields(path:number) {
    return runTask('正在读取两组场量',async()=>{
      const last=left!.record.paths[path].levels.length-1;
      const f=await readFields(left!,path,last,0,0.5);
      const g=a===b?f:await readFields(right!,path,last,0.5,0.5);
      setPair([f,g]);say('已按两组原始场量生成共同色标');
    });
  }
  async function query(pathIndex:number,levelIndex:number,layer:number,start:Point,end:Point) {
    let value:number|undefined;
    await runTask('正在查询截面',async()=>{
      const result=await client.request('section',{runId:activeRun!.runId,pathIndex,levelIndex,layer,start,end});
      value=result.meanApm2;
      say('已查询原始单元，截面端点只影响本次读数');
    });
    return value;
  }
  return {runTask,setFraction,bindDocument,cancelled:()=>job.current.cancel,doc,board,study,edit,dirty,runs,last,replay,setReplay,activeRun,stale,sourceChanged,valid,frozen,
    status,say,diagnostic,diagnostics,busy,fraction,demo,setDemo,open,save,cancel,compute,
    currentPreview,fieldsFor,fetchFields,query,left,right,a,b,selectPair,comparison,compare,pair,setPair,compareFields};
}
