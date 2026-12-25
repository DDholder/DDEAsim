import { useState } from 'react';
import { defaultMap, replayLabel, type WindowMap } from './experiment.js';
import type { EmiSettings, Experiment, Parameters, PdnSettings, Pulse, ThermalSettings } from './experiment.js';
import type { Lab } from './lab.js';
import { fmt, type Point } from './model.js';
import { Scalar } from './Setup.js';
import { Info } from './Results.js';

type NumericKey<T>={[K in keyof T]: T[K] extends number|null?K:never}[keyof T]&string;
interface Form<T> {value:T;set:(v:T)=>void}

function fields<T extends object>({value,set}:Form<T>,prefix:string) {
  return (key:NumericKey<T>,label:string,scale=1)=>{
    const n=value[key] as number|null;
    return n===null?null:<Scalar key={prefix+key} label={label} test={'lab-'+prefix+key}
      value={n} scale={scale} onChange={x=>set({...value,[key]:x})}/>;
  };
}
function Pair({value,set,label,test,scale=1}:Form<Point>&{label:[string,string];test:string;scale?:number}) {
  return <>{label.map((l,i)=><Scalar key={i} label={l} value={value[i]} scale={scale} test={'lab-'+test+i}
    onChange={x=>set(i?[value[0],x]:[x,value[1]])}/>)}</>;
}

function ThermalSettingsForm({value:s,set,lab}:Form<ThermalSettings>&{lab:Lab}) {
  const number=fields({value:s,set},'');
  const t=s.transient;
  const change=(v:typeof t)=>set({...s,transient:v});
  const step=t?fields({value:t,set:change},''):undefined;
  return <>
    <div className="pcb-heading">热源与边界</div>
    <label className="pcb-line"><span>铜损来源</span>
      <select value={lab.state.copper??''} data-testid="pcb-lab-copper" onChange={e=>lab.patch({copper:e.target.value||undefined})}>
        <option value="">仅器件损耗</option>
        {lab.attached.map(r=><option key={r.runId} value={r.runId}>{r.runId.slice(0,8)} · {r.record.study.paths[0]?.name}</option>)}
        {lab.state.copper&&!lab.attached.some(r=>r.runId===lab.state.copper)&&
          <option value={lab.state.copper}>缺少上游 · {lab.state.copper.slice(0,8)}</option>}
      </select>
    </label>
    {!lab.attached.length&&<small>如需加入铜损，请在直流页打开或生成与当前输入一致的收敛记录。</small>}
    {number('ambientC','环境温度 ℃')}
    {number('thresholdC','超温阈值 ℃')}
    <small>表面对流系数 · W/(m²·K)</small>
    {number('topHWpm2k','顶面')}{number('bottomHWpm2k','底面')}{number('sideHWpm2k','板边')}
    {t&&step&&<>
      <div className="pcb-heading">瞬态热</div>
      <label className="pcb-check"><input type="checkbox" checked={t.feedback}
        data-testid="pcb-lab-feedback" onChange={e=>change({...t,feedback:e.target.checked})}/>启用电热双向反馈</label>
      {step('initialC','初温 ℃')}{step('referenceLoadA','参考电流 A')}{step('referenceTemperatureC','参考温度 ℃')}
      {step('maxStepS','最大步长 s')}{step('minStepS','最小步长 s')}{step('toleranceK','容差 K')}
      {step('relaxation','松弛系数')}{step('maxIterations','迭代上限')}
      {step('copperCoefficientPerK','铜温度系数 /K')}
      {t.windows.map((v,i)=>{
        const n=fields({value:v,set:item=>change({...t,windows:t.windows.map((w,j)=>j===i?item:w)})},'window-'+i+'-');
        return <details key={i}><summary>{fmt(v.startS)} ～ {fmt(v.endS)} s · {fmt(v.loadA)} A</summary>
          {n('startS','开始 s')}{n('endS','结束 s')}{n('loadA','负载 A')}{n('ambientC','环境 ℃')}
        </details>;
      })}
      <label className="pcb-check"><input data-testid="pcb-lab-checkpoint" type="checkbox" checked={s.continuation?.stopS!=null}
        onChange={e=>set({...s,continuation:e.target.checked?{stopS:60}:undefined})}/>在指定时刻保存检查点</label>
      {s.continuation?.stopS!=null&&<Scalar label="停止时刻 s" test="lab-stopS" value={s.continuation.stopS}
        onChange={stopS=>set({...s,continuation:{stopS}})}/>}
      <small>归档时刻 · {t.frameTimesS.map(t=>fmt(t)).join('、')||'无'} s</small>
    </>}
    <div className="pcb-heading">网格与热物性</div>
    {number('edgeM','初始边长 mm',1e3)}{number('levels','加密档数')}{number('maxNodes','节点上限')}
    {number('maskThicknessM','阻焊厚度 µm',1e6)}
    {(['copper','dielectric','mask'] as const).map((k,i)=>{
      const m=s[k];
      const n=fields({value:m,set:v=>set({...s,[k]:v})},k+'-');
      return <details key={k}><summary>{['铜箔','基材','阻焊层'][i]}</summary><small>{m.source} · {m.rangeC.join(' ～ ')} ℃</small>
        {n('inPlaneWpmk','面内 W/(m·K)')}{n('throughWpmk','厚向 W/(m·K)')}
        {n('densityKgpm3','密度 kg/m³')}{n('specificHeatJpkgk','比热 J/(kg·K)')}
      </details>;
    })}
    <div className="pcb-heading">器件热路 · {s.devices.length} 个</div>
    {s.devices.map((d,i)=>{
      const update=(v:typeof d)=>set({...s,devices:s.devices.map((a,j)=>i===j?v:a)});
      const n=fields({value:d,set:update},d.reference+'-');
      const p=d.package?fields({value:d.package,set:v=>update({...d,package:v})},d.reference+'-'):undefined;
      return <details key={i}><summary>{d.reference} · {d.layer} · {fmt(d.powerW)} W</summary><small>{d.source}</small>
        {n('powerW','参考损耗 W')}{n('coefficientPerK','温度系数 /K')}
        {p&&<>{p('caseBoardKpw','壳板热阻 K/W')}{p('junctionCaseKpw','结壳热阻 K/W')}{p('caseJpk','壳热容 J/K')}
          {p('junctionJpk','结热容 J/K')}{p('fixedCaseC','固定壳温 ℃')}{p('caseAmbientKpw','壳至环境 K/W')}</>}
      </details>;
    })}
  </>;
}
function ParametersForm({value:p,set}:Form<Parameters>) {
  const n=fields({value:p,set},'');
  const mesh=fields({value:p.mesh,set:v=>set({...p,mesh:v})},'mesh-');
  return <>
    <div className="pcb-heading">准静态提取</div>
    <Info name="参考网络">{p.referenceNet}</Info>
    {n('referenceOhm','参考阻抗 Ω')}{n('relativePermittivity','相对介电常数')}{n('lossTangent','损耗角正切')}
    <label className="pcb-check"><input type="checkbox" data-testid="pcb-skin" checked={p.skinEffect}
      onChange={e=>set({...p,skinEffect:e.target.checked})}/>频变集肤支路</label>
    <small>{p.dielectricSource}</small>
    {mesh('edgeM','初始边长 mm',1e3)}{mesh('levels','加密档数')}{mesh('maxTriangles','三角形上限')}
    <Info name="扫频点数">{p.frequenciesHz.length}</Info>
    <Info name="频率 Hz">{fmt(p.frequenciesHz[0])} ～ {fmt(p.frequenciesHz.at(-1)!)}</Info>
    <div className="pcb-heading">导体接触组</div>
    {p.conductors.map((v,i)=><details key={i}><summary>{v.name} · {v.net}</summary>
      {[v.inlet,v.outlet].map((group,k)=><div key={k}><strong>{k?'流出':'注入'}</strong>
        {group.map((c,j)=><small key={j} title={c.id??''}>{c.reference}.{c.pin} · {c.layer} · {c.id?.slice(0,8)}</small>)}
      </div>)}
    </details>)}
  </>;
}

function PulseForm({value:p,set}:Form<Pulse>) {
  const n=fields({value:p,set},'');
  return <>
    <div className="pcb-heading">双脉冲工况</div>
    {n('busV','母线 V')}{n('gateV','驱动 V')}{n('temperatureC','温度 ℃')}
    {n('loadH','负载电感 µH',1e6)}{n('loadOhm','负载电阻 mΩ',1e3)}{n('shuntOhm','采样电阻 mΩ',1e3)}
    {n('firstS','第一脉冲 µs',1e6)}{n('gapS','间隔 µs',1e6)}{n('secondS','第二脉冲 µs',1e6)}
    {n('riseS','上升沿 ns',1e9)}{n('fallS','下降沿 ns',1e9)}{n('stepS','初始步长 ns',1e9)}
    <details><summary>积分窗与手工寄生</summary>
      {n('beforeS','触发前 ns',1e9)}{n('afterS','触发后 ns',1e9)}
      {n('manualLoopH','回路电感 nH',1e9)}{n('manualLoopOhm','回路电阻 mΩ',1e3)}{n('manualPadF','焊盘电容 pF',1e12)}
    </details>
    {(['highSide','lowSide'] as const).map((k,i)=><details key={k}>
      <summary>{i?'低侧':'高侧'} · {p[k].name}</summary><small>{p[k].source}</small>
      {fields({value:p[k],set:v=>set({...p,[k]:v})},k+'-')('gateOhm','栅电阻 Ω')}
    </details>)}
  </>;
}

function EmiForm({value:s,set,lab}:Form<EmiSettings>&{lab:Lab}) {
  const r=s.receiver;
  const setReceiver=(v:typeof r)=>set({...s,receiver:v});
  const n=fields({value:r,set:setReceiver},'');
  const f=fields({value:s.fixture,set:v=>set({...s,fixture:v})},'');
  const filter=s.filter?fields({value:s.filter,set:v=>set({...s,filter:v})},''):undefined;
  const buck=s.excitation.type==='buck'?fields({value:s.excitation,set:v=>set({...s,excitation:v})},''):undefined;
  return <>
    <div className="pcb-heading">双线激励来源</div>
    {s.excitation.type==='buck'?<>
      <select value={lab.state.emiSource??''} data-testid="pcb-emi-source" aria-label="同步激励来源" className="pcb-emi-source"
        onChange={e=>lab.patch({emiSource:e.target.value||undefined,preview:undefined})}>
        <option value="">本页的双相激励参数</option>
        {lab.drives.map(r=><option key={r.runId} value={r.runId}>{r.record.title} · {r.runId.slice(0,8)}</option>)}
      </select>
      <small>{lab.state.emiSource?'使用 24 V、每相 1 A 的理想双相记录，两线共用原采样时钟。':
        '默认预设总电流为 8 A。可在双相联算页先运行开环工况，切换为已提交的激励。'}</small>
    </>:<small>{s.excitation.type==='currents'?'已冻结的双线电流':'已冻结的同步测量电压'} · 保持原采样频率。若需更换激励，请重新应用预设。</small>}
    <small>仅在采样率允许的频段内读取，不外推到奈奎斯特频率以上。</small>
    <div className="pcb-heading">扫频接收机</div>
    <label className="pcb-line"><span>检波器</span><select data-testid="pcb-lab-detector" value={r.detector}
      onChange={e=>setReceiver({...r,detector:e.target.value as typeof r.detector})}>
      <option value="peak">峰值</option><option value="average">平均值</option>
    </select></label>
    <Pair label={['下限 kHz','上限 kHz']} value={r.bandHz} set={v=>setReceiver({...r,bandHz:v})} scale={1e-3} test="band"/>
    {n('rbwHz','RBW kHz',1e-3)}{n('stepHz','步进 kHz',1e-3)}{n('dwellS','驻留 ms',1e3)}
    {n('noiseFloorDbuv','底噪 dBµV')}
    <label className="pcb-line"><span>FFT 预览窗</span><select value={r.previewWindow}
      onChange={e=>setReceiver({...r,previewWindow:e.target.value as typeof r.previewWindow})}>
      <option value="hann">汉宁窗</option><option value="rectangular">矩形窗</option>
    </select></label>
    <details><summary>双线修正与时延</summary>
      <Pair label={['正线 dB','负线 dB']} value={r.correctionDb} set={v=>setReceiver({...r,correctionDb:v})} test="correction"/>
      <Pair label={['正线 ns','负线 ns']} value={r.delayS} set={v=>setReceiver({...r,delayS:v})} scale={1e9} test="delay"/>
    </details>
    <div className="pcb-heading">激励与人工电源网络</div>
    <small>{s.source}</small>
    <fieldset disabled={!!lab.state.emiSource||s.excitation.type!=='buck'}>
    {fields({value:s,set},'')('sampleHz','采样率 MHz',1e-6)}
    {buck&&<>{buck('frequencyHz','开关频率 kHz',1e-3)}{buck('duty','占空比 %',100)}{buck('edgeS','边沿 ns',1e9)}
      {buck('ripplePpA','纹波峰峰值 A')}{buck('samples','样本数')}</>}
    </fieldset>
    <details><summary>{s.fixture.name}</summary><small>{s.fixture.pads.join(' / ')} · {s.fixture.calibrationPlane}</small>
      {f('feedH','馈电电感 µH',1e6)}{f('couplingF','耦合电容 nF',1e9)}{f('terminationOhm','终端 Ω')}
      {f('cableLengthM','线缆长度 m')}{f('returnOhm','回流电阻 Ω')}{f('returnH','回流电感 nH',1e9)}
    </details>
    <div className="pcb-heading">外置滤波器</div>
    {filter?<>{filter('seriesOhm','串联电阻 mΩ',1e3)}{filter('seriesH','串联电感 µH',1e6)}
      {filter('mutualH','互感 µH',1e6)}{filter('acrossF','跨线电容 µF',1e6)}{filter('toGroundF','对地电容 pF',1e12)}
      {filter('loadA','负载 A')}{filter('maxDropV','压降上限 mV',1e3)}
    </>:<small>当前未连接外置滤波器。可切换到滤波工况后复算。</small>}
  </>;
}

function PdnForm({value:p,set}:Form<PdnSettings>) {
  const n=fields({value:p,set},'');
  const t=p.step?fields({value:p.step,set:v=>set({...p,step:v})},''):undefined;
  return <>
    <div className="pcb-heading">{p.rail} · {p.referencePlane}</div>
    {n('pointsPerDecade','每十倍频点数')}{n('biasV','偏置 V')}{n('temperatureC','温度 ℃')}{n('maxCost','成本上限')}
    {p.targets.map((target,i)=>{
      const x=fields({value:target,set:v=>set({...p,targets:p.targets.map((a,j)=>i===j?v:a)})},'target-'+i+'-');
      return <details key={i}><summary>目标 · {target.frequencyHz.join(' ～ ')} Hz</summary>
        {x('allowedV','允许跌落 mV',1e3)}{x('deltaA','负载变化 A')}
      </details>;
    })}
    {t&&<>{t('deltaA','阶跃幅度 A')}{t('riseS','上升时间 µs',1e6)}{t('tickS','步长 µs',1e6)}{t('samples','样本数')}</>}
  </>;
}

type Extraction=Extract<Experiment,{kind:'parasitics'}>['settings'];
function ExtractionForm({value:x,set}:Form<Extraction>) {
  return <>
    {x.c103OffsetM?<fieldset disabled={!!x.frozenModel}><div className="pcb-heading">C103 派生布局</div>
      <Pair label={['X 偏移 mm','Y 偏移 mm']} value={x.c103OffsetM} scale={1e3} test="offset" set={v=>set({...x,c103OffsetM:v})}/>
      <small>仅修改本次求解的布局副本。点击焊盘时定位到原版图。</small></fieldset>:<Info name="C103 位置">原始版图</Info>}
    {x.frozenModel&&<><small>已锁定三档提取结果。修改提取参数前，请切换到完整版工况。</small><code>{x.frozenModel}</code></>}
    <fieldset disabled={!!x.frozenModel}><ParametersForm value={x.parameters} set={p=>set({...x,parameters:p})}/></fieldset>
  </>;
}

export function Settings({lab}:{lab:Lab}) {
  const e=lab.state.edit;
  if (lab.group==='replay') {
    const c=e?.kind==='replay'?e.settings.committed:undefined;
    const map=lab.state.mapping??c?.mapping??defaultMap;
    const update=(mapping:WindowMap)=>lab.patch({mapping,edit:undefined,preview:undefined});
    const fieldsList=['highDrive','lowDrive','busNode','switchNode','outputNode','referenceNode','loadInductor'] as const;
    const n=fields({value:map,set:update},'');
    return <>
      <p>{replayLabel}</p>
      <div className="pcb-heading">L1 通道映射<button onClick={()=>update(defaultMap)}>恢复示例</button></div>
      <small>起止为已提交的帧序号，包含两端。调整映射后重新选择 L1 运行目录。</small>
      {n('startCommit','起始提交')}{n('endCommit','结束提交')}
      {fieldsList.map((k,i)=><label className="pcb-line" key={k}>
        <span>{['高侧驱动','低侧驱动','母线节点','开关节点','输出节点','参考节点','负载电感'][i]}</span>
        <input value={map[k]} data-testid={'pcb-map-'+k} onChange={event=>update({...map,[k]:event.target.value})}/>
      </label>)}
      {c&&<><div className="pcb-heading">已提交的 L1 窗口</div>
        <Info name="电感">{fmt(c.loadH*1e6)} µH</Info>
        <Info name="输入">{fmt(c.window.initial.busV)} V</Info>
        <Info name="初始电流">{fmt(c.window.initial.loadA)} A</Info>
        <small>来源运行编号</small><code>{c.runId}</code>
        <small>窗口摘要</small><code>{c.windowDigest}</code>
      </>}
    </>;
  }
  if (!e) return null;
  switch(e.kind) {
    case 'buck':{
      const {settings:s}=e;
      const n=fields({value:s,set:settings=>lab.setEdit({...e,settings})},'');
      return <>
        <div className="pcb-heading">{s.closedLoop?'闭环采样与调制':'双相开环'}</div>
        <small>24 V 输入 · 6 Ω 负载 · 双相交错 180°</small>
        {n('cycles','完整周期数')}
        {s.closedLoop&&<>{n('groundOffsetV','地偏移 mV',1e3)}{n('maxOrder','最大阶次')}</>}
        <small>{s.closedLoop?'闭环使用输出低频降阶模型。地偏移范围为 ±100 mV。':'分流回路按理想短路处理，电感电流以开关节点流向输出为正。'}</small>
        <div className="pcb-heading">原始版图定位</div>
        <div className="pcb-row">{['Q101','Q102','Q201','Q202','L101','L201','J4'].map(id=>
          <button key={id} data-testid={'pcb-buck-locate-'+id} onClick={()=>lab.c.locate(id)}>{id}</button>)}</div>
      </>;
    }
    case 'load':return <>
      <div className="pcb-heading">冻结的整机实测表</div>
      <p>仅使用 18 个工作点辨识静态模型，预留第 12、21、23 行独立核对。</p>
      <small>空载只核对输入功率。整机负载数据无法单独验证局部铜损、温升和高频开关应力。</small>
      <small>CSV 摘要</small><code>{e.settings.csvDigest}</code>
    </>;
    case 'thermal':return <ThermalSettingsForm lab={lab} value={e.settings} set={settings=>lab.setEdit({...e,settings})}/>;
    case 'emi':return <EmiForm lab={lab} value={e.settings} set={settings=>lab.setEdit({...e,settings})}/>;
    case 'parasitics':return <ExtractionForm value={e.settings} set={settings=>lab.setEdit({...e,settings})}/>;
    case 'dpt':return <>
      <PulseForm value={e.settings.pulse} set={pulse=>lab.setEdit({...e,settings:{...e.settings,pulse}})}/>
      <ExtractionForm value={e.settings.extraction} set={extraction=>lab.setEdit({...e,settings:{...e.settings,extraction}})}/>
    </>;
    case 'output':return <>
      <div className="pcb-heading">输出去耦</div>
      <label className="pcb-line"><span>工作温度</span>
        <select value={lab.state.temperature??e.settings.temperature?.runId??''} data-testid="pcb-pdn-temperature"
          onChange={event=>{
            const {temperature:_,...settings}=e.settings;
            lab.patch({temperature:event.target.value||undefined,edit:{...e,settings},preview:undefined});
          }}>
          <option value="">冷态 · 20 ℃</option>
          {lab.sources.map(r=><option key={r.runId} value={r.runId}>{r.record.title} · {r.runId.slice(0,8)}</option>)}
          {e.settings.temperature&&!lab.sources.some(r=>r.runId===e.settings.temperature!.runId)&&
            <option value={e.settings.temperature.runId}>已冻结 · {fmt(e.settings.temperature.meanC)} ℃</option>}
        </select>
      </label>
      {e.settings.temperature?<><Info name="整板等效铜温">{fmt(e.settings.temperature.meanC)} ℃</Info>
        <Info name="来源时刻">{e.settings.temperature.timeS==null?'稳态':fmt(e.settings.temperature.timeS)+' s'}</Info></>:
        <small>可选用同一基础配置下已完成的热场。按铜面积加权全板均温，忽略局部温差。</small>}
      <label className="pcb-check"><input type="checkbox" data-testid="pcb-lab-c106" checked={e.settings.includeC106}
        onChange={event=>lab.setEdit({...e,settings:{...e.settings,includeC106:event.target.checked}})}/>安装 C106</label>
      <small>以版图提取的输出路径和安装参数计算负载端阻抗与阶跃响应。</small>
      {e.settings.frozenModel&&<><small>已锁定三档提取结果，可修改 C106 安装状态。</small><code>{e.settings.frozenModel}</code></>}
      <fieldset disabled={!!e.settings.frozenModel}>
        <ParametersForm value={e.settings.parameters} set={parameters=>lab.setEdit({...e,settings:{...e.settings,parameters}})}/>
      </fieldset>
    </>;
    case 'pdn':return <PdnForm value={e.settings} set={settings=>lab.setEdit({...e,settings})}/>;
  }
}

export function RawEditor({lab,close}:{lab:Lab;close:()=>void}) {
  const [value,set]=useState(()=>JSON.stringify(lab.state.edit??{},null,2));
  const [error,warn]=useState('');
  async function apply() {
    let data:unknown;
    try {data=JSON.parse(value);} catch {warn('JSON 语法错误，请检查引号、括号与逗号。');return;}
    if (typeof data!=='object'||!data) {warn('请输入完整的工况对象。');return;}
    warn('');
    if (await lab.plan(undefined,data)) close();
  }
  return <section className="pcb-raw">
    <div className="pcb-heading">高级工况编辑 · JSON</div>
    <small>使用归档 experiment.json 的格式和单位。通过宿主核验后替换表单，未应用的修改将随关闭丢弃。</small>
    <textarea aria-label="工况 JSON" data-testid="pcb-lab-json" spellCheck={false} value={value}
      disabled={lab.w.busy} onChange={e=>set(e.target.value)}/>
    {error&&<p className="pcb-error" role="alert">{error}</p>}
    <div className="pcb-row">
      <button className="pcb-primary" disabled={lab.w.busy||!lab.valid} data-testid="pcb-lab-apply" onClick={()=>void apply()}>核验并应用</button>
      <button disabled={lab.w.busy} onClick={close}>放弃编辑</button>
    </div>
  </section>;
}
