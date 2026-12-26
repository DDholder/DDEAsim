import { useState } from 'react';
import type { PcbExtension } from './extension.js';
import { groupName, presets, replayLabel } from './experiment.js';
import type { Group, BuckOutput, DptOutput, EmiOutput, PdnOutput, ParasiticOutput, ThermalOutput } from './experiment.js';
import type { Lab } from './lab.js';
import { fmt, type Diagnostic } from './model.js';
import { validNumbers } from './workspace.js';
import { RawEditor, Settings } from './ExperimentSettings.js';
import { BuckView, LoadView } from './BuckViews.js';
import { ThermalView } from './ThermalView.js';
import { ExtractionView, ImpedanceView } from './ElectricalView.js';
import { EmiView, DptView, ReplayView } from './WaveViews.js';
import { Info } from './Results.js';

const guidance:Record<Group,string>={
  replay:'从已验证的 L1 运行记录提取门极事件和右极限初态。使用工具栏选择运行目录。开环重放（不向 L1 反馈）。',
  buck:'在同一 EKA 板上检查双相交错、采样和锁存时序。闭环工况可查看输出回路寄生与参考地偏移。',
  load:'使用 EKA 整机负载表，分开显示模型辨识点与留出点，核对电压、输入功率与效率。',
  thermal:'从器件损耗和直流铜损计算多层板温度。切换稳态、负载变化或双向反馈，查看热源投影与能量收支。',
  parasitics:'从真实接触组提取换流回路 R、L、M、C，检查端口、频响、收敛与降阶质量。移动 C103 可生成派生布局。',
  dpt:'在相同驱动和负载下比较理想连线、手工寄生和版图提取，核对开关过冲、振铃、能量与积分窗。',
  pdn:'用输出回路与去耦网络计算负载端阻抗、裕量和阶跃跌落。对照 C106 的装配变化。',
  emi:'用同步双线激励和人工电源网络估算传导干扰。比较外置滤波前后接收机读数、压降与输入阻抗。',
};

function Diagnostics({items}:{items:Diagnostic[]}) {
  if (!items.length) return null;
  return <div className="pcb-lab-notes">
    <div className="pcb-heading">诊断 · {items.length}</div>
    {items.map((d,i)=><details key={i} data-code={d.code}><summary>{d.message}</summary>
      <p>{d.suggestion}</p><code>{[d.code,d.object,d.net].filter(Boolean).join(' · ')}</code>
    </details>)}
  </div>;
}

function Preview({lab}:{lab:Lab}) {
  const p=lab.preview,m=p?.estimate;
  const bytes=m?.estimatedBytes??m?.estimatedFftBytes;
  return <section className="pcb-lab-intro" data-testid="pcb-lab-intro">
    <h2>{p?.title??groupName[lab.group]}</h2>
    <p>{guidance[lab.group]}</p>
    {m?<div className="pcb-values" data-testid="pcb-lab-preview">
      <div className="pcb-heading">预计规模</div>
      {m.sourceRunId&&<><Info name="L1 记录">{m.sourceRunId}</Info>
        <Info name="绝对时间">{fmt(m.startS!*1e6)} ～ {fmt(m.endS!*1e6)} µs</Info>
        <Info name="含初态的门极记录">{m.events}</Info></>}
      {m.heldOut&&<><Info name="实测行数">{m.rows}</Info><Info name="留出行号">{m.heldOut.join('、')}</Info></>}
      {m.cycles!==undefined&&<Info name="完整周期">{m.cycles}</Info>}
      {m.tickS!==undefined&&<Info name="时钟步长">{fmt(m.tickS*1e9)} ns</Info>}
      {m.rows!==undefined&&m.columns!==undefined&&<Info name="网格 行 × 列 × 层">{m.rows} × {m.columns} × {m.layers}</Info>}
      {m.maxNodes!==undefined&&<Info name="节点上限">{m.maxNodes.toLocaleString('zh-CN')}</Info>}
      {m.ports&&<Info name="端口">{m.ports.length}</Info>}
      {m.branches!==undefined&&<Info name="支路">{m.branches}</Info>}
      {m.stepSamples!==null&&m.stepSamples!==undefined&&<Info name="阶跃样本">{m.stepSamples}</Info>}
      {m.samples!==undefined&&<Info name="采样点">{m.samples.toLocaleString('zh-CN')}</Info>}
      {m.bandHz&&<Info name="频段">{m.bandHz.map(n=>fmt(n)).join(' ～ ')} Hz</Info>}
      {m.rbwHz!==undefined&&<Info name="分辨率带宽">{fmt(m.rbwHz)} Hz</Info>}
      {m.gridCells!==undefined&&<Info name="投影网格数">{m.gridCells.toLocaleString('zh-CN')}</Info>}
      {m.maxFrequencyHz!==undefined&&<Info name="最高频率">{fmt(m.maxFrequencyHz)} Hz</Info>}
      {m.maxTrianglesPerPath!==undefined&&<Info name="每路径单元上限">{m.maxTrianglesPerPath.toLocaleString('zh-CN')}</Info>}
      {bytes!==undefined&&<Info name={m.estimatedFftBytes?'FFT 内存':'预计内存'}>{fmt(bytes/(1<<20))} MiB</Info>}
      <Diagnostics items={m.diagnostics??[]}/>
    </div>:<p className="pcb-hint">{lab.state.edit?'工况已修改，运行前将重新核验资源和输入。':
      '使用工具栏载入 EKA，或对当前版图应用工况。也可重开归档目录查看完整结果。'}</p>}
    <small>演示采用工程假设。涉及实测精度时，请核对记录中的同板测量状态、适用条件和诊断。</small>
  </section>;
}

function Output({lab}:{lab:Lab}) {
  const {group,selected:b,compare:a}=lab;
  const other=b&&a&&a.runId!==b.runId&&!lab.reason&&lab.comparison?.comparable!==false?a.output:undefined;
  switch(group) {
    case 'replay':return <ReplayView lab={lab}/>;
    case 'buck':return <BuckView lab={lab} other={other as BuckOutput|undefined}/>;
    case 'load':return <LoadView lab={lab}/>;
    case 'thermal':return <ThermalView lab={lab} other={other as ThermalOutput|undefined}/>;
    case 'parasitics':return <ExtractionView lab={lab} other={other as ParasiticOutput|undefined}/>;
    case 'dpt':return <DptView lab={lab} other={other as DptOutput|undefined}/>;
    case 'pdn':return <ImpedanceView lab={lab} other={other as PdnOutput|undefined}/>;
    case 'emi':return <EmiView lab={lab} other={other as EmiOutput|undefined}/>;
  }
}

function Records({lab}:{lab:Lab}) {
  const {selected:b,compare:a,list}=lab;
  if (!b) return <div className="pcb-scroll">
    <div className="pcb-heading">运行记录</div>
    <small>完成分析后，此处将显示指标、诊断与归档位置。可载入历史记录或复算另一版进行 A/B 对照。</small>
    {lab.preview&&<>
      <div className="pcb-heading">已核验的输入</div>
      <small>版图摘要</small><code>{lab.preview.boardSha256}</code>
      <small>直流配置摘要</small><code>{lab.preview.studyDigest}</code>
    </>}
  </div>;
  const r=b.record;
  const result=lab.comparison;
  const reason=result&&!result.comparable?result.reasons.join('、')||'两版不可比':lab.reason;
  return <div className="pcb-scroll" data-testid="pcb-lab-record" data-id={b.runId}>
    <div className="pcb-heading">本次会话 · {list.length} 份记录</div>
    <label className="pcb-line"><span>B · 当前</span><select aria-label="当前记录" value={b.runId} disabled={lab.w.busy}
      data-testid="pcb-lab-current" onChange={e=>lab.restore(list.find(v=>v.runId===e.target.value)!)}>
      {list.map(v=><option key={v.runId} value={v.runId}>{v.runId.slice(0,8)} · {v.record.title}</option>)}
    </select></label>
    <label className="pcb-line"><span>A · 对照</span><select aria-label="对照记录" value={a?.runId??''} disabled={lab.w.busy}
      data-testid="pcb-lab-compare" onChange={e=>lab.patch({compare:e.target.value||undefined})}>
      <option value="">不对照</option>
      {list.filter(v=>v.runId!==b.runId).map(v=><option key={v.runId} value={v.runId}>{v.runId.slice(0,8)} · {v.record.title}</option>)}
    </select></label>
    {a&&<div className="pcb-row">
      <button data-testid="pcb-lab-check-pair" disabled={lab.w.busy} onClick={()=>void lab.compareRuns()}>核对 A/B</button>
      <button data-testid="pcb-lab-export" disabled={lab.w.busy} onClick={()=>void lab.compareRuns(true)}>导出对照报告</button>
    </div>}
    {result&&<div data-testid="pcb-lab-verdict" data-comparable={result.comparable}>
      {result.reasons.map((reason,i)=><p className="pcb-warning" key={i}>{reason}</p>)}
      {result.rows.map((v,i)=><details key={i}><summary>{v.title} · {v.verdict}</summary>
        <Info name="A">{fmt(v.a,7)} {v.unit}</Info><Info name="B">{fmt(v.b,7)} {v.unit}</Info>
        <Info name="差值">{fmt(v.delta,7)} {v.unit}</Info>
        {v.uncertainty!==null&&<Info name="末档差异合计">{fmt(v.uncertainty,7)} {v.unit}</Info>}
      </details>)}
      {result.bands.map((v,i)=><details key={i}><summary>{v.channel} · {fmt(v.fromHz)} ～ {fmt(v.toHz)} Hz</summary>
        <Info name="A 版峰值">{v.peakA==null||v.hzA==null?'未检出':fmt(v.peakA)+' dBµV · '+fmt(v.hzA)+' Hz'}</Info>
        <Info name="B 版峰值">{v.peakB==null||v.hzB==null?'未检出':fmt(v.peakB)+' dBµV · '+fmt(v.hzB)+' Hz'}</Info>
        <Info name="原峰处衰减 A−B">{v.atOldPeakDb==null?'无法判定':fmt(v.atOldPeakDb)+' dB'}</Info>
        <Info name="新增峰">{v.newPeaks.length?v.newPeaks.map(hz=>fmt(hz)).join('、')+' Hz':'未检出'}</Info>
      </details>)}
    </div>}
    {a&&!result&&(reason?<p className="pcb-warning" data-testid="pcb-lab-different">{reason}，不叠加曲线。</p>:
      <small data-testid="pcb-lab-matched">以下差值为 B 减 A，未判定变化是否超出数值误差。</small>)}
    <div className="pcb-heading">{r.title}</div>
    <Info name="数值检查" test="pcb-lab-converged">{r.converged?'通过':'未通过'}</Info>
    <Info name="实测依据">{r.measurements}</Info>
    <Info name="求解时间">{fmt(r.elapsedMs*1e-3)} s</Info>
    {r.peakWorkingSetBytes!==null&&<Info name="峰值工作集">{fmt(r.peakWorkingSetBytes/(1<<20))} MiB</Info>}
    {r.metrics.map((m,i)=>{
      const previous=!reason&&a?a.record.metrics.find(x=>x.key===m.key&&x.unit===m.unit):undefined;
      return <div className="pcb-lab-metric" key={i} data-metric={m.key}>
        <Info name={m.title} test={'pcb-lab-metric-'+m.key}>{fmt(m.value,7)} {m.unit}</Info>
        {previous&&<small>A {fmt(previous.value,6)} · Δ {fmt(m.value-previous.value,6)} {m.unit}</small>}
      </div>;
    })}
    <Diagnostics items={r.diagnostics}/>
    <div className="pcb-heading">归档与溯源</div>
    <small>运行目录 · 内含报告、输入和原始结果</small>
    <code data-testid="pcb-lab-path">{b.dir}</code>
    <details><summary>查看摘要和上游</summary>
      <small>运行编号</small><code>{b.runId}</code>
      <small>版图摘要</small><code>{r.boardSha256}</code>
      <small>直流配置摘要</small><code>{r.studyDigest}</code>
      <small>实验摘要</small><code>{r.inputDigest}</code>
      {r.parent&&<><small>上游铜损</small><code>{r.parent.runId}</code></>}
    </details>
  </div>;
}

function ExperimentPage({lab,available}:{lab:Lab;available:boolean}) {
  const {w,group,state,selected,c}=lab;
  const [raw,edit]=useState(false);
  const [pending,ask]=useState<'demo'|'history'>();
  const [planView,showPlan]=useState(false);
  const disabled=w.busy||!available;
  const invalid=!validNumbers(state.edit)||!validNumbers(state.mapping);
  const missing=state.copper&&!lab.attached.some(r=>r.runId===state.copper);
  const blocked=disabled||!lab.valid||!state.edit||invalid||raw;
  async function preview(preset?:string,demo=false) {
    if (await lab.plan(preset,undefined,demo)) showPlan(true);
  }
  async function replace(action:'demo'|'history') {
    ask(undefined);
    if (action==='demo') await preview(state.preset,true);
    else {await lab.open();showPlan(false);}
  }
  const confirm=(op:'demo'|'history')=>w.dirty?ask(op):void replace(op);
  return <>
    <div className="pcb-toolbar" aria-label="实验工况和运行控制">
      <div className="pcb-cluster">
        <select aria-label="分析工况" data-testid="pcb-lab-preset" disabled={disabled||raw} value={state.preset}
          onChange={e=>{lab.patch({preset:e.target.value,edit:undefined,preview:undefined,copper:undefined,temperature:undefined,emiSource:undefined});showPlan(true);}}>
          {presets[group].map(([id,name])=><option key={id} value={id}>{name}</option>)}
        </select>
        <button data-testid="pcb-lab-demo" disabled={disabled||raw} onClick={()=>confirm('demo')}>{group==='replay'?'载入 EKA 并选 L1':'载入 EKA'}</button>
        <button data-testid="pcb-lab-load" disabled={disabled||raw||!lab.valid} onClick={()=>void preview(state.preset)}>{group==='replay'?'选择 L1 记录':'应用到当前板'}</button>
      </div>
      <div className="pcb-cluster">
        <button disabled={blocked} data-testid="pcb-lab-plan" onClick={()=>void preview()}>核验工况</button>
        <button disabled={blocked||!!missing} className="pcb-primary" data-testid="pcb-lab-run" onClick={async()=>{await lab.run();showPlan(false);}}>
          {selected?'复算':'运行'}</button>
        {selected&&(group==='thermal'||group==='emi')&&<button data-testid="pcb-lab-3d"
          title="在整板中打开已归档的当前记录" disabled={disabled||raw||w.board?.sha256!==selected.board.sha256}
          onClick={()=>{lab.setOverlay(group==='thermal'?'heat':'emi');c.navigate('3d');}}>在 3D 整板查看</button>}
        {lab.transient&&!lab.transient.finished&&<button data-testid="pcb-lab-resume" disabled={blocked||!lab.canResume||!!missing}
          onClick={async()=>{await lab.run(true);showPlan(false);}}>从 {fmt(lab.transient.checkpointTimeS)} s 续算</button>}
        <button disabled={!w.busy} className="pcb-stop" data-testid="pcb-lab-cancel" onClick={w.cancel}>取消</button>
      </div>
      <button disabled={disabled||raw} data-testid="pcb-lab-open" onClick={()=>confirm('history')}>重开实验</button>
      <span className="pcb-filename" title={w.doc?.boardPath}>{w.doc?.name||'未打开版图'}</span>
    </div>
    {group==='replay'&&<div className="pcb-banner" data-testid="pcb-replay-label">{replayLabel}</div>}
    {pending&&<div className="pcb-banner pcb-warning">当前直流配置尚未保存。继续将替换该配置。
      <button onClick={()=>void replace(pending)}>继续打开</button><button onClick={()=>ask(undefined)}>保留配置</button>
    </div>}
    {w.frozen&&<div className="pcb-banner">正在查阅直流历史。
      <button disabled={w.busy} onClick={()=>{c.replay(null);c.navigate(group);}}>返回当前配置</button>
    </div>}
    {(!w.valid&&w.study||w.sourceChanged&&w.study)&&<div className="pcb-banner pcb-warning">请在直流页检查当前版图与数值字段。</div>}
    {missing&&<div className="pcb-banner pcb-warning">缺少上游铜损记录，请在直流页打开对应运行，或将热源改为仅器件损耗。</div>}
    {invalid&&<div className="pcb-banner pcb-warning">工况数值为空或格式无效，请修正后再运行。</div>}
    {w.diagnostic&&<div className="pcb-banner pcb-error" role="alert" data-testid="pcb-error" data-code={w.diagnostic.code}>
      {w.diagnostic.message}。{w.diagnostic.suggestion}
    </div>}
    {lab.transient&&!lab.transient.finished&&<div className="pcb-banner" data-testid="pcb-lab-paused">
      当前归档截止 {fmt(lab.transient.checkpointTimeS)} s。{lab.canResume?'续算将从该检查点推进到终点或下一个暂停时刻。':'恢复原始工况和铜损来源后可续算。'}
    </div>}
    {lab.stale&&<div className="pcb-banner pcb-warning" data-testid="pcb-lab-stale">
      当前设置与上次结果不同。显示的结果对应归档时的输入。
      <button disabled={w.busy||raw} onClick={()=>{lab.restore(selected!);showPlan(false);}}>恢复工况设置</button>
    </div>}
    <div className="pcb-layout pcb-lab">
      <aside className="pcb-panel"><div className="pcb-scroll">
        <div className="pcb-heading">{groupName[group]}<button data-testid="pcb-lab-raw" disabled={disabled||raw||!lab.valid} onClick={()=>edit(true)}>高级编辑</button></div>
        {state.edit||group==='replay'?<fieldset disabled={w.busy||raw||w.frozen}><Settings lab={lab}/></fieldset>
          :<small>先载入工况，再编辑边界条件与分析参数。</small>}
      </div></aside>
      <section className="pcb-stage">
        <div className="pcb-tabs">
          <button disabled={raw} data-testid="pcb-lab-view-plan" aria-pressed={!raw&&(planView||!selected)} onClick={()=>showPlan(true)}>工况与规模</button>
          <button disabled={raw||!selected} data-testid="pcb-lab-view-results" aria-pressed={!raw&&!planView&&!!selected} onClick={()=>showPlan(false)}>结果与曲线</button>
        </div>
        {raw?<RawEditor lab={lab} close={()=>{edit(false);showPlan(true);}}/>:
          <div className="pcb-lab-canvas" key={(planView?'plan':'run')+selected?.runId}>
            {selected&&!planView?<Output lab={lab}/>:<Preview lab={lab}/>}
          </div>}
      </section>
      <aside className="pcb-panel pcb-right"><Records lab={lab}/></aside>
    </div>
    <footer className="pcb-status">
      <span role="status" data-testid="pcb-status" title={w.status}>{available?w.status:'请在 DDEAsim 桌面应用中使用多物理分析'}</span>
      {w.busy&&<progress value={w.fraction} max={1} aria-label="作业进度"/>}
      <span>原始版图只读 · 结果按运行编号归档</span>
    </footer>
  </>;
}

export const pcbExtensions:readonly PcbExtension[]=(Object.keys(groupName) as Group[]).map(id=>({
  id,title:groupName[id],render:({lab,available})=><ExperimentPage key={id} lab={lab} available={available}/>,
}));
