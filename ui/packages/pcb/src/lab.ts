import { useState } from 'react';
import type { PcbClient } from './client.js';
import { groupOf, presets } from './experiment.js';
import type {
  Experiment, ExperimentPreview, ExperimentRun, ExperimentSnapshot, Group, PartKey, ThermalCell, ThermalOutput,
} from './experiment.js';
import { sameInputs, startStudy, type Progress, type Study } from './model.js';
import type { SceneController, Workspace } from './scene.js';

const stage:Record<string,string>={
  emi:'传导分析',receiver:'接收机扫描',dpt:'双脉冲',validation:'核验输入',geometry:'生成几何',copper:'读取铜损',thermalMesh:'热网格',projection:'投影损耗',
  steady:'稳态导热',transient:'瞬态热步进',extraction:'提取寄生',impedance:'阻抗扫频',archive:'写入归档',
};
interface State {
  preset:string;
  edit?:Experiment;
  preview?:ExperimentPreview;
  previewStudy?:Study;
  copper?:string;
  selected?:string;
  compare?:string;
}
const defaultState=(group:Group):State=>({preset:presets[group][0][0]});
const encode=(obj:unknown)=>JSON.stringify(obj,(_,v)=>typeof v==='object'&&v&&!Array.isArray(v)?
  Object.fromEntries(Object.keys(v).sort().map(k=>[k,v[k]])):v);
export const equal=(a:unknown,b:unknown)=>encode(a)===encode(b);

export function compareReason(a:ExperimentSnapshot,b:ExperimentSnapshot) {
  if (a.record.boardSha256!==b.record.boardSha256) return '版图摘要不同';
  if (a.record.studyDigest!==b.record.studyDigest) return '端口、材料、激励或网格不同';
  if (a.record.parent?.inputDigest!==b.record.parent?.inputDigest) return '上游铜损来源不一致';
  if (!a.record.converged||!b.record.converged) return '至少一版未通过数值检查';
  if (a.experiment.kind!==b.experiment.kind) return '模型类型不同';
  const x=structuredClone(a.experiment),y=structuredClone(b.experiment);
  if (x.kind==='thermal' && y.kind==='thermal') {
    if (!!x.settings.transient!==!!y.settings.transient) return '稳态和瞬态的时间口径不同';
    if (x.settings.transient && y.settings.transient && x.settings.transient.feedback!==y.settings.transient.feedback) {
      if (x.settings.transient.feedback!==y.settings.transient.feedback) x.settings.transient.feedback=y.settings.transient.feedback;
    } else if (x.settings.topHWpm2k===x.settings.bottomHWpm2k && y.settings.topHWpm2k===y.settings.bottomHWpm2k) {
      x.settings.topHWpm2k=y.settings.topHWpm2k;
      x.settings.bottomHWpm2k=y.settings.bottomHWpm2k;
    }
  } else if (x.kind==='parasitics'&&y.kind==='parasitics') {
    x.settings.c103OffsetM=y.settings.c103OffsetM;
  } else if (x.kind==='emi'&&y.kind==='emi' && !!x.settings.filter!==!!y.settings.filter) {
    x.settings.filter=y.settings.filter;
  } else if (x.kind==='dpt'&&y.kind==='dpt') {
    x.settings.extraction.c103OffsetM=y.settings.extraction.c103OffsetM;
  } else if (x.kind==='output'&&y.kind==='output') x.settings.includeC106=y.settings.includeC106;
  if (!equal(x,y)) return '其他设置也发生了变化，请按同一口径复算';
  return '';
}

export async function readExperimentPart<T>(client:PcbClient,runId:string,key:PartKey,total:number|undefined,
  cancelled:()=>boolean,progress:(n:number)=>void,frame?:number) {
  if (total!==undefined && (!Number.isSafeInteger(total)||total<1)) throw new Error('分块总数无效，请检查运行记录');
  const items:T[]=[];
  while (total===undefined||items.length<total) {
    const result=await client.request('experimentPart',{runId,key,offset:items.length,limit:4096,frame});
    if (cancelled()) throw new Error('已停止读取，完整记录仍可打开');
    total??=result.total;
    if (!Number.isSafeInteger(total)||total<1||result.offset!==items.length||result.total!==total||!Array.isArray(result.items)||!result.items.length||
      result.items.length>4096||result.items.length>total-items.length) throw new Error('多物理结果分块不连续');
    items.push(...result.items as T[]);
    progress(items.length/total);
  }
  return items;
}

export type Lab = ReturnType<typeof useExperiments>;
export function useExperiments(client:PcbClient,w:Workspace,c:SceneController) {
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
  const valid=!!w.study&&w.valid&&!w.sourceChanged&&!w.frozen;
  const preview=w.study&&state.previewStudy&&sameInputs(state.previewStudy,w.study)?state.preview:undefined;
  const stale=selected && (!w.study || !sameInputs(w.study,selected.study) ||
    !equal(state.edit,selected.experiment)||(state.copper||undefined)!==selected.record.parent?.runId);
  const attached=w.runs.filter(r=>r.record.converged&&w.study&&sameInputs(r.record.study,w.study));
  function progress(p:Progress) {
    if (w.cancelled()) return;
    const detail=p.path!==null&&p.level?(' · '+p.path+' / '+p.level):'';
    w.say((stage[p.stage]??'正在计算')+detail);
  }
  function setEdit(edit:Experiment) {patch({edit,preview:undefined});}
  async function plan(preset?:string,settings?:unknown,loadDemo=false) {
    await w.runTask('正在核验工况和资源',async()=>{
      let study=w.study;
      if (loadDemo) {
        const data=await client.request('demo',{case:w.demo});
        w.bindDocument(data);
        c.reset();c.navigate(group);
        study=startStudy(data);
      }
      if (!study) throw new Error('请先打开版图');
      const result=await client.request('experimentPlan',preset?{study,preset}:{study,experiment:(settings??state.edit) as Experiment});
      if (groupOf(result.experiment)!==group) throw new Error('工况类型与当前页面不符，请切换到相应分析页');
      patch({edit:result.experiment,preview:result.preview,previewStudy:study,...(preset?{preset,copper:undefined}:{})});
      w.say('已核验 '+result.preview.title);
    });
  }
  function register(output:ExperimentRun,study:Study,board:ExperimentSnapshot['board']) {
    const category=groupOf(output.experiment);
    const previous=states[category]?.selected;
    remember(old=>[{...output,study,board},...old.filter(r=>r.runId!==output.runId)]);
    patch({selected:output.runId,edit:output.experiment,copper:output.record.parent?.runId,compare:previous===output.runId?undefined:previous},category);
  }
  async function run() {
    if (!w.study||!w.board||!state.edit||!valid) return;
    const {study,board}=w;
    await w.runTask('正在冻结分析输入',async()=>{
      const input={study,experiment:state.edit!};
      if (!preview) {
        const plan=await client.request('experimentPlan',input);
        if (w.cancelled()) throw new Error('已取消分析');
        patch({preview:plan.preview,previewStudy:study});
      }
      const output=await client.request('experimentRun',{...input,copperRunId:state.copper||undefined},progress);
      register(output,study,board);
      w.say(output.record.converged?'分析已完成，数值检查通过':'分析已完成，尚未通过全部数值检查');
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
    patch({selected:run.runId,edit:run.experiment,preview:undefined,previewStudy:undefined,copper:run.record.parent?.runId,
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
  return {client,group,state,patch,list,valid,preview,stale,attached,selected,compare,heat:heat?.id===selected?.runId?heat:undefined,
    setEdit,plan,run,open,restore,readHeat,w,c};
}
