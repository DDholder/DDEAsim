import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ekaPlacements } from './ekaPlacements.js';
import type { ExperimentSnapshot, ThermalCell, ThermalOutput, ThermalSettings } from './experiment.js';
import { boardBounds } from './geometry.js';
import { readExperimentPart, type Lab } from './lab.js';
import { fmt, mm, type Board } from './model.js';
import type { Heat3D } from './renderer3d.js';
import { thermalGrid, thermalTexture } from './thermal3d.js';

type ThermalRun=Omit<ExperimentSnapshot,'experiment'|'output'> & {
  experiment:{kind:'thermal';settings:ThermalSettings};output:ThermalOutput;
};
type Quantity='temperature'|'rise';
type Snapshot={id:string;cells:ThermalCell[];frame?:number;temperature?:number[]};
type Props={lab:Lab;board:Board;show:(field:Heat3D|undefined)=>void;open:()=>void};

// 工作台按最新运行或重开顺序登记。只认冻结板摘要，不借用当前选中工况的参数。
export function boardHeatRuns(records:ExperimentSnapshot[],board:Board) {
  return records.filter((run):run is ThermalRun=>run.experiment.kind==='thermal'&&
    run.record.boardSha256===board.sha256&&run.study.boardSha256===board.sha256&&run.board.sha256===board.sha256);
}

type Choice={head:string;id:string};

export function boardHeatSource(lab:Pick<Lab,'records'|'selected'|'heat'>,board:Board,choice?:Choice) {
  const runs=boardHeatRuns(lab.records,board);
  // 从热页跳转时尊重已选归档。新计算会同步更新 lab.selected，否则取本板最新一条。
  const initial=runs.find(r=>r.runId===lab.selected?.runId)??runs[0];
  const head=initial?.runId;
  const current=(choice&&choice.head===head&&runs.find(r=>r.runId===choice.id))||initial;
  const heat=lab.heat;
  const index=heat?.frame;
  const frame=current&&heat?.id===current.runId&&heat.temperature&&index!==undefined&&
    current.output.transient?.frames[index]?index:-1;
  return {runs,head,current,frame};
}

function ambient(run:ThermalRun,frame:number) {
  const settings=run.experiment.settings;
  if(frame<0) return settings.ambientC;
  const t=run.output.transient?.frames[frame]?.timeS;
  // 帧记录保存步末状态。位于负载边沿的帧仍使用刚完成的热窗。
  const window=t===undefined?undefined:settings.transient?.windows.find(w=>w.startS<=t&&t<=w.endS);
  if(!window) throw new Error('温度帧与冻结热窗不匹配');
  return window.ambientC??settings.ambientC;
}

export async function readBoardHeat(client:Lab['client'],run:ThermalRun,frame:number,cache:Snapshot|undefined,
  cancelled:()=>boolean,progress:(fraction:number)=>void) {
  const {runId:id,output}=run;
  const size=output.levels.at(-1)?.cellSizeM;
  const box=boardBounds(run.board);
  const cols=size&&Math.round(box.width/size[0]),rows=size&&Math.round(box.height/size[1]);
  if(!cols||!rows||cols<1||rows<1||cols*rows>500_000||
    output.cellCount>500_000||!Number.isSafeInteger(output.cellCount)||output.cellCount<=0||
    !output.layers.length||output.layers.length!==run.board.layers.length||
    output.layers.some((name,i)=>name!==run.board.layers[i].name))
    throw new Error('热场网格或图层与当前板不符');
  const ambientC=ambient(run,frame);
  if(!Number.isInteger(frame)||frame< -1||!Number.isFinite(ambientC))
    throw new Error('温度帧或环境温度无效');
  if(cancelled()) throw new Error('已停止读取热场');
  const shared=cache?.id===id?cache:undefined;
  const cells=shared?.cells??await readExperimentPart<ThermalCell>(client,id,'cells',output.cellCount,
    cancelled,v=>progress(frame<0?v:v/2));
  if(cells.length!==output.cellCount||cells.some(c=>!Number.isInteger(c.layer)||c.layer<0||c.layer>=output.layers.length||
      !Number.isFinite(c.temperatureC)||!Number.isFinite(c.riseK)||!Number.isFinite(c.areaM2)||c.areaM2<=0||
      !Array.isArray(c.centerM)||c.centerM.length!==2||!c.centerM.every(Number.isFinite)))
    throw new Error('热场单元的位置、面积或温度无效');
  if(cancelled()) throw new Error('已停止读取热场');
  if(frame<0) return {id,cells,ambientC,frame,temperature:undefined};
  const temperature=(shared?.frame===frame?shared.temperature:undefined)??
    await readExperimentPart<number>(client,id,'temperatures',cells.length,cancelled,
      v=>progress(shared?v:(1+v)/2),frame);
  if(temperature.length!==cells.length||!temperature.every(Number.isFinite))
    throw new Error('瞬态温度与单元数量不符或存在无效读数');
  return {id,cells,ambientC,frame,temperature};
}

type Data=Awaited<ReturnType<typeof readBoardHeat>>;

export function boardHeatValues(source:Data,layer:number,quantity:Quantity) {
  const {cells,temperature,ambientC}=source;
  const data=new Float64Array(cells.length).fill(NaN);
  let peak=-1,min=Infinity,max=-Infinity;
  for(let i=0;i<cells.length;i++) {
    const c=cells[i];
    if(c.layer!==layer) continue;
    const value=quantity==='temperature'?(temperature?.[i]??c.temperatureC):
      temperature?temperature[i]-ambientC:c.riseK;
    data[i]=value;
    if(value>max) {max=value;peak=i;}
    if(value<min) min=value;
  }
  return {data,min,max,peak};
}

// 面积门限始终使用绝对温度。切换温升显示时不改变超温定义。
export function boardHotArea({cells,temperature}:Data,layer:number,limit:number) {
  let area=0;
  for(let i=0;i<cells.length;i++) {
    const c=cells[i];
    if(c.layer===layer&&(temperature?.[i]??c.temperatureC)>limit) area+=c.areaM2;
  }
  return area*1e6;
}

function useFieldData(lab:Lab,run:ThermalRun,frame:number) {
  const {client,w}=lab;
  const [source,store]=useState<Data>();
  const [error,report]=useState('');
  const [attempt,retry]=useState(0);
  const job=useRef({live:false,started:false});
  // 自身读取会反过来改变 w.busy。请求寿命由帧和组件限定，不随工作台的进度更新重置。
  useLayoutEffect(()=>{
    const task={live:true,started:false};
    job.current=task;
    report('');
    return ()=>{task.live=false;};
  },[run,frame,attempt]);
  const ready=source?.frame===frame&&source.id===run.runId?source:undefined;
  useEffect(()=>{
    const task=job.current;
    if(ready||task.started||w.busy) return;
    // 延后至当前提交完成，避免严格模式试挂载占用宿主的唯一请求。
    queueMicrotask(()=>{
      if(!task.live||task.started) return;
      task.started=true;
      let acquired=false;
      const stop=()=>!task.live||w.cancelled();
      void w.runTask('正在读取整板热场',async()=>{
        acquired=true;
        try {
          const cache=lab.heat?.id===run.runId&&lab.heat.frame===frame?lab.heat:source??lab.heat;
          const data=await readBoardHeat(client,run,frame,cache,stop,v=>{
            if(!stop()) w.setFraction(v);
          });
          if(!task.live) return;
          if(w.cancelled()) {report('已停止读取热场');return;}
          store(data);
          w.say('已读取整板热场 · '+data.cells.length+' 个单元');
        } catch(e) {
          if(!task.live) return;
          report(w.cancelled()?'已停止读取热场':e instanceof Error?e.message:'未能读取热场');
          throw e;
        }
      }).then(()=>{
        // 另一操作刚刚取得工作台锁时，等它释放再读，不与其争用客户端。
        if(!acquired&&task.live) task.started=false;
      });
    });
  },[w,client,run,frame,ready,source,lab.heat,attempt]);
  return {ready,error,retry:()=>retry(n=>n+1)};
}

function HeatPlane({board,run,show,data,layer,quantity,limit}:Pick<Props,'board'|'show'> & {
  run:ThermalRun;data:Data;layer:number;quantity:Quantity;limit:number;
}) {
  const [ix,select]=useState(-1);
  const unit=quantity==='temperature'?'℃':'K';
  const label=(quantity==='temperature'?'温度':'温升')+' · '+run.output.layers[layer];
  const values=useMemo(()=>boardHeatValues(data,layer,quantity),[data,layer,quantity]);
  const area=useMemo(()=>boardHotArea(data,layer,limit),[data,layer,limit]);
  const size=run.output.levels.at(-1)!.cellSizeM;
  const grid=useMemo(()=>thermalGrid(board,layer,size,data.cells,values),[board,layer,size,data,values]);
  const texture=useMemo(()=>values.peak<0?undefined:thermalTexture(grid),[grid,values]);
  const cell=Number.isFinite(values.data[ix])?data.cells[ix]:undefined;
  const sink=useRef(show);
  const live=useRef(false);
  useLayoutEffect(()=>{sink.current=show;},[show]);
  useLayoutEffect(()=>{
    live.current=true;
    return ()=>{live.current=false;};
  },[]);
  const overlay=useMemo<Heat3D|undefined>(()=>texture&&{
    texture,layer,label,selected:cell?.centerM,
    onPick:point=>{if(live.current) select(grid.pick(point));},
    // 整板拾取命中的是外表面。即使显示内层，也只读取当前选择的热网格。
    sample:(_,p)=>{
      const v=values.data[grid.pick(p)];
      return Number.isFinite(v)?fmt(v,2)+' '+unit:'';
    },
    scale:{min:fmt(values.min,2),max:fmt(values.max,2),unit},
  },[texture,layer,label,cell,grid,values,unit]);
  // 读数或纹理实质变化才发布。父组件传入新的回调不应触发重复写入。
  useEffect(()=>{sink.current(overlay);},[overlay]);
  useEffect(()=>()=>sink.current(undefined),[]);
  if(!texture) return <small>该层没有可用的温度单元。</small>;
  return <>
    <div className="pcb-stat"><span>本层峰值</span>
      <button data-testid="pcb-board-heat-peak" data-value={values.max} title="定位本层峰值" onClick={()=>select(values.peak)}>
        {fmt(values.max,2)} {unit}
      </button>
    </div>
    <div className="pcb-stat"><span>超温面积</span><b data-testid="pcb-board-heat-area" data-value={Number.isFinite(limit)?area:undefined}>
      {Number.isFinite(limit)?fmt(area,3)+' mm²':'—'}
    </b></div>
    <div className="pcb-stat"><span>环境温度</span><b>{fmt(data.ambientC,2)} ℃</b></div>
    <div className="pcb-stat"><span>选点读数</span><b data-testid="pcb-board-heat-point" data-value={cell?values.data[ix]:undefined}>
      {cell?fmt(values.data[ix],2)+' '+unit:'单击板面取值'}
    </b></div>
    {cell&&<small>单元中心 {mm(cell.centerM)}</small>}
  </>;
}

function HeatControls({lab,run,board,show,initialFrame}:Omit<Props,'open'> & {run:ThermalRun;initialFrame:number}) {
  const {layers,transient}=run.output;
  const frames=transient?.frames??[];
  const [frame,setFrame]=useState(initialFrame);
  const [layer,setLayer]=useState(0);
  const [quantity,setQuantity]=useState<Quantity>('temperature');
  const [limit,setLimit]=useState(String(run.experiment.settings.thresholdC));
  const {ready,error,retry}=useFieldData(lab,run,frame);
  return <>
    <label className="pcb-line"><span>温度场</span>
      <select data-testid="pcb-board-heat-frame" value={frame} disabled={lab.w.busy||!frames.length}
        onChange={e=>setFrame(Number(e.target.value))}>
        <option value={-1}>稳态</option>
        {frames.map((f,i)=><option key={i} value={i}>瞬态 · {fmt(f.timeS)} s</option>)}
      </select>
    </label>
    <label className="pcb-line"><span>板层</span>
      <select data-testid="pcb-board-heat-layer" value={layer} onChange={e=>setLayer(Number(e.target.value))}>
        {layers.map((l,i)=><option key={l} value={i}>{l}</option>)}
      </select>
    </label>
    <label className="pcb-line"><span>物理量</span>
      <select data-testid="pcb-board-heat-quantity" value={quantity} onChange={e=>setQuantity(e.target.value as Quantity)}>
        <option value="temperature">温度 (℃)</option><option value="rise">温升 (K)</option>
      </select>
    </label>
    <label className="pcb-line"><span>阈值 (℃)</span>
      <input type="number" step="any" data-testid="pcb-board-heat-threshold" value={limit} onChange={e=>setLimit(e.target.value)}/>
    </label>
    {transient&&!transient.finished&&<small>当前为检查点，仅显示已保存的帧。</small>}
    {!run.record.converged&&<small>未通过全部数值检查，仅供查看。</small>}
    {ready?<HeatPlane key={layer} board={board} run={run} show={show} data={ready} layer={layer}
      quantity={quantity} limit={limit.trim()?Number(limit):NaN}/>:
      error?<div role="alert"><small>{error}</small>
        <button disabled={lab.w.busy} data-testid="pcb-board-heat-retry" onClick={retry}>重新读取</button>
      </div>:<small role="status">正在读取板面热场…</small>}
  </>;
}

export function BoardHeat({lab,board,show,open}:Props) {
  const [choice,choose]=useState<Choice>();
  const {runs,head,current,frame}=boardHeatSource(lab,board,choice);
  const canRun=board.sha256===ekaPlacements.boardSha256&&lab.valid;
  return <section className="pcb-overlay-section" data-testid="pcb-board-heat">
    {current?<><label className="pcb-line"><span>热记录</span>
      <select data-testid="pcb-board-heat-record" value={current.runId} disabled={lab.w.busy}
        onChange={e=>choose({head,id:e.target.value})}>
        {runs.map(r=><option value={r.runId} key={r.runId}>{r.record.title} · {r.runId.slice(0,8)}</option>)}
      </select>
    </label>
      <HeatControls key={current.runId} run={current} lab={lab} board={board} show={show} initialFrame={frame}/>
    </>:<>
      <small>当前板尚无热记录。可运行热分析或重开同板记录。</small>
      {canRun&&<button className="pcb-primary" data-testid="pcb-board-heat-run" disabled={lab.w.busy}
        onClick={()=>void lab.quickRun('thermal')}>计算稳态热场</button>}
    </>}
    <button data-testid="pcb-board-heat-open" disabled={lab.w.busy} onClick={open}>打开热与电热</button>
  </section>;
}
