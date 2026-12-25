import { useMemo, useState } from 'react';
import type { BuckOutput, BuckSample, LoadOutput } from './experiment.js';
import { readExperimentPart, type Lab } from './lab.js';
import { fmt, type Point } from './model.js';
import { Plot } from './Plot.js';
import { Info } from './Results.js';

function Timing({out,rows}:{out:BuckOutput;rows:BuckSample[]}) {
  const [cycle,choose]=useState(1);
  const [cursor,move]=useState(0);
  const [phase,pick]=useState(0);
  const data=useMemo(()=>{
    const range=!cycle?rows:rows.slice((cycle-1)*out.periodTicks,cycle*out.periodTicks);
    const line=(name:string,f:(v:BuckSample)=>number)=>({name,values:range.map(v=>[v.timeS*1e6,f(v)] as Point)});
    return {
      range,
      output:[line('负载端',v=>v.outputV)],
      ground:[line('测量参考地',v=>v.groundV*1e3)],
      currents:[line('L101',v=>v.currentA[0]),line('L201',v=>v.currentA[1])],
      switchV:[line('第一相',v=>v.switchV[0]),line('第二相',v=>v.switchV[1])],
      pwm:[line('高侧',v=>+v.high[phase]),line('低侧',v=>+v.low[phase])],
      active:[line('比较值',v=>v.active[phase])],
    };
  },[phase,cycle,rows,out]);
  const sample=data.range[cursor]??data.range[0];
  return <>
    <div className="pcb-plot-controls">
      <label>查看周期 <select value={cycle} data-testid="pcb-buck-cycle" onChange={e=>{choose(+e.target.value);move(0);}}>
        <option value={0}>全部</option>
        {out.cycles.map(row=><option key={row.cycle} value={row.cycle}>第 {row.cycle} 周期</option>)}
      </select></label>
      <label>采样相 <select value={phase} data-testid="pcb-buck-phase" onChange={e=>pick(+e.target.value)}>
        <option value={0}>第一相</option><option value={1}>第二相</option>
      </select></label>
    </div>
    <div key={cycle}>
      <Plot title="电感电流" test="buck-currents" unit="A" xLabel="µs" onIndex={move} activeIndex={cursor} data={data.currents}/>
      <Plot title="输出电压" test="buck-output" unit="V" xLabel="µs" onIndex={move} activeIndex={cursor} data={data.output}/>
      <Plot title="测量地偏移" test="buck-ground" unit="mV" xLabel="µs" onIndex={move} activeIndex={cursor} data={data.ground}/>
      <Plot title="开关节点电压" test="buck-switch" unit="V" xLabel="µs" onIndex={move} activeIndex={cursor} data={data.switchV}/>
      <Plot title="互补门极" test="buck-pwm" unit="逻辑电平" xLabel="µs" onIndex={move} activeIndex={cursor} data={data.pwm}/>
      <Plot title="PWM 生效比较值" test="buck-active" unit="时钟" xLabel="µs" onIndex={move} activeIndex={cursor} data={data.active}/>
    </div>
    <div className="pcb-values" data-testid="pcb-buck-probe">
      <Info name="时钟序号">{sample.tick}</Info>
      <Info name="采样时刻">{fmt(sample.timeS*1e6)} µs</Info>
      <Info name="高侧 / 低侧">{+sample.high[phase]} / {+sample.low[phase]}</Info>
      <Info name="ADC 码">{sample.adc[phase]??'本拍未锁存'}</Info>
      <Info name="实际占空比">{fmt(sample.active[phase]/out.periodTicks*100)}%</Info>
    </div>
    <div className="pcb-table-wrap"><table><caption>ADC 锁存与 PWM 比较</caption>
      <thead><tr><th>时钟</th><th>时刻 µs</th><th>采样码</th><th>比较值</th><th>相电流 A</th></tr></thead>
      <tbody>{data.range.filter(v=>v.adc[phase]!=null).map(v=><tr key={v.tick} data-testid="pcb-buck-adc">
        <td>{v.tick}</td><td>{fmt(v.timeS*1e6)}</td><td>{v.adc[phase]}</td><td>{v.active[phase]}</td><td>{fmt(v.currentA[phase])}</td>
      </tr>)}</tbody>
    </table></div>
  </>;
}

export function BuckView({lab,other}:{lab:Lab;other?:BuckOutput}) {
  const run=lab.selected!,out=run.output as BuckOutput;
  const [rows,show]=useState<BuckSample[]>();
  const read=()=>lab.w.runTask('正在读取双相同步采样',async()=>{
    const samples=await readExperimentPart<BuckSample>(lab.client,run.runId,'buckSamples',out.sampleCount,lab.w.cancelled,lab.w.setFraction);
    if (samples.some((v,i)=>v.tick!==i||!Number.isFinite(v.timeS)||!Number.isFinite(v.outputV)))
      throw new Error('时钟序号或采样读数无效，请检查归档');
    show(samples);lab.w.say('已载入 '+samples.length+' 个时钟采样');
  });
  const means=(o:BuckOutput)=>o.cycles.map(v=>[v.cycle,v.outputV] as Point);
  return <div data-testid="pcb-buck-view">
    <div className="pcb-plot-title"><strong>{out.line?'闭环采样与反馈':'开环双相交错'} · {fmt(out.tickS*1e9)} ns / 拍</strong>
      <button data-testid="pcb-buck-read" disabled={lab.w.busy} onClick={()=>void read()}>读取时钟波形</button></div>
    {rows?<Timing rows={rows} out={out}/>:<p className="pcb-hint">每周期 {out.periodTicks} 拍，共 {out.sampleCount} 点。读取后可查看电流、门极、参考地与 ADC 锁存。</p>}
    <Plot title="逐周期输出均值" unit="V" xLabel="周期" test="buck-means" data={[
      {name:other?'B 版':'输出电压',values:means(out)},...(other?[{name:'A 版',values:means(other)}]:[]),
    ]}/>
    {out.line&&<div className="pcb-values" data-testid="pcb-buck-line">
      <strong>输出路径低频等效</strong>
      <Info name="模型阶次">{out.line.order}</Info>
      <Info name="回路电阻">{fmt(out.line.r*1e3)} mΩ</Info><Info name="回路电感">{fmt(out.line.l*1e9)} nH</Info>
      <Info name="地回路电阻">{fmt(out.line.returnR*1e3)} mΩ</Info><Info name="地回路电感">{fmt(out.line.returnL*1e9)} nH</Info>
      <Info name="控制带内最大误差">{fmt(out.line.maxError*100)}%</Info>
      <small>此等效限于低频控制分析。高频开关应力请使用双脉冲工况。</small><code>{out.line.digest}</code>
    </div>}
    <div className="pcb-table-wrap"><table><caption>逐周期统计 · 电流单位 A</caption>
      <thead><tr><th>周期</th><th>输出 V</th><th>相一均值</th><th>相二均值</th><th>相一纹波</th><th>相二纹波</th><th>上升沿时钟</th></tr></thead>
      <tbody>{out.cycles.map(v=><tr key={v.cycle}><td>{v.cycle}</td><td>{fmt(v.outputV)}</td>
        <td>{fmt(v.meanA[0])}</td><td>{fmt(v.meanA[1])}</td><td>{fmt(v.rippleA[0])}</td><td>{fmt(v.rippleA[1])}</td>
        <td>{v.rising.map(a=>a.join('、')).join(' / ')}</td></tr>)}</tbody>
    </table></div>
    <div className="pcb-table-wrap"><table><caption>线性元件 · SI 单位</caption>
      <thead><tr><th>元件</th><th>正端</th><th>负端</th><th>参数</th><th>初值</th></tr></thead>
      <tbody>{out.components.map(v=><tr key={v.id}><td>{v.id}</td><td>{v.positive}</td><td>{v.negative}</td><td>{fmt(v.value,9)}</td>
        <td>{v.initial===null?'—':fmt(v.initial)}</td></tr>)}</tbody>
    </table></div>
  </div>;
}

export function LoadView({lab}:{lab:Lab}) {
  const out=lab.selected!.output as LoadOutput;
  const [filter,toggle]=useState(false);
  const rows=filter?out.rows.filter(v=>v.heldOut):out.rows;
  const series=(a:keyof typeof rows[number],b:keyof typeof rows[number])=>[a,b].map((key,i)=>({
    name:i?'预测':'整机实测',values:rows.map(v=>[v.currentA,v[key]??NaN] as Point),
  }));
  const cell=(v:number|null)=>v===null?'—':fmt(v,5);
  return <div data-testid="pcb-load-view">
    <div className="pcb-plot-title"><strong>负载表对照 · 留出第 {out.heldOut.join('、')} 行</strong>
      <label className="pcb-check"><input data-testid="pcb-load-held" type="checkbox" checked={filter}
        onChange={e=>toggle(e.target.checked)}/>仅留出点</label></div>
    <Plot title="输出电压" unit="V" xLabel="A" test="load-voltage" data={series('measuredV','predictedV')}/>
    <Plot title="整机效率" unit="%" xLabel="A" test="load-efficiency" data={series('measuredEfficiencyPct','predictedEfficiencyPct')}/>
    <Plot title="输入功率" unit="W" xLabel="A" test="load-input" data={series('measuredInputW','inputW')}/>
    <p className="pcb-hint">横轴为负载电流。空载效率未定义。整机损耗含辅助用电，不能直接作为铜箔损耗。</p>
    <div className="pcb-table-wrap"><table><caption>原始行号与预测误差</caption>
      <thead><tr><th>行号</th><th>分组</th><th>输入 V</th><th>负载 A</th><th>实测 V</th><th>预测 V</th><th>偏差 %</th>
        <th>实测效率 %</th><th>预测效率 %</th><th>偏差 百分点</th><th>实测输入 A</th><th>预测输入 A</th><th>预测损耗 W</th></tr></thead>
      <tbody>{rows.map(v=><tr key={v.row} data-testid="pcb-load-row" data-row={v.row} data-held={v.heldOut}>
        <td>{v.row}</td><td>{v.heldOut?'留出':'辨识'}</td><td>{cell(v.vinV)}</td><td>{cell(v.currentA)}</td>
        <td>{cell(v.measuredV)}</td><td>{cell(v.predictedV)}</td><td>{cell(v.voltageErrorPct)}</td>
        <td>{cell(v.measuredEfficiencyPct)}</td><td>{cell(v.predictedEfficiencyPct)}</td><td>{cell(v.efficiencyErrorPp)}</td>
        <td>{cell(v.measuredInputA)}</td><td>{cell(v.predictedInputA)}</td><td>{cell(v.lossW)}</td>
      </tr>)}</tbody>
    </table></div>
    {[out.light,out.main].map((fit,i)=><div key={i} className="pcb-values">
      <strong>{i?'主负载 ≥ ':'轻载 < '}{out.breakpointA} A</strong>
      <Info name="静态占空比">{fmt(fit.duty*100)}%</Info>
      <Info name="下垂等效电阻">{fmt(fit.droopOhm*1e3)} mΩ</Info>
      <Info name="调节增益">{fmt(out.gain)} /V</Info>
      <Info name="损耗常数项">{fmt(fit.lossW[0])} W</Info>
      <Info name="损耗一次项">{fmt(fit.lossW[1])} W/A</Info>
      <Info name="损耗二次项">{fmt(fit.lossW[2])} W/A²</Info>
    </div>)}
  </div>;
}
