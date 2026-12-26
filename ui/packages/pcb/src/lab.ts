import { useMemo, useState } from 'react';
import { ekaPlacements } from './ekaPlacements.js';
import type { PcbClient } from './client.js';
import { groupOf, presets } from './experiment.js';
import type {
  Experiment, ExperimentPreview, ExperimentRun, ExperimentSnapshot, Group, LabComparison, PartKey, ThermalCell, ThermalOutput, WindowMap,
} from './experiment.js';
import { sameInputs, startStudy, type Progress, type Study } from './model.js';
import type { SceneController, Workspace } from './scene.js';

const stage:Record<string,string>={
  replay:'重放开关窗口',buck:'求解双相电路',load:'核对负载表',emi:'传导分析',receiver:'接收机扫描',dpt:'双脉冲',validation:'核验输入',geometry:'生成几何',copper:'读取铜损',thermalMesh:'热网格',projection:'投影损耗',
  steady:'稳态导热',transient:'瞬态热步进',extraction:'提取寄生',impedance:'阻抗扫频',archive:'写入归档',
};
interface State {
  preset:string;
  mapping?:WindowMap;
  edit?:Experiment;
  preview?:ExperimentPreview;
  previewStudy?:Study;
  copper?:string;
  temperature?:string;
  emiSource?:string;
  selected?:string;
  compare?:string;
  comparison?:{a:string;b:string;data:LabComparison};
}
const defaultState=(group:Group):State=>({preset:presets[group][0][0]});
const encode=(obj:unknown)=>JSON.stringify(obj,(_,v)=>typeof v==='object'&&v&&!Array.isArray(v)?
  Object.fromEntries(Object.keys(v).sort().map(k=>[k,v[k]])):v);
export const equal=(a:unknown,b:unknown)=>a===b||encode(a)===encode(b);

export function compareReason(a:ExperimentSnapshot,b:ExperimentSnapshot) {
  if (a.record.boardSha256!==b.record.boardSha256) return '版图摘要不同';
  if (a.record.studyDigest!==b.record.studyDigest) return '端口、材料、激励或网格不同';
  if (a.record.parent?.inputDigest!==b.record.parent?.inputDigest) return '上游铜损来源不一致';
  if (!a.record.converged||!b.record.converged) return '至少一版未通过数值检查';
  if (a.experiment.kind!==b.experiment.kind) return '模型类型不同';
  const x=structuredClone(a.experiment),y=structuredClone(b.experiment);
  if (x.kind==='buck'&&y.kind==='buck') {
    x.settings.groundOffsetV=y.settings.groundOffsetV;
  } else if (x.kind==='thermal'&&y.kind==='thermal') {
    if (!!x.settings.transient!==!!y.settings.transient) return '稳态和瞬态的时间口径不同';
    delete x.settings.continuation;
    delete y.settings.continuation;
    if (x.settings.transient&&y.settings.transient&&x.settings.transient.feedback!==y.settings.transient.feedback) {
      x.settings.transient.feedback=y.settings.transient.feedback;
    } else {
      const keys=['topHWpm2k','bottomHWpm2k','sideHWpm2k'] as const;
      const changed=keys.filter(k=>x.settings[k]!==y.settings[k]);
      if (changed.length===1) x.settings[changed[0]]=y.settings[changed[0]];
    }
  } else if (x.kind==='emi'&&y.kind==='emi') {
    x.settings.filter=y.settings.filter;
  } else if (x.kind==='output'&&y.kind==='output') {
    if (x.settings.includeC106!==y.settings.includeC106&&!equal(x.settings.temperature??null,y.settings.temperature??null))
      return '同时改变了去耦装配和工作温度';
    delete x.settings.temperature;
    delete y.settings.temperature;
    x.settings.includeC106=y.settings.includeC106;
    delete x.settings.frozenModel;
    delete y.settings.frozenModel;
  } else if ((x.kind==='dpt'||x.kind==='parasitics')&&(y.kind==='dpt'||y.kind==='parasitics')) {
    const first=x.kind==='dpt'?x.settings.extraction:x.settings;
    const second=y.kind==='dpt'?y.settings.extraction:y.settings;
    first.c103OffsetM=second.c103OffsetM;
    first.parameters.boardSha256=second.parameters.boardSha256;
    delete first.frozenModel;
    delete second.frozenModel;
  }
  if (!equal(x,y)) return '其他设置也发生了变化，请按同一口径复算';
  return '';
}

export type PartWindow={start?:number;end?:number;stride?:number};
export async function readExperimentPart<T>(client:PcbClient,runId:string,key:PartKey,total:number|undefined,
  cancelled:()=>boolean,progress:(n:number)=>void,frame?:number,window:PartWindow={}) {
  const {start=0,stride=1}=window;
  let end=window.end??total;
  if (total!==undefined && (!Number.isSafeInteger(total)||total<1) || !Number.isSafeInteger(start)||start<0 ||
    !Number.isSafeInteger(stride)||stride<1 || end!==undefined&&(!Number.isSafeInteger(end)||end<=start||total!==undefined&&end>total))
    throw new Error('分块范围无效，请检查运行记录');
  const items:T[]=[];
  let offset=start;
  while (end===undefined||offset<end) {
    const limit=end===undefined?4096:Math.min(4096,Math.ceil((end-offset)/stride));
    const result=await client.request('experimentPart',{runId,key,offset,limit,frame,...(stride===1?{}:{stride})});
    if (cancelled()) throw new Error('已停止读取，完整记录仍可打开');
    total??=result.total;
    end??=total;
    if (!Number.isSafeInteger(total)||total<1||end>total||result.offset!==offset||result.total!==total||!Array.isArray(result.items)||
      !result.items.length||result.items.length>limit||result.items.length>Math.ceil((end-offset)/stride))
      throw new Error('多物理结果分块不连续');
    items.push(...result.items as T[]);
    offset=start+items.length*stride;
    progress(Math.min(1,(offset-start)/(end-start)));
  }
  return items;
}

export type OverlayMode='plain'|'emi'|'heat'|'both';
export type Lab = ReturnType<typeof useExperiments>;
export function useExperiments(client:PcbClient,w:Workspace,c:SceneController) {
  const [overlay,setOverlay]=useState<OverlayMode>('plain');
  const [states,setStates]=useState<Partial<Record<Group,State>>>({});
  const [records,remember]=useState<ExperimentSnapshot[]>([]);
  const [heat,setHeat]=useState<{id:string;cells:ThermalCell[];frame?:number;temperature?:number[]}>();
  const group:Group=Object.hasOwn(presets,c.page)?c.page as Group:'thermal';
  const state=states[group]??defaultState(group);
  const patch=(update:Partial<State>,category:Group=group)=>setStates(old=>({
    ...old,[category]:{...(old[category]??defaultState(category)),...update},
  }));
  const list=records.filter(r=>groupOf(r.experiment)===group);
  const selected=list.find(r=>r.runId===state.selected);
  const compare=list.find(r=>r.runId===state.compare);
  const reason=useMemo(()=>selected&&compare?compareReason(compare,selected):'', [selected,compare]);
  const comparison=state.comparison?.a===compare?.runId&&state.comparison?.b===selected?.runId?state.comparison?.data:undefined;
  const transient=selected?.experiment.kind==='thermal'?(selected.output as ThermalOutput).transient:null;
  const canResume=!!transient&&!transient.finished&&!!selected&&w.study&&sameInputs(selected.study,w.study)&&
    selected.experiment.kind==='thermal'&&state.edit?.kind==='thermal'&&
    equal({...selected.experiment.settings,continuation:null},{...state.edit.settings,continuation:null})&&
    (state.copper||undefined)===selected.record.parent?.runId;
  const valid=!!w.study&&w.valid&&!w.sourceChanged&&!w.frozen;
  const preview=w.study&&state.previewStudy&&sameInputs(state.previewStudy,w.study)?state.preview:undefined;
  const stale=selected && (!w.study || !sameInputs(w.study,selected.study) ||
    !!state.temperature||!!state.emiSource||!equal(state.edit,selected.experiment)||(state.copper||undefined)!==selected.record.parent?.runId);
  const sources=records.filter(r=>r.experiment.kind==='thermal'&&r.record.converged&&
    (r.output as ThermalOutput).transient?.finished!==false&&w.study&&sameInputs(w.study,r.study));
  const drives=records.filter(r=>r.record.kind==='buck'&&r.record.converged&&w.study&&sameInputs(w.study,r.study));
  const attached=w.runs.filter(r=>r.record.converged&&w.study&&sameInputs(r.record.study,w.study));
  function progress(p:Progress) {
    if (w.cancelled()) return;
    const detail=p.path!==null&&p.level?(' · '+p.path+' / '+p.level):'';
    w.say((stage[p.stage]??'正在计算')+detail);
  }
  function setEdit(edit:Experiment) {patch({edit,preview:undefined});}
  async function plan(preset?:string,settings?:unknown,loadDemo=false) {
    return w.runTask('正在核验工况和资源',async()=>{
      let study=w.study;
      if (loadDemo) {
        const data=await client.request('demo',{case:w.demo});
        w.bindDocument(data);
        c.reset();c.navigate(group);
        study=startStudy(data);
      }
      if (!study) throw new Error('请先打开版图');
      const result=preset==='replay'?
        await client.request('experimentWindow',{study,mapping:state.mapping}):
        await client.request('experimentPlan',preset?{study,preset}:{study,experiment:(settings??state.edit) as Experiment,
          temperatureRunId:settings?undefined:state.temperature,sourceRunId:settings?undefined:state.emiSource});
      if (groupOf(result.experiment)!==group) throw new Error('工况类型与当前页面不符，请切换到相应分析页');
      patch({edit:result.experiment,preview:result.preview,previewStudy:study,temperature:settings||preset?undefined:state.temperature,
        emiSource:!settings&&!preset&&result.experiment.kind==='emi'&&result.experiment.settings.excitation.type==='buck'?state.emiSource:undefined,
        ...(preset?{preset,copper:undefined}:{})});
      w.say('已核验 '+result.preview.title);
    });
  }
  function register(output:ExperimentRun,study:Study,board:ExperimentSnapshot['board']) {
    const category=groupOf(output.experiment);
    const previous=states[category]?.selected;
    remember(old=>[{...output,study,board},...old.filter(r=>r.runId!==output.runId)]);
    patch({selected:output.runId,edit:output.experiment,temperature:undefined,emiSource:undefined,mapping:output.experiment.kind==='replay'?output.experiment.settings.committed.mapping:undefined,copper:output.record.parent?.runId,compare:previous===output.runId?undefined:previous},category);
  }
  async function compareRuns(exportFile=false) {
    if (!compare||!selected) return;
    const {runId:a}=compare,{runId:b}=selected;
    await w.runTask(exportFile?'正在导出两版对照报告':'正在核对两版输入和指标',async()=>{
      if (exportFile) {
        const result=await client.request('experimentExport',{a,b});
        patch({comparison:{a,b,data:result}});
        w.say('已导出两版对照报告');
      } else {
        const data=await client.request('experimentCompare',{a,b});
        patch({comparison:{a,b,data}});
        w.say(data.comparable?'已核对两版记录':'两版不可直接对照，请查看原因');
      }
    });
  }
  async function run(resume=false) {
    if (!w.study||!w.board||!state.edit||!valid) return;
    const {study,board}=w;
    await w.runTask('正在冻结分析输入',async()=>{
      const edit=state.edit!;
      let stopS=edit.kind==='thermal'?edit.settings.continuation?.stopS??undefined:undefined;
      if (resume&&transient&&stopS!==undefined&&stopS<=transient.checkpointTimeS) stopS=undefined;
      const input={study,temperatureRunId:state.temperature,sourceRunId:state.emiSource,experiment:edit.kind==='thermal'?{...edit,settings:{...edit.settings,continuation:undefined}}:edit};
      if (!preview) {
        const plan=await client.request('experimentPlan',input);
        if (w.cancelled()) throw new Error('已取消分析');
        patch({preview:plan.preview,previewStudy:study});
      }
      const output=await client.request('experimentRun',{...input,copperRunId:state.copper||undefined,stopS,resumeRunId:resume?selected?.runId:undefined},progress);
      register(output,study,board);
      const t=output.experiment.kind==='thermal'?(output.output as ThermalOutput).transient:null;
      w.say(t&&!t.finished?'已归档检查点，可从 '+t.checkpointTimeS+' s 继续计算':output.record.converged?'分析已完成，数值检查通过':'分析已完成，尚未通过全部数值检查');
    });
  }
  // 快速入口也走桌面端的核验、求解和归档流程，保留本次会话的所有分析记录。
  async function quickRun(preset:'emi'|'thermal') {
    if(!valid||!w.study||!w.board||w.board.sha256!==ekaPlacements.boardSha256) return;
    const {study,board}=w;
    await w.runTask('正在核验 EKA 工况',async()=>{
      const plan=await client.request('experimentPlan',{study,preset});
      if(w.cancelled()) throw Error('已取消分析');
      if(plan.experiment.kind!==preset) throw Error('返回的分析类型与所选工况不一致');
      const output=await client.request('experimentRun',{study,experiment:plan.experiment},progress);
      if(output.record.boardSha256!==board.sha256) throw Error('求解结果与当前版图不符');
      register(output,study,board);
      patch({preset,preview:plan.preview,previewStudy:study},preset);
      w.say(output.record.converged?'已完成求解，正在生成整板叠图':'计算结束，请查看数值检查和诊断');
    });
  }
  async function open() {
    await w.runTask('核验多物理运行记录',async()=>{
      const data=await client.request('experimentHistory',undefined);
      const category=groupOf(data.experiment);
      w.bindDocument(data);
      c.reset();c.navigate(category);
      patch({preview:undefined,previewStudy:undefined},category);
      register(data,startStudy(data),data.board);
      w.say('已重开 '+data.record.title+' · '+data.runId.slice(0,8));
    });
  }
  function restore(run:ExperimentSnapshot) {
    patch({selected:run.runId,edit:run.experiment,temperature:undefined,emiSource:undefined,mapping:run.experiment.kind==='replay'?run.experiment.settings.committed.mapping:undefined,preview:undefined,previewStudy:undefined,copper:run.record.parent?.runId,
      compare:run.runId===state.selected?undefined:state.selected});
    w.say('已显示历史结果。复算时使用当前直流输入与此记录的设置。');
  }
  async function readHeat(frame?:number) {
    if (!selected) return;
    const output=selected.output as ThermalOutput;
    const id=selected.runId;
    await w.runTask('正在读取温度场',async()=>{
      const cells=heat?.id===id?heat.cells:
        await readExperimentPart<ThermalCell>(client,id,'cells',output.cellCount,w.cancelled,w.setFraction);
      if (cells.some(cell=>!Number.isFinite(cell.temperatureC)||!(cell.areaM2>0)||!Array.isArray(cell.centerM)))
        throw new Error('温度场单元无效，拒绝显示');
      const temperature=frame===undefined?undefined:
        await readExperimentPart<number>(client,id,'temperatures',cells.length,w.cancelled,w.setFraction,frame);
      if (temperature?.some(t=>!Number.isFinite(t))) throw new Error('瞬态温度含无效读数');
      setHeat({id,cells,frame,temperature});w.say('已读取 '+cells.length+' 个热单元');
    });
  }
  return {client,records,quickRun,overlay,setOverlay,emiRun:states.emi?.selected,group,state,patch,list,valid,preview,stale,attached,selected,compare,heat:heat?.id===selected?.runId?heat:undefined,
    setEdit,plan,run,open,restore,readHeat,canResume,transient,compareRuns,comparison,reason,sources,drives,w,c};
}
