import { useMemo, useState } from 'react';
import { fmt, mm, type Point } from './model.js';
import type { Contact, Network, ParasiticOutput, PdnOutput } from './experiment.js';
import type { Lab } from './lab.js';
import { Info } from './Results.js';
import { Plot } from './Plot.js';

const mag=([r,i]:Point)=>Math.hypot(r,i);
const phase=([r,i]:Point)=>Math.atan2(i,r)*180/Math.PI;
function Matrix({names,values,scale,title}:{names:string[];values:number[][];scale:number;title:string}) {
  return <div className="pcb-table-wrap">
    <table><caption>{title}</caption><thead><tr><th>端口</th>
      {names.map(n=><th key={n}>{n}</th>)}</tr></thead>
      <tbody>{values.map((row,i)=><tr key={i}><th>{names[i]}</th>
        {row.map((n,j)=><td key={j} title={String(n)}>{fmt(n*scale,7)}</td>)}</tr>)}</tbody>
    </table>
  </div>;
}
function PortPair({names,i,j,select}:{names:string[];i:number;j:number;select(i:number,j:number):void}) {
  return <div className="pcb-plot-controls">
    {['响应端','注入端'].map((name,k)=><label key={name}>{name} <select data-testid={k?'pcb-drive-port':'pcb-response-port'}
      value={k?j:i} onChange={e=>k?select(i,+e.target.value):select(+e.target.value,j)}>
      {names.map((n,i)=><option key={i} value={i}>{n}</option>)}
    </select></label>)}
  </div>;
}
export function NetworkTables({model:m}:{model:Network}) {
  return <>
    <Matrix names={m.portNames} values={m.resistanceOhm} title="电阻 R · mΩ" scale={1e3}/>
    <Matrix names={m.portNames} values={m.inductanceH} title="自感与互感 L、M · nH" scale={1e9}/>
    <Matrix names={m.portNames} values={m.capacitanceF} title="电容 C · pF" scale={1e12}/>
  </>;
}
function ContactList({side,contacts,lab}:{side:string;contacts:Contact[];lab:Lab}) {
  return <div className="pcb-plot-controls"><span>{side}</span>
    {contacts.map(({port:p,net,schematicPath,centerM},k)=><button key={k} data-testid="pcb-port-map"
      title={[net,mm(centerM),schematicPath,p.id].join(' · ')}
      disabled={lab.w.busy||lab.selected?.board.sha256!==lab.w.board?.sha256}
      onClick={()=>{
        const board=lab.w.board!;
        const i=board.copper.findIndex(c=>c.id===p.id && c.layer===board.layers.findIndex(l=>l.name===p.layer));
        if (i>=0) {lab.c.navigate('dc');lab.c.locatePad(i);}
        else lab.c.locate(p.reference,p.pin);
      }}>{p.reference}.{p.pin} · {p.layer} · {p.id?.slice(0,6)}</button>)}
  </div>;
}

export function ExtractionView({lab,other}:{lab:Lab;other?:ParasiticOutput}) {
  const out=lab.selected!.output as ParasiticOutput;
  const [reduced,reduce]=useState(false);
  const m=reduced?out.reducedModel:out.model;
  const q=out.quality;
  const [[i,j],select]=useState<Point>([0,0]);
  const [at,cursor]=useState(0);
  const row=out.sweep[at];
  const curves=useMemo(()=>{
    const plot=(fn:(p:Point)=>number,table:'zOhm'|'s')=>[
      {name:other?'B 版':'当前',values:out.sweep.map(v=>[v.frequencyHz,fn(v[table][i][j])] as Point)},
      ...(other?[{name:'A 版',values:other.sweep.map(v=>[v.frequencyHz,fn(v[table][i][j])] as Point)}]:[])];
    return {amplitude:plot(p=>mag(p)*1000,'zOhm'),angle:plot(phase,'zOhm'),scattering:plot(mag,'s')};
  },[out,other,i,j]);
  return <div data-testid="pcb-parasitic-output">
    <div className="pcb-plot-title"><strong>多端口响应 · {fmt(out.referenceOhm)} Ω 参考阻抗</strong><span>{m.frequencyHz.map(v=>fmt(v)).join('～')} Hz</span></div>
    <PortPair names={m.portNames} i={i} j={j} select={(x,y)=>select([x,y])}/>
    <Plot title="阻抗幅值" unit="mΩ" xLabel="Hz" test="parasitic-magnitude" log data={curves.amplitude} onIndex={cursor} activeIndex={at}/>
    <Plot title="阻抗相位" unit="°" xLabel="Hz" test="parasitic-phase" log data={curves.angle} onIndex={cursor} activeIndex={at}/>
    <Plot title="散射参数幅值" unit="无量纲" xLabel="Hz" test="scattering" log data={curves.scattering} onIndex={cursor} activeIndex={at}/>
    {row && <div className="pcb-values">
      <Info name="原始频点">{fmt(row.frequencyHz)} Hz</Info>
      <Info name="阻抗实部">{fmt(row.zOhm[i][j][0]*1e3)} mΩ</Info>
      <Info name="阻抗虚部">{fmt(row.zOhm[i][j][1]*1e3)} mΩ</Info>
      <small>直流点仅在原始读数中显示。全频扫频图使用正频率。</small>
    </div>}
    <div className="pcb-plot-controls">
      <button aria-pressed={!reduced} onClick={()=>reduce(false)}>原模型</button>
      <button aria-pressed={reduced} data-testid="pcb-reduced" onClick={()=>reduce(true)}>降阶模型</button>
      <span>频变支路 {m.skin.length} 个</span>
    </div>
    <NetworkTables model={m}/>
    <div className="pcb-values" data-testid="pcb-quality">
      <Info name="原始 / 压缩阶次">{q.fullOrder} / {q.reducedOrder}</Info>
      <Info name="正实性">{q.positiveReal?'通过':'未通过'}</Info>
      <Info name="最大幅值误差">{fmt(q.maxMagnitudeError*100)}%</Info>
      <Info name="最大相位误差">{fmt(q.maxPhaseErrorDeg)}°</Info>
      <Info name="最差频点">{fmt(q.worstFrequencyHz)} Hz</Info>
      <Info name="留出频点">{q.heldOutHz.length}</Info>
      <Info name="相对不对称度">{fmt(q.relativeAsymmetry)}</Info>
      <Info name="使用降阶">{q.reduced?'是':'否'}</Info>
    </div>
    <div className="pcb-table-wrap"><table><caption>分档复算</caption>
      <thead><tr><th>档次</th><th>网格 mm</th><th>单元数</th><th>回路 nH</th><th>幅值变化</th><th>相位变化</th></tr></thead>
      <tbody>{out.levels.map((item,k)=><tr key={k}><td>{k+1}</td><td>{fmt(item.edgeM*1e3)}</td>
        <td>{item.triangles.reduce((a,b)=>a+b,0)}</td><td>{fmt(item.loopInductanceH*1e9)}</td>
        <td>{item.change?fmt(item.change.maxMagnitudeChange*100)+'%':'—'}</td>
        <td>{item.change?fmt(item.change.maxPhaseChangeDeg)+'°':'—'}</td></tr>)}</tbody>
    </table></div>
    <div className="pcb-plot-title"><strong>接触组与原始版图</strong></div>
    {out.ports.map((p,k)=><div key={k} className="pcb-values">
      <strong>{p.name} · {p.copperIds.length} 个铜对象 · {p.viaIds.length} 个孔</strong>
      <ContactList side="注入" contacts={p.inlet} lab={lab}/><ContactList side="流出" contacts={p.outlet} lab={lab}/>
    </div>)}
  </div>;
}

export function ImpedanceView({lab,other}:{lab:Lab;other?:PdnOutput}) {
  const out=lab.selected!.output as PdnOutput;
  const b=out.response,a=other?.response,m=out.network;
  const [[i,j],select]=useState<Point>([0,0]);
  const [cursor,hover]=useState(0);
  const curves=useMemo(()=>{
    const amplitude=(r:typeof b)=>r.points.map(p=>[p.frequencyHz,mag(p.zOhm[i][j])*1e3] as Point);
    return {
      amplitude:[{name:a?'B 版':'阻抗',values:amplitude(b)},...(a?[{name:'A 版',values:amplitude(a)}]:[]),
        ...(!i&&!j?[{name:'目标',values:b.points.map(p=>[p.frequencyHz,p.targetOhm*1e3] as Point),color:'#f28891'}]:[])],
      angle:[{name:'相位',values:b.points.map(p=>[p.frequencyHz,phase(p.zOhm[i][j])] as Point)}],
    };
  },[a,b,i,j]);
  const step=b.step;
  const p=b.points[cursor];
  return <div data-testid="pcb-pdn-output">
    <div className="pcb-plot-title"><b>{m.rail} · {m.referencePlane}</b><span>{m.loopState} · {m.temperatureC} ℃</span></div>
    {out.temperature&&<div className="pcb-values" data-testid="pcb-pdn-hot-state">
      <strong>热态 · 整板等效铜温</strong>
      <Info name="热运行编号">{out.temperature.runId}</Info>
      <Info name="冻结时刻">{out.temperature.timeS==null?'稳态':fmt(out.temperature.timeS)+' s'}</Info>
      <Info name="铜面积加权均温">{fmt(out.temperature.meanC)} ℃</Info>
      <Info name="温度系数">{fmt(out.temperature.coefficientPerK,7)} /K</Info>
      {out.thermalQuality&&<Info name="热态正实性">{out.thermalQuality.positiveReal?'通过':'未通过'}</Info>}
      <small>按同一温度修正电阻、集肤极点和电容 ESR，未分辨局部温度差异。</small>
    </div>}
    <div className="pcb-plot-controls"><span>原板端口</span>
      {b.ports.flatMap((p,k)=>p.pads.map((pad,l)=>{
        const split=pad.lastIndexOf('.');
        return <button key={k+'-'+l} data-testid="pcb-pdn-pad" data-pad={pad}
          disabled={lab.w.busy||split<1||lab.w.board?.sha256!==lab.selected?.board.sha256}
          onClick={()=>lab.c.locate(pad.slice(0,split),pad.slice(split+1))}>{pad}{l===1?' · 回流':''}</button>;
      }))}
    </div>
    <PortPair names={b.ports.map(p=>p.name)} i={i} j={j} select={(x,y)=>select([x,y])}/>
    <Plot title="阻抗幅值" unit="mΩ" xLabel="Hz" data={curves.amplitude} log test="pdn-magnitude" onIndex={hover} activeIndex={cursor}/>
    <Plot title="阻抗相位" unit="°" xLabel="Hz" data={curves.angle} log test="pdn-phase" onIndex={hover} activeIndex={cursor}/>
    {p && <div className="pcb-values">
      <Info name="频点">{fmt(p.frequencyHz)} Hz</Info>
      <Info name="条件数">{fmt(p.condition)}</Info>
      <Info name="主端口裕量">{fmt(p.marginDb)} dB</Info>
      <details><summary>主端口激励下的支路电流</summary>
        {p.currentsA.map((v,k)=><Info key={k} name={b.branchNames[k]}>{fmt(mag(v))} A</Info>)}
      </details>
    </div>}
    {step && <>
      <Plot title="负载阶跃跌落" unit="mV" xLabel="µs" data={[
        {name:'时域',values:step.timeS.map((t,k)=>[t*1e6,step.dropV[k]*1e3])},
        {name:'频域卷积',values:step.timeS.map((t,k)=>[t*1e6,step.convolutionV[k]*1e3])},
        ...(a?.step?[{name:'A 版时域',values:a.step.timeS.map((t,k)=>[t*1e6,a.step!.dropV[k]*1e3] as Point)}]:[]),
      ]} test="pdn-step"/>
      <Plot title="负载阶跃" unit="A" xLabel="µs" data={[{name:'增量负载',values:step.timeS.map((t,k)=>[t*1e6,step.loadA[k]])}]} test="pdn-load"/>
      <div className="pcb-values">
        <Info name="峰值跌落">{fmt(step.peakV*1e3)} mV</Info>
        <Info name="恢复时间">{step.recoveryS===null?'未恢复':fmt(step.recoveryS*1e6)+' µs'}</Info>
        <Info name="峰值误差">{fmt(step.peakError*100)}%</Info>
        <Info name="恢复误差">{step.recoveryError===null?'无法判定':fmt(step.recoveryError*100)+'%'}</Info>
      </div>
    </>}
    <div className="pcb-values">
      <strong>主端口峰谷与超标频段</strong>
      {b.extrema.map((e,k)=><details key={k}><summary>{e.min?'谷':'峰'} · {fmt(e.frequencyHz)} Hz · {fmt(e.magnitudeOhm*1e3)} mΩ</summary>
        <Info name="半功率宽度">{e.halfPowerWidthHz===null?'未完整捕获':fmt(e.halfPowerWidthHz)+' Hz'}</Info>
        {Object.entries(e.branchCurrentA).map(([name,n])=><Info key={name} name={name}>{fmt(n)} A</Info>)}</details>)}
      {b.violationsHz.map((v,k)=><p key={k}>超标 · {v.map(n=>fmt(n)).join('～')} Hz</p>)}
      {b.unboundedHz.map((v,k)=><p key={k}>阻抗无界 · {fmt(v)} Hz</p>)}
    </div>
    <div className="pcb-table-wrap"><table><caption>去耦候选 · 最差工况</caption>
      <thead><tr><th>安装清单</th><th>成本</th><th>最差频点 Hz</th><th>裕量 dB</th><th>约束</th></tr></thead>
      <tbody>{b.candidates.map(v=><tr key={v.mask}><td>{v.installed.join('、')||'原始基线'}</td>
        <td>{fmt(v.cost)}</td><td>{fmt(v.worstHz)}</td><td>{fmt(v.worstMarginDb)}</td>
        <td>{v.feasible?(b.optimalMasks.includes(v.mask)?'最优可行':'可行'):v.reasons.join('、')||'不可行'}</td></tr>)}</tbody>
    </table></div>
    <div className="pcb-values"><strong>安装与器件参数</strong>{m.branches.map((br,k)=>
      <details key={k}><summary>{br.name}</summary><small>{br.source}</small>
        <Info name="电阻">{fmt(br.resistanceOhm*1e3)} mΩ</Info><Info name="电感">{fmt(br.inductanceH*1e9)} nH</Info>
        <Info name="电容">{fmt(br.capacitanceF*1e6)} µF</Info><Info name="安装电感">{br.includesMounting?'已包含':fmt(br.mountingH*1e9)+' nH'}</Info>
        <Info name="容差">{fmt(br.tolerance*100)}%</Info>
      </details>)}</div>
  </div>;
}
