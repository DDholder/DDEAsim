import { useEffect, useMemo, useRef, useState } from 'react';
import type { Board, Point } from './model.js';
import { fmt, mm } from './model.js';
import { colors, colorStops } from './fields.js';
import { Info } from './Results.js';
import { Scalar } from './Setup.js';
import { Plot } from './Plot.js';
import { boardBounds, projection } from './geometry.js';
import { Board3D } from './Board3D.js';
import { thermalGrid, thermalTexture } from './thermal3d.js';
import type { HeatHistory, ThermalCell, ThermalOutput, ThermalSettings } from './experiment.js';
import type { Lab } from './lab.js';

export const measures={
  temperatureC:['温度','℃'], riseK:['温升','K'], gradientKpm:['温度梯度','K/mm'],
  fluxWpm2:['面内热流密度','W/mm²'], throughW:['向下热流','mW'], sourceW:['单元发热','mW'],
};
type Measure=keyof typeof measures;
function heatField(cells:ThermalCell[],layer:number|undefined,measure:Measure,frame?:number[]) {
  let min=Infinity,max=-Infinity,peak=-1;
  const data=new Float64Array(cells.length).fill(NaN);
  for (let i=0;i<cells.length;i++) {
    const c=cells[i];
    if ((layer!==undefined&&c.layer!==layer) || !(c.areaM2>0)) continue;
    const value=measure==='temperatureC'?(frame?frame[i]:c.temperatureC):measure==='riseK'?c.riseK:
      measure==='gradientKpm'?Math.hypot(...c.gradientKpm)*1e-3:measure==='fluxWpm2'?Math.hypot(...c.fluxWpm2)*1e-6:c[measure]*1000;
    if (!Number.isFinite(value)) continue;
    if (value>max) {peak=i;max=value;}
    if (value<min) min=value;
    data[i]=value;
  }
  return {min,max,peak,data};
}

// 调整阈值只重算面积，避免每次键入数字都重新上传三维纹理。
function hotArea(cells:ThermalCell[],layer:number,threshold:number,frame?:number[]) {
  let area=0;
  cells.forEach((c,i)=>{
    if (c.layer===layer && c.areaM2>0 && (frame?frame[i]:c.temperatureC)>threshold) area+=c.areaM2;
  });
  return area*1e6;
}
export function heatValues(cells:ThermalCell[],layer:number,measure:Measure,threshold:number,frame?:number[]) {
  return {...heatField(cells,layer,measure,frame),area:hotArea(cells,layer,threshold,frame)};
}

// 与热求解器一致，在相邻已提交温度之间用线性插值确定阈值交点。
export function overThreshold(samples:Point[],limit:number) {
  const ranges:Point[]=[];
  let peak=-1;
  for (let i=0;i<samples.length;i++) {
    const [time,v]=samples[i];
    if (peak<0||v>samples[peak][1]) peak=i;
    if (!i) continue;
    const [prev,u]=samples[i-1];
    if (!(time>prev)||!(v>limit||u>limit)) continue;
    const crossing=()=>prev+(time-prev)*(limit-u)/(v-u);
    const a=u>limit?prev:crossing(),b=v>limit?time:crossing();
    const old=ranges.at(-1);
    if (old&&old[1]===a&&u>limit) old[1]=b;
    else ranges.push([a,b]);
  }
  return {ranges,peak,duration:ranges.reduce((acc,[a,b])=>acc+b-a,0)};
}

function HeatCanvas({board,layer,grid,cells,values,choose,selected,devices,showCopper}:{
  board:Board;layer:number;grid:Point;cells:ThermalCell[];values:ReturnType<typeof heatField>;
  choose(point:Point):void;selected:number;devices:ThermalOutput['levels'][number]['devices'];showCopper:boolean;
}) {
  const ref=useRef<HTMLCanvasElement>(null);
  useEffect(()=>{
    const canvas=ref.current!;
    function draw() {
      const ctx=canvas.getContext('2d');
      if (!ctx || !canvas.clientWidth || !canvas.clientHeight) return;
      const d=Math.min(2,devicePixelRatio);
      const width=canvas.clientWidth,height=canvas.clientHeight;
      canvas.width=Math.round(width*d);canvas.height=Math.round(height*d);ctx.setTransform(d,0,0,d,0,0);
      const e=boardBounds(board),t=projection(e,width,height,{zoom:1,center:e.center});
      ctx.fillStyle='#112637';ctx.fillRect(0,0,width,height);
      const [dx,dy]=grid.map(a=>a*t.scale);
      ctx.save();ctx.beginPath();
      board.outline.forEach(line=>{
        if (!line.length) return;
        ctx.moveTo(...t.fromBoard(line[0]));line.forEach(p=>ctx.lineTo(...t.fromBoard(p)));ctx.closePath();
      });
      if (board.outline.length) ctx.clip('evenodd');
      cells.forEach((cell,i)=>{
        if (cell.layer!==layer||!Number.isFinite(values.data[i])) return;
        const v=values.max===values.min?0.5:(values.data[i]-values.min)/(values.max-values.min);
        ctx.fillStyle=colors[Math.round(v*240)];
        const [x,y]=t.fromBoard(cell.centerM);
        ctx.fillRect(x-dx/2,y-dy/2,dx+0.65,dy+0.65);
      });
      if (showCopper) {
        ctx.strokeStyle='#05162266';ctx.lineWidth=0.75;
        for (const c of board.copper) if (c.layer===layer && c.polygon.length) {
          ctx.beginPath();ctx.moveTo(...t.fromBoard(c.polygon[0]));
          c.polygon.forEach(p=>ctx.lineTo(...t.fromBoard(p)));ctx.closePath();ctx.stroke();
        }
      }
      for (const h of board.holes) if (h.layers[0]<=layer&&h.layers[1]>=layer) {
        ctx.fillStyle='#102334';ctx.beginPath();ctx.arc(...t.fromBoard(h.center),h.diameterM*t.scale/2,0,2*Math.PI);ctx.fill();
      }
      ctx.restore();
      ctx.lineWidth=3;ctx.font='600 12px Consolas';ctx.textAlign='center';
      for (const device of devices) {
        if (device.layer!==layer) continue;
        const [x,y]=t.fromBoard(device.centerM);
        ctx.fillStyle='#fff';ctx.strokeStyle='#162834';
        ctx.strokeText(device.reference,x,y-6);ctx.fillText(device.reference,x,y-6);
      }
      const mark=cells[selected];
      if (mark?.layer===layer) {
        const [x,y]=t.fromBoard(mark.centerM);
        ctx.beginPath();ctx.arc(x,y,9,0,Math.PI*2);
        ctx.strokeStyle='#061427';ctx.lineWidth=4;ctx.stroke();
        ctx.strokeStyle='white';ctx.lineWidth=2;ctx.stroke();
      }
    }
    const ro=new ResizeObserver(draw);ro.observe(canvas);draw();
    return ()=>ro.disconnect();
  },[board,layer,grid,cells,values,selected,devices,showCopper]);
  return <canvas ref={ref} className="pcb-heat-map" aria-label="热分析场量" data-testid="pcb-heat-map" data-layer={layer}
    onClick={e=>{
      const extent=boardBounds(board),r=e.currentTarget.getBoundingClientRect();
      const t=projection(extent,r.width,r.height,{zoom:1,center:extent.center});
      choose(t.toBoard([e.clientX-r.left,e.clientY-r.top]));
    }}/>;
}

function TimeCurves({history,other,reference,threshold,initial,frameTime}:{
  history:HeatHistory[];other?:HeatHistory[];reference:string;threshold:number;initial?:number;frameTime?:number;
}) {
  const [ix,move]=useState(0);
  const [[start,end],setRange]=useState<Point>([0,history.length-1]);
  useEffect(()=>{
    if (frameTime===undefined) return;
    const at=history.findIndex(v=>v.timeS===frameTime);
    if (at>=0) {move(at);setRange([0,history.length-1]);}
  },[frameTime,history]);
  const sample=history[ix]??history[0];
  if (!sample) return null;
  const {ranges,duration,peak}=overThreshold(history.map(v=>[v.timeS,v.maxC]),threshold);
  const visible=history.slice(start,end+1);
  const data=(fn:(h:HeatHistory)=>number,list=visible):Point[]=>list.map(h=>[h.timeS,fn(h)]);
  const at=(i:number)=>move(start+i);
  const otherRows=other?.filter(v=>v.timeS>=visible[0].timeS&&v.timeS<=visible.at(-1)!.timeS);
  const first=history[0];
  const leading=initial===undefined||first.timeS===0?[]:overThreshold([[0,initial],[first.timeS,first.maxC]],threshold).ranges;
  if (leading.length&&ranges.length&&leading[0][1]===ranges[0][0]&&first.maxC>threshold) ranges[0][0]=leading[0][0];
  else ranges.unshift(...leading);
  const total=duration+leading.reduce((a,[x,y])=>a+y-x,0);
  return <>
    <div className="pcb-plot-title"><strong>已提交热循环 · {history.length} 步</strong><span>拒步不计入曲线</span></div>
    <div className="pcb-plot-controls">
      <button onClick={()=>{move(peak);setRange([Math.max(0,peak-10),Math.min(history.length-1,peak+10)]);}}
        data-testid="pcb-thermal-zoom-peak">放大峰值</button>
      <button onClick={()=>setRange([0,history.length-1])} data-testid="pcb-thermal-zoom-all">全部时刻</button>
      <span>第 {start+1} ～ {end+1} 步</span>
    </div>
    {Number.isFinite(threshold)&&<details className="pcb-values">
      <summary data-testid="pcb-thermal-ranges">超过 {fmt(threshold)} ℃ · {ranges.length} 段 · {fmt(total)} s</summary>
      {ranges.map(([a,b],i)=><button key={i} onClick={()=>{
        const lo=Math.max(0,history.findIndex(v=>v.timeS>=a)-1);
        const hi=history.findIndex(v=>v.timeS>=b);
        setRange([lo,hi===-1?history.length-1:hi]);move(lo);
      }}>{fmt(a)} ～ {fmt(b)} s</button>)}
      <small>按当前归档的已提交区间线性插值。恢复后的记录仅显示本次续算区间。</small>
    </details>}
    <Plot test="thermal-time" title="热循环" unit="℃" xLabel="s" onIndex={at} activeIndex={ix-start}
      data={[{name:'最高温',values:data(h=>h.maxC)},{name:'最低温',values:data(h=>h.minC)},
        ...(otherRows?[{name:'A 版最高温',values:data(h=>h.maxC,otherRows)}]:[]),
        ...(Number.isFinite(threshold)?[{name:'超温阈值',values:data(()=>threshold),color:'#ff8a83'}]:[])]}/>
    <Plot test="device-time" title={reference+' 温度'} unit="℃" xLabel="s" onIndex={at} activeIndex={ix-start}
      data={['board','case','junction'].map((k,i)=>({name:['板面','外壳','结温'][i],values:data(h=>h.deviceC[reference+'.'+k])}))
        .filter(item=>item.values.some(p=>Number.isFinite(p[1])))}/>
    <Plot test="power-time" title="热源功率" unit="W" xLabel="s" onIndex={at} activeIndex={ix-start}
      data={[{name:'合计',values:data(h=>h.sourceW)},{name:reference,values:data(h=>h.deviceW[reference])}]}/>
    <Plot test="load-time" title="负载电流" unit="A" xLabel="s" onIndex={at} activeIndex={ix-start}
      data={[{name:'负载',values:data(h=>h.loadA)}]}/>
    {history.some(v=>v.electrical?.phaseCurrentA)&&<>
      <Plot test="thermal-current" title="双相分流" unit="A" xLabel="s" onIndex={at} activeIndex={ix-start}
        data={[0,1].map(i=>({name:i?'第二相':'第一相',values:data(v=>v.electrical?.phaseCurrentA?.[i]??NaN)}))}/>
      <Plot test="thermal-resistance" title="热态通路电阻" unit="mΩ" xLabel="s" onIndex={at} activeIndex={ix-start}
        data={[0,1].map(i=>({name:i?'第二相':'第一相',values:data(v=>(v.electrical?.phaseResistanceOhm?.[i]??NaN)*1e3)}))}/>
    </>}
    <div className="pcb-values">
      <Info name="已提交峰值" test="pcb-thermal-time-peak">{fmt(history[peak].maxC)} ℃ · {fmt(history[peak].timeS)} s</Info>
      <Info name="选中时刻">{fmt(sample.timeS)} s</Info>
      {sample.electrical&&<>
        <Info name="累计开关周期">{sample.electrical.cycles}</Info>
        {sample.electrical.phaseRmsA&&<Info name="双相有效值">{sample.electrical.phaseRmsA.map(v=>fmt(v)).join(' / ')} A</Info>}
        {Object.entries(sample.electrical.voltageDropV).map(([k,v])=><Info name={k+' 压降'} key={k}>{fmt(v*1e3)} mV</Info>)}
      </>}
      <Info name="窗口输入">{fmt(sample.energyJ)} J</Info>
      <Info name="储热变化">{fmt(sample.storedJ)} J</Info>
      <Info name="向外散热">{fmt(sample.outJ)} J</Info>
      <Info name="收支残差">{fmt(sample.residualJ)} J</Info>
      <Info name="迭代 / 拒步">{sample.iterations} / {sample.rejected}</Info>
    </div>
  </>;
}

// 工作台切页会卸载热视图。按工作台持有的运行对象保存轻量选择，记录释放时可一并回收。
const displayByRun=new WeakMap<NonNullable<Lab['selected']>,{
  spatial:boolean;expanded:boolean;layer:number;ix:number;reference:string;threshold:number;quantity:Measure;wire:boolean;
}>();

export function ThermalView({lab,other}:{lab:Lab;other?:ThermalOutput}) {
  const {selected,heat,w,c}=lab;
  const out=selected!.output as ThermalOutput,settings=selected!.experiment.settings as ThermalSettings;
  const level=out.levels.at(-1)!, transient=out.transient;
  const previous=displayByRun.get(selected!);
  const [layer,setLayer]=useState(previous?.layer??0),[ix,select]=useState(previous?.ix??-1);
  const [reference,choose]=useState(previous?.reference??level.devices[0]?.reference??'');
  const [threshold,setThreshold]=useState(previous?.threshold??settings.thresholdC);
  const [quantity,measure]=useState<Measure>(previous?.quantity??'temperatureC');
  const [wire,showCopper]=useState(previous?.wire??true);
  const [spatial,setSpatial]=useState(previous?.spatial??false);
  const [expanded,setExpanded]=useState(previous?.expanded??false);
  useEffect(()=>{
    if (selected) displayByRun.set(selected,{spatial,expanded,layer,ix,reference,threshold,quantity,wire});
  },[selected,spatial,expanded,layer,ix,reference,threshold,quantity,wire]);
  const stacked=spatial&&expanded;
  const [frame,setFrame]=useState(heat?.frame??0);
  const view=heat?.temperature?'temperatureC':quantity;
  const board=selected!.board;
  const values=useMemo(()=>heat&&heatField(heat.cells,layer,view,heat.temperature),[heat,layer,view]);
  const area=useMemo(()=>heat&&hotArea(heat.cells,layer,threshold,heat.temperature),[heat,layer,threshold]);
  // 展开时所有切片共享场量数组和色域，切换当前层或选点不会重建整叠纹理。
  const slices=useMemo(()=>{
    if (!stacked||!heat) return;
    const range=heatField(heat.cells,undefined,view,heat.temperature);
    const grids=out.layers.map((_,i)=>thermalGrid(board,i,level.cellSizeM,heat.cells,range));
    return {range,grids,textures:grids.map(g=>thermalTexture(g,960))};
  },[stacked,heat,view,board,level.cellSizeM,out.layers]);
  const legend=slices?.range??values;
  const grid=useMemo(()=>slices?slices.grids[layer]:heat&&values&&thermalGrid(board,layer,level.cellSizeM,heat.cells,values),
    [slices,board,layer,level.cellSizeM,heat,values]);
  const texture=useMemo(()=>slices?slices.textures[layer]:spatial&&grid&&values&&values.peak>=0?thermalTexture(grid):undefined,
    [slices,layer,spatial,grid,values]);
  const cell=values&&Number.isFinite(values.data[ix])?heat?.cells[ix]:undefined;
  const pick=(point:Point)=>inspect(grid?.pick(point)??-1);
  function sample(i:number,point:Point) {
    const source=slices?slices.grids[i]:i===layer?grid:undefined;
    if (!source) return '';
    const index=source.pick(point);
    if (index<0) return '';
    const v=source.field.data[index];
    return Number.isFinite(v)?fmt(v)+' '+measures[view][1]:'';
  }
  const stack=slices&&{textures:slices.textures,names:out.layers,pick(i:number,point:Point) {
    if (!slices.grids[i]) return;
    setLayer(i);inspect(slices.grids[i].pick(point));
  }};
  function inspect(i:number) {
    select(i);
    const cell=heat?.cells[i];
    if (!cell) return;
    const near=level.devices.filter(d=>d.layer===cell.layer).map(d=>({
      d,distance:Math.hypot(d.centerM[0]-cell.centerM[0],d.centerM[1]-cell.centerM[1]),
    })).sort((a,b)=>a.distance-b.distance)[0];
    if (near) choose(near.d.reference);
  }
  const selectedDevice=level.devices.find(d=>d.reference===reference);
  return <div data-testid="pcb-thermal-output">
    <div className="pcb-plot-title"><b>{heat?.frame===undefined?'稳态热场':'瞬态热场 · '+fmt(transient!.frames[heat.frame].timeS)+' s'}</b>
      <button disabled={w.busy} data-testid="pcb-heat-read" onClick={()=>void lab.readHeat()}>读取稳态场</button></div>
    <div className="pcb-plot-controls">
      <button data-testid="pcb-heat-2d" aria-pressed={!spatial} onClick={()=>setSpatial(false)}>二维热场</button>
      <button data-testid="pcb-heat-3d" aria-pressed={spatial} disabled={w.busy&&!heat}
        onClick={()=>{setSpatial(true);if (!heat) void lab.readHeat();}}>三维热云图</button>
      {spatial&&<button data-testid="pcb-heat-stack" aria-pressed={expanded}
        onClick={()=>setExpanded(!expanded)}>分层展开</button>}
      <select data-testid="pcb-heat-layer" aria-label="热场图层" value={layer} onChange={e=>{setLayer(+e.target.value);select(-1);}}>
        {out.layers.map((l,i)=><option key={l} value={i}>{l}</option>)}
      </select>
      <select data-testid="pcb-heat-quantity" aria-label="热场物理量" value={view} disabled={!!heat?.temperature} onChange={e=>measure(e.target.value as Measure)}>
        {(Object.keys(measures) as Measure[]).map(k=><option key={k} value={k}>{measures[k][0]}</option>)}
      </select>
      {!spatial&&<label className="pcb-check"><input type="checkbox" data-testid="pcb-heat-copper" checked={wire} onChange={e=>showCopper(e.target.checked)}/>铜轮廓</label>}
      {values && values.peak>=0 && <button data-testid="pcb-heat-peak" onClick={()=>inspect(values.peak)}>定位峰值</button>}
    </div>
    {transient && transient.frames.length>0 && <div className="pcb-plot-controls">
      <label>瞬态帧 <select value={frame} data-testid="pcb-heat-frame" onChange={e=>setFrame(+e.target.value)}>
        {transient.frames.map((f,i)=><option key={i} value={i}>{fmt(f.timeS)} s</option>)}
      </select></label>
      <button data-testid="pcb-heat-frame-read" disabled={w.busy} onClick={()=>void lab.readHeat(frame)}>切换时刻</button>
    </div>}
    {values && legend && heat && values.peak>=0?<>{texture?<div className="pcb-heat-stage" data-testid="pcb-heat-stage"
        data-layer={layer} data-slices={slices?.textures.length??1}>
        <Board3D board={board} thermal={{
          layer,texture,stack,onPick:pick,sample,selected:cell?.centerM,label:measures[view][0]+' · '+out.layers[layer],
          scale:{min:fmt(legend.min),max:fmt(legend.max),unit:measures[view][1]},
        }}/>
      </div>:<HeatCanvas board={board} cells={heat.cells} values={values}
        layer={layer} grid={level.cellSizeM} choose={pick} selected={cell?ix:-1} devices={level.devices} showCopper={wire}/>}

      <div className="pcb-legend"><span>{measures[view].join(' · ')}{stacked?' · 全层同色标':''}</span>
        <span data-testid="pcb-heat-min">{fmt(legend.min)}</span>
        <div style={{background:'linear-gradient(to right,'+colorStops.join(',')+')'}}/>
        <span data-testid="pcb-heat-max">{fmt(legend.max)}</span></div>
      <div className="pcb-values">
        {texture&&<small>相邻完整单元间按场量插值。选点读数与超温面积均取原始热单元。</small>}
        <Scalar label="温度阈值 ℃" test="heat-limit" value={threshold} onChange={setThreshold}/>
        <Info name={stacked?'当前层超温面积':'超温面积'} test="pcb-hot-area">{Number.isFinite(threshold)&&area!==undefined?fmt(area)+' mm²':'—'}</Info>
        {cell?.layer===layer && <>
          <Info name="命中图层">{out.layers[layer]}</Info>
          {selectedDevice?.layer===layer&&<Info name="最近热源">{selectedDevice.reference} · {fmt(Math.hypot(
            selectedDevice.centerM[0]-cell.centerM[0],selectedDevice.centerM[1]-cell.centerM[1])*1e3,3)} mm</Info>}
          <Info name="热单元中心">{mm(cell.centerM)}</Info>
          <Info name={measures[view][0]} test="pcb-heat-value">{fmt(values.data[ix],7)} {measures[view][1]}</Info>
          <Info name="铜面积">{fmt(cell.copperAreaM2*1e6)} mm²</Info>
          <Info name="单元面积">{fmt(cell.areaM2*1e6)} mm²</Info>
        </>}
      </div>
    </>:<p className="pcb-hint">{out.cellCount} 个热单元。按需读取稳态热场或已归档的瞬态帧。</p>}
    <div className="pcb-plot-title"><strong>器件测点 · 稳态</strong><span>单位 ℃</span></div>
    <div className="pcb-table-wrap"><table><thead><tr><th>位号</th><th>板面</th><th>外壳</th><th>结温</th><th>损耗 W</th></tr></thead>
      <tbody>{level.devices.map(d=><tr key={d.reference}><td><button data-testid="pcb-heat-device" data-ref={d.reference}
        aria-pressed={d.reference===reference} onClick={()=>{
          choose(d.reference);setLayer(d.layer);
          const i=heat?.cells.findIndex(cell=>cell.layer===d.layer&&cell.centerM.every((v,j)=>Math.abs(v-d.centerM[j])<=level.cellSizeM[j]/2));
          select(i??-1);
        }}>{d.reference}</button></td><td>{fmt(d.boardC,3)}</td><td>{d.caseC===null?'—':fmt(d.caseC,3)}</td>
        <td>{d.junctionC===null?'—':fmt(d.junctionC,3)}</td><td>{fmt(d.lossW)}</td></tr>)}</tbody>
    </table></div>
    {selectedDevice && <div className="pcb-plot-controls"><span>{mm(selectedDevice.centerM)}</span>
      {selectedDevice.caseC===null&&<span>缺少封装热路，未估算壳温</span>}
      {selectedDevice.junctionC===null&&<span>缺少结壳热路，未估算结温</span>}
      <button data-testid="pcb-heat-locate" disabled={w.busy||selected!.board.sha256!==w.board?.sha256}
        onClick={()=>c.locate(reference)}>返回版图定位 {reference}</button></div>}
    {transient && <TimeCurves history={transient.history} reference={reference} other={other?.transient?.history} threshold={threshold}
      frameTime={heat?.frame===undefined?undefined:transient.frames[heat.frame].timeS}
      initial={settings.continuation&&settings.continuation.stopS==null?undefined:settings.transient?.initialC}/>}
    <div className="pcb-values">
      <div><div className="pcb-heading">逐档热平衡</div>{out.levels.map((v,i)=><div key={i} className="pcb-stack">
        <strong>第 {i+1} 档 · {v.nodes} 节点</strong>
        <Info name="最高板温">{fmt(v.maxC)} ℃</Info><Info name="热源">{fmt(v.inputW)} W</Info>
        <Info name="残差">{fmt(v.residualW)} W</Info>
        {v.maxChangeK!==null && <Info name="温差">{fmt(v.maxChangeK)} K</Info>}
      </div>)}</div>
      <div><div className="pcb-heading">边界散热 · W</div>{Object.entries(level.boundaryW).map(([id,v])=>
        <Info key={id} name={id}>{fmt(v)}</Info>)}</div>
    </div>
    <details className="pcb-values"><summary>热源投影 · {out.mappings.length} 项</summary>
      {out.mappings.map((m,i)=><p key={i}>{m.source} · {fmt(m.inputW,8)} → {fmt(m.projectedW,8)} W</p>)}
    </details>
  </div>;
}
