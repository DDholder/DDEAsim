import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { boardBounds } from './geometry.js';
import { ekaPlacements } from './ekaPlacements.js';
import type { Board, Point } from './model.js';
import type { BuckOutput, BuckSample, EmiOutput, ExperimentSnapshot } from './experiment.js';
import { readExperimentPart, type Lab } from './lab.js';
import { createNearFieldSource, type NearFieldInput, type NearFieldSource } from './nearFieldSources.js';
import {
  fieldName,fieldUnit,hotspots,maxHeight,samplePlane,type FieldGrid,type NearOverlay,type Quantity,type CloudMode,
} from './nearField.js';

type Props={board:Board;lab:Lab;show:(field:NearOverlay|undefined)=>void};
type SourceRecord=Props & {run:ExperimentSnapshot};
const cache=new WeakMap<ExperimentSnapshot,NearFieldSource>();
export function hz(f:number) {return f>=1e6?+(f/1e6).toFixed(4)+' MHz':+(f/1000).toFixed(3)+' kHz';}
export const sig=(v:number)=>Number.isFinite(v)?String(+v.toPrecision(4)):'—';

export function sourceRecords(records:ExperimentSnapshot[],board:Board) {
  if(board.sha256!==ekaPlacements.boardSha256) return [];
  return records.filter(r=>r.board.sha256===board.sha256&&r.record.boardSha256===board.sha256&&r.study.boardSha256===board.sha256&&
    (r.experiment.kind==='emi'||r.experiment.kind==='buck'));
}

async function loadSource(lab:Lab,run:ExperimentSnapshot,stopped:()=>boolean) {
  const {client,w}=lab;
  const buck=async(r:ExperimentSnapshot)=>{
    const {sampleCount,periodTicks,tickS}=r.output as BuckOutput;
    const samples=await readExperimentPart<BuckSample>(client,r.runId,'buckSamples',sampleCount,
      stopped,w.setFraction,undefined,{start:Math.max(0,sampleCount-4*periodTicks)});
    return {samples,periodTicks,tickS};
  };
  const experiment=run.experiment;
  let input:NearFieldInput;
  if(experiment.kind==='emi') {
    const s=experiment.settings;
    if(s.excitation.type==='measured') throw Error('双线测量电压不能确定板内各相电流，请改用 EKA 双相激励。');
    let buckSamples:BuckSample[]|undefined;
    if(s.excitation.type==='currents') {
      const parent=sourceRecords(lab.records,run.board).find(r=>r.experiment.kind==='buck'&&
        s.source.includes(r.runId)&&s.source.includes(r.record.inputDigest));
      if(!parent) throw Error('两线总电流不能还原各相，请先重开本记录引用的双相联算归档。');
      buckSamples=(await buck(parent)).samples;
    }
    const source=await readExperimentPart<Point>(client,run.runId,'source',(run.output as EmiOutput).sourceCount,
      stopped,w.setFraction);
    input={kind:'emi',settings:s,source,buckSamples};
  } else if(experiment.kind==='buck') input={kind:'buck',...await buck(run)};
  else throw Error('记录没有匹配的场源。');
  if(stopped()) throw Error('已停止读取激励');
  const result=createNearFieldSource(run.board,input);
  cache.set(run,result);
  return result;
}

function Source({board,lab,run,show}:SourceRecord) {
  const [source,store]=useState(()=>cache.get(run));
  const [error,warn]=useState('');
  const waiting=useRef(false),live=useRef(false);
  const {w}=lab;
  useLayoutEffect(()=>{live.current=true;return ()=>{live.current=false;};},[]);
  useEffect(()=>{
    if(source||error||waiting.current||w.busy) return;
    queueMicrotask(()=>{
      if(!live.current||waiting.current) return;
      waiting.current=true;
      void w.runTask('读取并核验同步场源',async()=>{
        try {
          const source=await loadSource(lab,run,()=>w.cancelled()||!live.current);
          if(live.current) {store(source);w.say('激励校验通过 · 板上近场为准静态估算');}
        } catch(e) {
          if(live.current) warn(e instanceof Error?e.message:'未能读取场源，请重开归档。');
        }
      }).finally(()=>{waiting.current=false;});
    });
  },[source,error,lab,w,run]);
  if(error) return <div role="alert"><p>{error}</p><button onClick={()=>warn('')}>重新核验</button></div>;
  if(!source) return <p role="status">正在读取同步激励…</p>;
  return <FieldControls source={source} board={board} show={show} lab={lab} run={run}/>;
}

function HeightProfile({grid,point,unit,z}:{grid:FieldGrid;point:Point;unit:string;z:number}) {
  // 锁定同一 XY，展示随高度的变化，不能把不同层各自最高点接成同一点的衰减曲线。
  const values=Array.from({length:grid.nz},(_,i)=>samplePlane(grid,i+1,point));
  const max=Math.max(...values);
  if(!(max>0)) return null;
  const x=(i:number)=>4+204*i/(values.length-1),y=(v:number)=>54-49*v/max;
  const path=values.map((v,i)=>x(i)+','+y(v)).join(' ');
  return <div className="pcb-nf-profile" data-testid="pcb-nf-profile">
    <div>同一点的高度扫描 <b>{sig(values[z-1])} {unit}</b></div>
    <svg viewBox="0 0 212 58" role="img" aria-label="距顶铜一至二十毫米的场强变化">
      <path d="M4 5 H208 M4 29 H208 M4 54 H208" stroke="#c8d9e5" strokeDasharray="3 3"/>
      <polygon points={'4,54 '+path+' 208,54'} fill="#1879bd23"/>
      <polyline points={path} fill="none" stroke="#1369a4" strokeWidth="1.7"/>
      <path d={'M'+x(z-1)+' 4 V54'} stroke="#a55416" strokeDasharray="3 2"/>
      <circle cx={x(z-1)} cy={y(values[z-1])} r="3.6" fill="#ea771d" stroke="white"/>
    </svg>
    <div><span>1 mm</span><span>20 mm</span></div>
  </div>;
}
function nearest(board:Board,p:Point) {
  let ref='',min=Infinity;
  for(const {layer,pad} of board.copper) if(layer===0&&pad) {
    const d=(pad.center[0]-p[0])**2+(pad.center[1]-p[1])**2;
    if(d<min) {min=d;ref=pad.reference;}
  }
  return ref;
}
function FieldControls({board,lab,run,source,show}:SourceRecord&{source:NearFieldSource}) {
  const [quantity,measure]=useState<Quantity>('H');
  const [heightMm,move]=useState(3);
  const [frequency,tune]=useState(source.fundamentalHz);
  const [mode,render]=useState<CloudMode>('cloud');
  const [opacity,fade]=useState(0.87);
  const [result,save]=useState<{key:string;grid:FieldGrid}>();
  const [error,warn]=useState('');
  const [selected,pick]=useState<Point>();
  const key=frequency+'/'+quantity;
  const grid=result?.key===key?result.grid:undefined;
  const harmonics=Math.floor(source.maxHz/source.fundamentalHz+1e-8);
  useEffect(()=>{
    warn('');pick(undefined);
    let worker:Worker|undefined;
    try {
      const spectrum=source.spectrum(frequency);
      worker=new Worker(new URL('./nearFieldWorker.js',import.meta.url),{type:'module'});
      worker.onmessage=({data})=>{
        if(data.error) warn(data.error);
        else save({key,grid:data.grid});
        worker?.terminate();
      };
      worker.onerror=()=>{warn('近场计算线程启动失败，请核对工作台安装文件。');worker?.terminate();};
      worker.postMessage({quantity,spectrum,box:boardBounds(board)});
    } catch(e) {warn(e instanceof Error&&/[\u4e00-\u9fff]/.test(e.message)?e.message:'近场计算失败，请检查激励。');}
    return ()=>{if(worker) {worker.onmessage=null;worker.onerror=null;worker.terminate();}};
  },[source,board,quantity,frequency,key]);
  const peaks=useMemo(()=>grid?hotspots(grid,heightMm):[],[grid,heightMm]);
  const overlay=useMemo(()=>grid&&({grid,quantity,heightMm,frequency,mode,opacity,peaks,selected,pick}),
    [grid,quantity,heightMm,frequency,mode,opacity,peaks,selected]);
  useLayoutEffect(()=>{show(overlay);},[overlay,show]);
  useLayoutEffect(()=>()=>show(undefined),[show]);
  const unit=fieldUnit(quantity);
  const read=grid&&selected?samplePlane(grid,heightMm,selected):NaN;
  const emi=run.experiment.kind==='emi'?run.output as EmiOutput:undefined;
  const receiver=emi?.maxima.find(r=>r.channel==='plus')??emi?.maxima.find(r=>r.channel==='differential');
  return <>
    <label className="pcb-line"><span>场量 · 有效值</span>
      <select data-testid="pcb-nf-quantity" value={quantity} onChange={e=>measure(e.target.value as Quantity)}>
        <option value="H">磁场 H (A/m)</option><option value="E">电场 E (V/m)</option>
      </select>
    </label>
    <label className="pcb-line"><span>开关谐波</span>
      <select data-testid="pcb-nf-frequency" value={frequency} onChange={e=>tune(+e.target.value)}>
        {Array.from({length:harmonics},(_,i)=>{const f=(i+1)*source.fundamentalHz;
          return <option key={i} value={f}>{hz(f)} · {i+1} 次</option>;})}
      </select>
    </label>
    <label className="pcb-line"><span>显示方式</span>
      <select data-testid="pcb-nf-mode" value={mode} onChange={e=>render(e.target.value as CloudMode)}>
        <option value="cloud">体云与切面</option><option value="slice">水平切面</option><option value="volume">三维体云</option>
      </select>
    </label>
    <label className="pcb-slider"><span>距顶铜高度 <b>{heightMm} mm</b></span>
      <input type="range" data-testid="pcb-nf-height" min={1} max={maxHeight} step={1} value={heightMm}
        onChange={e=>move(+e.target.value)}/>
    </label>
    <label className="pcb-slider"><span>云图不透明度 <b>{Math.round(opacity*100)}%</b></span>
      <input type="range" data-testid="pcb-nf-opacity" min={5} max={100} step={1} value={Math.round(opacity*100)}
        onChange={e=>fade(+e.target.value/100)}/>
    </label>
    {error?<div role="alert">{error}</div>:!grid?<p role="status">正在计算 {hz(frequency)} 的{fieldName(quantity)}…</p>:<>
      <div className="pcb-nf-metrics">
        <span>切面峰值<b data-testid="pcb-nf-peak" data-value={peaks[0]?.value??0}>{sig(peaks[0]?.value??0)} {unit}</b></span>
        <span>选点读数<b data-testid="pcb-nf-point" data-value={Number.isFinite(read)?read:undefined}>
          {Number.isFinite(read)?sig(read)+' '+unit:'单击取值'}</b></span>
      </div>
      {selected&&<small>板坐标 {selected.map(x=>(x*1000).toFixed(2)).join(' × ')} mm　
        <button disabled={lab.w.busy} onClick={()=>lab.c.locate(nearest(board,selected))}>查看邻近焊盘</button></small>}
      {selected&&<HeightProfile grid={grid} point={selected} unit={unit} z={heightMm}/>}
      <strong>近场热点 · {heightMm} mm</strong>
      <div className="pcb-nf-peaks">
        {peaks.map(({point,value},i)=><button key={i} data-testid={'pcb-nf-hot-'+i}
          aria-pressed={point===selected} onClick={()=>pick(point)}>
          <b>{i+1}</b><span>{nearest(board,point)} 附近</span><span>{sig(value)} {unit}</span></button>)}
        {!peaks.length&&<small>当前谐波无非零热点。</small>}
      </div>
      <small>按当前高度的局部峰值排序。位号取最近的顶层焊盘，不能单凭距离判定干扰来源。</small>
    </>}
    {receiver&&<div className="pcb-nf-receiver">
      <b>传导 EMI · {receiver.channel==='plus'?'正线':'差模'}全频带峰值</b>
      <div>{hz(receiver.frequencyHz)}　{receiver.dbuv===null||receiver.belowFloor?'低于底噪':sig(receiver.dbuv)+' dBµV'}</div>
      <small>接收机端读数单列，不用于空间着色。外置滤波仅计入传导网络。</small>
    </div>}
    <details><summary>场源与计算条件</summary>
      <small>{source.description}</small>
      {source.warnings.map((s,i)=><small key={i}>{s}</small>)}
      {grid&&<small>{grid.nx} × {grid.ny} × {grid.nz} 个采样点，顶铜上方 1–20 mm。色标按全体峰值向下覆盖 54 dB，读数为线性有效值。</small>}
      <small>闭合线段电流与开关铜面等效电荷分开计算。忽略外壳和元件屏蔽、传播延迟及多次反射，切面可穿过模型。</small>
    </details>
  </>;
}

export function BoardNearField({lab,board,show}:Props) {
  const runs=sourceRecords(lab.records,board);
  const latest=runs.find(r=>r.runId===lab.emiRun)??runs[0];
  const [selection,choose]=useState<{head:string;id:string}>();
  const run=(selection?.head===latest?.runId&&runs.find(r=>r.runId===selection?.id))||latest;
  const eka=board.sha256===ekaPlacements.boardSha256;
  return <section className="pcb-overlay-section" data-testid="pcb-board-emi">
    {run?<><label className="pcb-line"><span>场源记录</span>
      <select data-testid="pcb-nf-run" value={run.runId} disabled={lab.w.busy}
        onChange={e=>choose({head:latest.runId,id:e.target.value})}>
        {runs.map(r=><option key={r.runId} value={r.runId}>
          {r.experiment.kind==='emi'?r.experiment.settings.filter?'外置滤波':'无外置滤波':'双相联算'} · {r.runId.slice(0,8)}
        </option>)}
      </select></label>
      {!run.record.converged&&<small>该记录未通过全部数值检查。</small>}
      <Source key={run.runId} board={board} lab={lab} run={run} show={show}/>
    </>:eka?<><p>从 EKA 双相激励计算传导频谱和板上空间近场。</p>
      <button className="pcb-primary" data-testid="pcb-nf-start" disabled={!lab.valid||lab.w.busy}
        onClick={()=>void lab.quickRun('emi')}>计算 EKA 近场</button></>:
      <p>当前版图未配置开关回路与电荷源。请打开 EKA 样板。</p>}
    <button disabled={lab.w.busy} data-testid="pcb-nf-open" onClick={()=>lab.c.navigate('emi')}>打开传导 EMI</button>
    <small>准静态近场预估 · 未经实测校准，不用于远场或法规判定。</small>
  </section>;
}
