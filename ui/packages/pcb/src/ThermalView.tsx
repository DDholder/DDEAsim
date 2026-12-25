import { useEffect, useMemo, useRef, useState } from 'react';
import type { Board, Point } from './model.js';
import { fmt, mm } from './model.js';
import { colors, colorStops } from './fields.js';
import { Info } from './Results.js';
import { Scalar } from './Setup.js';
import { Plot } from './Plot.js';
import { boardBounds, projection } from './geometry.js';
import type { HeatHistory, ThermalCell, ThermalOutput, ThermalSettings } from './experiment.js';
import type { Lab } from './lab.js';

export const measures={
  temperatureC:['温度','℃'], riseK:['温升','K'], gradientKpm:['温度梯度','K/mm'],
  fluxWpm2:['面内热流密度','W/mm²'], throughW:['向下热流','mW'], sourceW:['单元发热','mW'],
};
type Measure=keyof typeof measures;
export function heatValues(cells:ThermalCell[],layer:number,measure:Measure,threshold:number,frame?:number[]) {
  let min=Infinity,max=-Infinity,peak=-1,area=0;
  const data=new Float64Array(cells.length);
  for (let i=0;i<cells.length;i++) {
    const c=cells[i];
    if (c.layer!==layer) continue;
    const value=measure==='temperatureC'?(frame?.[i]??c.temperatureC):measure==='riseK'?c.riseK:
      measure==='gradientKpm'?Math.hypot(...c.gradientKpm)*1e-3:measure==='fluxWpm2'?Math.hypot(...c.fluxWpm2)*1e-6:c[measure]*1000;
    if (value>max) {peak=i;max=value;}
    if (value<min) min=value;
    if ((frame?.[i]??c.temperatureC)>threshold) area+=c.areaM2;
    data[i]=value;
  }
  return {min,max,peak,area:area*1e6,data};
}

function HeatCanvas({board,layer,grid,cells,values,choose,selected,devices,showCopper}:{
  board:Board;layer:number;grid:Point;cells:ThermalCell[];values:ReturnType<typeof heatValues>;
  choose(i:number):void;selected:number;devices:ThermalOutput['levels'][number]['devices'];showCopper:boolean;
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
        if (cell.layer!==layer) return;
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
      const [x,y]=t.toBoard([e.clientX-r.left,e.clientY-r.top]);
      const ix=cells.findIndex(c=>c.layer===layer&&Math.abs(c.centerM[0]-x)<=grid[0]/2&&Math.abs(c.centerM[1]-y)<=grid[1]/2);
      choose(ix);
    }}/>;
}

function TimeCurves({history,other,reference}:{history:HeatHistory[];other?:HeatHistory[];reference:string}) {
  const [ix,move]=useState(0);
  const sample=history[ix]??history[0];
  if (!sample) return null;
  const data=(fn:(h:HeatHistory)=>number,list=history):Point[]=>list.map(h=>[h.timeS,fn(h)]);
  return <>
    <Plot test="thermal-time" title="热循环" unit="℃" xLabel="s" onIndex={move}
      data={[{name:'最高温',values:data(h=>h.maxC)},{name:'最低温',values:data(h=>h.minC)},
        ...(other?[{name:'A 版最高温',values:data(h=>h.maxC,other)}]:[])]}/>
    <Plot test="device-time" title={reference+' 温度'} unit="℃" xLabel="s" onIndex={move}
      data={['board','case','junction'].map((k,i)=>({name:['板面','外壳','结温'][i],values:data(h=>h.deviceC[reference+'.'+k])}))
        .filter(item=>item.values.some(p=>Number.isFinite(p[1])))}/>
    <Plot test="power-time" title="热源功率" unit="W" xLabel="s" onIndex={move}
      data={[{name:'合计',values:data(h=>h.sourceW)},{name:reference,values:data(h=>h.deviceW[reference])}]}/>
    <Plot test="load-time" title="负载电流" unit="A" xLabel="s" onIndex={move}
      data={[{name:'负载',values:data(h=>h.loadA)}]}/>
    <div className="pcb-values">
      <Info name="选中时刻">{fmt(sample.timeS)} s</Info>
      <Info name="窗口输入">{fmt(sample.energyJ)} J</Info>
      <Info name="储热变化">{fmt(sample.storedJ)} J</Info>
      <Info name="向外散热">{fmt(sample.outJ)} J</Info>
      <Info name="收支残差">{fmt(sample.residualJ)} J</Info>
      <Info name="迭代 / 拒步">{sample.iterations} / {sample.rejected}</Info>
    </div>
  </>;
}

export function ThermalView({lab,other}:{lab:Lab;other?:ThermalOutput}) {
  const {selected,heat,w,c}=lab;
  const out=selected!.output as ThermalOutput,settings=selected!.experiment.settings as ThermalSettings;
  const level=out.levels.at(-1)!, transient=out.transient;
  const [layer,setLayer]=useState(0),[ix,select]=useState(-1);
  const [reference,choose]=useState(level.devices[0]?.reference??'');
  const [threshold,setThreshold]=useState(settings.thresholdC);
  const [quantity,measure]=useState<Measure>('temperatureC');
  const [wire,showCopper]=useState(true);
  const [frame,setFrame]=useState(0);
  const view=heat?.temperature?'temperatureC':quantity;
  const values=useMemo(()=>heat&&heatValues(heat.cells,layer,view,threshold,heat.temperature),[heat,layer,threshold,view]);
  const cell=heat?.cells[ix];
  const selectedDevice=level.devices.find(d=>d.reference===reference);
  return <div data-testid="pcb-thermal-output">
    <div className="pcb-plot-title"><b>{heat?.frame===undefined?'稳态热场':'瞬态热场 · '+fmt(transient!.frames[heat.frame].timeS)+' s'}</b>
      <button disabled={w.busy} data-testid="pcb-heat-read" onClick={()=>void lab.readHeat()}>读取稳态场</button></div>
    <div className="pcb-plot-controls">
      <select data-testid="pcb-heat-layer" aria-label="热场图层" value={layer} onChange={e=>{setLayer(+e.target.value);select(-1);}}>
        {out.layers.map((l,i)=><option key={l} value={i}>{l}</option>)}
      </select>
      <select data-testid="pcb-heat-quantity" aria-label="热场物理量" value={view} disabled={!!heat?.temperature} onChange={e=>measure(e.target.value as Measure)}>
        {(Object.keys(measures) as Measure[]).map(k=><option key={k} value={k}>{measures[k][0]}</option>)}
      </select>
      <label className="pcb-check"><input type="checkbox" checked={wire} onChange={e=>showCopper(e.target.checked)}/>铜轮廓</label>
      {values && values.peak>=0 && <button data-testid="pcb-heat-peak" onClick={()=>select(values.peak)}>定位峰值</button>}
    </div>
    {transient && transient.frames.length>0 && <div className="pcb-plot-controls">
      <label>瞬态帧 <select value={frame} data-testid="pcb-heat-frame" onChange={e=>setFrame(+e.target.value)}>
        {transient.frames.map((f,i)=><option key={i} value={i}>{fmt(f.timeS)} s</option>)}
      </select></label>
      <button data-testid="pcb-heat-frame-read" disabled={w.busy} onClick={()=>void lab.readHeat(frame)}>切换时刻</button>
    </div>}
    {values && heat && values.peak>=0?<><HeatCanvas board={selected!.board} cells={heat.cells} values={values}
      layer={layer} grid={level.cellSizeM} choose={select} selected={ix} devices={level.devices} showCopper={wire}/>
      <div className="pcb-legend"><span>{measures[view].join(' · ')}</span><span>{fmt(values.min)}</span>
        <div style={{background:'linear-gradient(to right,'+colorStops.join(',')+')'}}/><span>{fmt(values.max)}</span></div>
      <div className="pcb-values">
        <Scalar label="温度阈值 ℃" test="heat-limit" value={threshold} onChange={setThreshold}/>
        <Info name="超温面积" test="pcb-hot-area">{Number.isFinite(threshold)?fmt(values.area)+' mm²':'—'}</Info>
        {cell?.layer===layer && <>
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
      <button data-testid="pcb-heat-locate" disabled={w.busy||selected!.board.sha256!==w.board?.sha256}
        onClick={()=>c.locate(reference)}>返回版图定位 {reference}</button></div>}
    {transient && <TimeCurves history={transient.history} reference={reference} other={other?.transient?.history}/>}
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
