import { useMemo, useState } from 'react';
import type { Channel, DptOutput, DptSample, EmiOutput, EmiSettings, Pulse, Reading, Spectrum } from './experiment.js';
import { readExperimentPart, type Lab } from './lab.js';
import { fmt, type Point } from './model.js';
import { Plot } from './Plot.js';
import { Info } from './Results.js';

const channelTitle:Record<Channel,string>={plus:'正线',minus:'负线',common:'共模',differential:'差模'};
const lineTitle:Record<string,string>={ideal:'理想连线',manual:'手工寄生',extracted:'版图提取'};
const optional=(n:number|null,scale=1)=>n===null?'—':fmt(n*scale,7);
const db=(r:Reading)=>r.dbuv===null?'无有效幅值':fmt(r.dbuv,6)+(r.belowFloor?'（低于底噪）':'');

export function EmiView({lab,other}:{lab:Lab;other?:EmiOutput}) {
  const run=lab.selected!,out=run.output as EmiOutput;
  const s=run.experiment.settings as EmiSettings;
  const [channel,select]=useState<Channel>('plus');
  const [spectra,display]=useState<Spectrum[]>();
  const [source,setSource]=useState<Point[]>();
  const [index,cursor]=useState(0);
  const rows=useMemo(()=>out.readings.filter(r=>r.channel===channel),[out,channel]);
  const plot=useMemo(()=>{
    const line=(readings:Reading[])=>readings.map(v=>[v.frequencyHz,v.dbuv??NaN] as Point);
    return [{name:channelTitle[channel]+(other?' B 版':''),values:line(rows)},
      ...(other?[{name:'A 版',values:line(other.readings.filter(r=>r.channel===channel))}]:[]),
      {name:'底噪',values:s.receiver.bandHz.map(f=>[f,s.receiver.noiseFloorDbuv] as Point),color:'#ee9691'}];
  },[rows,s.receiver,channel,other]);
  const spectrum=useMemo(()=>spectra?.map(row=>{
    const v=row[(channel+'V') as 'plusV'|'minusV'|'commonV'|'differentialV'];
    return [row.frequencyHz,v?Math.hypot(...v)*1e6:NaN] as Point;
  }),[spectra,channel]);
  const read=(key:'source'|'spectrum')=>lab.w.runTask('正在读取'+(key==='source'?'激励波形':'复频谱'),async()=>{
    const args=[lab.client,run.runId,key,undefined,lab.w.cancelled,lab.w.setFraction] as const;
    if (key==='source') setSource(await readExperimentPart<Point>(...args));
    else display(await readExperimentPart<Spectrum>(...args));
    lab.w.say('已读取'+(key==='source'?'激励波形':'复频谱'));
  });
  const current=rows[index];
  return <div data-testid="pcb-emi-output">
    <div className="pcb-plot-title"><strong>双线传导干扰 · {s.receiver.detector==='peak'?'峰值':'平均值'}检波</strong>
      <span>{s.filter?'外置滤波器':'未接外置滤波器'}</span></div>
    <div className="pcb-plot-controls">
      {(Object.keys(channelTitle) as Channel[]).map(c=><button key={c} data-testid={'pcb-channel-'+c}
        disabled={c==='common'&&!out.commonMode} aria-pressed={channel===c} onClick={()=>{select(c);cursor(0);}}>{channelTitle[c]}</button>)}
    </div>
    <Plot key={channel} title="接收机扫描" unit="dBµV" xLabel="Hz" data={plot} test="readings" log onIndex={cursor}/>
    <div className="pcb-values">
      {current&&<><Info name="频率">{fmt(current.frequencyHz)} Hz</Info>
        <Info name="接收读数">{db(current)} dBµV</Info>
        <Info name="有效值">{fmt(current.rmsV*1e6)} µV</Info></>}
      <Info name="分辨率带宽">{fmt(s.receiver.rbwHz/1e3)} kHz</Info>
      <Info name="步进">{fmt(s.receiver.stepHz/1e3)} kHz</Info>
      <Info name="驻留时间">{fmt(s.receiver.dwellS*1e3)} ms</Info>
      <Info name="频谱分辨率">{fmt(out.frequencyStepHz)} Hz</Info>
      {out.dcDropV!==null&&<Info name="直流压降">{fmt(out.dcDropV*1e3)} mV</Info>}
      {out.maxInputOhm!==null&&<Info name="最大输入阻抗">{fmt(out.maxInputOhm)} Ω</Info>}
    </div>
    <div className="pcb-table-wrap"><table><caption>各通道最高读数 · 仅用于传导预估</caption>
      <thead><tr><th>通道</th><th>频率 Hz</th><th>读数 dBµV</th>{other&&<><th>A 版 dBµV</th><th>峰值差 dB</th></>}</tr></thead>
      <tbody>{out.maxima.map(r=>{
        const a=other?.maxima.find(v=>v.channel===r.channel);
        const diff=!!a&&!a.belowFloor&&!r.belowFloor&&a.dbuv!==null&&r.dbuv!==null?r.dbuv-a.dbuv:undefined;
        return <tr key={r.channel}><td>{channelTitle[r.channel]}</td><td>{fmt(r.frequencyHz)}</td><td>{db(r)}</td>
          {other&&<><td>{a?db(a):'—'}</td><td>{diff===undefined?'待验证':fmt(diff)}</td></>}</tr>;
      })}</tbody>
    </table></div>
    <div className="pcb-plot-controls">
      <button disabled={lab.w.busy} data-testid="pcb-read-spectrum" onClick={()=>void read('spectrum')}>读取复频谱</button>
      <button disabled={lab.w.busy} data-testid="pcb-read-source" onClick={()=>void read('source')}>读取双线激励</button>
    </div>
    {spectrum&&<Plot title="原始 FFT 预览" unit="µV" xLabel="Hz" data={[{name:channelTitle[channel],values:spectrum}]} test="spectrum" log/>}
    {source&&<Plot title="同步时域激励" unit={s.excitation.type==='measured'?'V':'A'} xLabel="µs" test="source"
      data={[0,1].map(i=>({name:i?'负线':'正线',values:source.map((v,j)=>[j*1e6/s.sampleHz,v[i]])}))}/>}
    <div className="pcb-values">
      <p>{s.fixture.name} · {s.fixture.pads.join(' / ')} · {s.fixture.ground}</p>
      <p>校准面 · {s.fixture.calibrationPlane}</p>
      <small>FFT 预览使用{s.receiver.previewWindow==='hann'?'汉宁窗':'矩形窗'}。扫描曲线采用接收机检波结果。未验证法规符合性。</small>
    </div>
  </div>;
}

const variables={
  vdsV:['Vds','V'],vgsV:['Vgs','V'],idsA:['Ids','A'],vswV:['开关节点','V'],loadA:['负载电流','A'],
  gateV:['驱动电压','V'],highVgsV:['高侧 Vgs','V'],channelA:['沟道电流','A'],sourceV:['源极电压','V'],
};
type Variable=keyof typeof variables;
const ownership:Record<string,string>={board:'版图',padEdge:'焊盘边缘',device:'器件',driver:'驱动',external:'外部'};
const span=(range:Point)=>range.map(x=>fmt(1e6*x,7)).join(' ～ ')+' µs';
export function DptView({lab,other}:{lab:Lab;other?:DptOutput}) {
  const run=lab.selected!,out=run.output as DptOutput;
  const s=(run.experiment.settings as {pulse:Pulse}).pulse;
  const [waves,display]=useState<DptSample[][]>();
  const [scope,zoom]=useState<'all'|'on'|'off'>('on');
  const [field,select]=useState<Variable>('vdsV');
  const [overlay,toggle]=useState(true);
  const data=useMemo(()=>{
    const range=scope==='on'?out.turnOnWindowS:scope==='off'?out.turnOffWindowS:undefined;
    return waves?.map((samples,i)=>({
      name:lineTitle[out.cases[i].variant]??'其他工况',
      values:samples.filter(v=>!range||(v.timeS>=range[0]&&v.timeS<=range[1])).map(v=>[v.timeS*1e6,v[field]] as Point),
    })).filter((_,i)=>overlay||out.cases[i].variant==='extracted');
  },[waves,field,scope,out,overlay]);
  const read=()=>lab.w.runTask('正在读取三组双脉冲波形',async()=>{
    const result:DptSample[][]=[];
    for (let i=0;i<out.cases.length;i++) {
      const samples=await readExperimentPart<DptSample>(lab.client,run.runId,'waveform',out.cases[i].sampleCount,
        lab.w.cancelled,k=>lab.w.setFraction((i+k)/out.cases.length),i);
      if (samples.some((v,i)=>!Number.isFinite(v.timeS)||(i&&v.timeS<=samples[i-1].timeS)))
        throw new Error('波形时间轴无效，请核验原始记录');
      result.push(samples);
    }
    display(result);lab.w.say('已载入 '+result.reduce((a,b)=>a+b.length,0)+' 个原始采样点');
  });
  const a=other?.cases.find(v=>v.variant==='extracted');
  return <div data-testid="pcb-dpt-output">
    <div className="pcb-plot-title"><strong>双脉冲 · {fmt(s.busV)} V · {fmt(s.temperatureC)} ℃</strong>
      <button disabled={lab.w.busy} data-testid="pcb-read-waves" onClick={()=>void read()}>读取三组波形</button></div>
    {data&&<>
      <div className="pcb-plot-controls">
        <select aria-label="双脉冲通道" data-testid="pcb-dpt-channel" value={field} onChange={e=>select(e.target.value as Variable)}>
          {(Object.keys(variables) as Variable[]).map(k=><option key={k} value={k}>{variables[k][0]}</option>)}
        </select>
        {(['all','on','off'] as const).map((key,i)=><button key={key} aria-pressed={scope===key}
          data-testid={'pcb-dpt-'+key} onClick={()=>zoom(key)}>{['全程','开通窗','关断窗'][i]}</button>)}
        <label className="pcb-check"><input type="checkbox" checked={overlay} onChange={e=>toggle(e.target.checked)}/>叠加三组</label>
      </div>
      <Plot key={scope+field} title={variables[field][0]} unit={variables[field][1]} xLabel="µs" test="dpt" data={data}/>
    </>}
    <div className="pcb-table-wrap"><table><caption>寄生对照 · 采样与能量</caption>
      <thead><tr><th>工况</th><th>Vds 峰值 V</th><th>Vgs 扰动 V</th><th>振铃 MHz</th><th>Eon µJ</th><th>Eoff µJ</th><th>收敛</th></tr></thead>
      <tbody>{[...out.cases,...a?[a]:[]].map((v,i)=><tr key={i}>
        <td>{i>=out.cases.length?'A 版提取':lineTitle[v.variant]}</td>
        <td>{fmt(v.metrics.vdsPeakV)}</td><td>{fmt(v.metrics.vgsDisturbanceV)}</td><td>{optional(v.metrics.ringingHz,1e-6)}</td>
        <td>{fmt(v.metrics.eonJ*1e6)}</td><td>{fmt(v.metrics.eoffJ*1e6)}</td><td>{v.converged?'通过':'未通过'}</td>
      </tr>)}</tbody>
    </table></div>
    <div className="pcb-values">
      <Info name="同板测量" test="pcb-dpt-measured">{out.hardwareStatus}</Info>
      <Info name="开通积分窗">{span(out.turnOnWindowS)}</Info>
      <Info name="关断积分窗">{span(out.turnOffWindowS)}</Info>
      <Info name="所需带宽">{fmt(out.requiredBandwidthHz*1e-6)} MHz</Info>
      <Info name="驱动参考">{s.gateReference}</Info>
      <Info name="高侧 / 低侧">{s.highSide.name} / {s.lowSide.name}</Info>
    </div>
    {!!out.comparisons.length&&<div className="pcb-table-wrap"><table><caption>实测对照</caption>
      <thead><tr><th>量</th><th>实测</th><th>预测</th><th>误差</th><th>限值</th><th>不确定度</th><th>结果</th></tr></thead>
      <tbody>{out.comparisons.map(c=><tr key={c.quantity}><td>{c.quantity}</td><td>{optional(c.measured)}</td>
        <td>{optional(c.predicted)}</td><td>{optional(c.absoluteError)}</td><td>{optional(c.limit)}</td>
        <td>{optional(c.uncertainty)}</td><td>{c.status}</td></tr>)}</tbody>
    </table></div>}
    <div className="pcb-values"><strong>时间步加密</strong>
      {out.cases.map(v=><details key={v.variant}><summary>{lineTitle[v.variant]} · {fmt(v.stepS*1e9)} ns · 最大变化 {fmt(v.maxRelativeChange*100)}%</summary>
        {v.levelMetrics.map((m,i)=><Info key={i} name={'第 '+(i+1)+' 档'}>{fmt(m.vdsPeakV)} V · Eon {fmt(m.eonJ*1e6)} µJ · Eoff {fmt(m.eoffJ*1e6)} µJ</Info>)}
      </details>)}
    </div>
    <div className="pcb-table-wrap"><table><caption>寄生替换清单 · 参考点 {out.mergePlan.referenceNode}</caption>
      <thead><tr><th>支路</th><th>端点</th><th>归属</th><th>处理</th><th>来源</th></tr></thead>
      <tbody>{out.mergePlan.branches.map(v=><tr key={v.id}><td>{v.id}</td><td>{v.nodes.join(' → ')}</td>
        <td>{ownership[v.ownership]??'其他'}</td><td>{v.action==='keep'?'保留':'替换'}</td><td>{v.source}</td></tr>)}</tbody>
    </table></div>
  </div>;
}
