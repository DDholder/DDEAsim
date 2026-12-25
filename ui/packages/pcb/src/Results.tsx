import { useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import { fmt, levelName, mm, pathLabel } from './model.js';
import type { Analysis, Board, Comparison, Delta, Diagnostic, Snapshot, Via } from './model.js';
import { quantities, type Fields, type Quantity } from './fields.js';
import type { Selection } from './geometry.js';
import { Scalar } from './Setup.js';

export type Panel='info'|'results'|'vias'|'history'|'compare'|'diagnostics';
export function Info({name,children,test}:{name:string;children:ReactNode;test?:string}) {
  return <div className="pcb-stat"><span>{name}</span><b data-testid={test}>{children}</b></div>;
}
export function runLabel(run:Snapshot) {
  return run.record.study.paths.map(p=>p.name).join(' + ')+' · '+run.runId.slice(0,8);
}

export function Observation({board,selection,fields,quantity,threshold,setThreshold,summary,
    hotspot,reference,onLocate,locateSource,setPort,material}:{
  board:Board;selection?:Selection;fields?:Fields;quantity?:Quantity;
  threshold?:number;setThreshold(n?:number):void;summary?:ReturnType<Fields['summary']>;
  hotspot():void;reference?:string;onLocate(id:string):void;locateSource(i:number):void;
  setPort?:(target:'inlet'|'outlet',i:number)=>void;material?():void;
}) {
  const i=selection?.cell;
  const shape=selection?.copper!==undefined?board.copper[selection.copper]:undefined;
  const hole=selection?.hole!==undefined?board.holes[selection.hole]:undefined;
  const pad=shape?.pad;
  const units=quantity && quantities[quantity][1];
  const kind:Record<string,string>={pad:'焊盘',via:'过孔',fill:'实填铜面',segment:'走线',arc:'圆弧',bridge:'铜桥',strip:'铜条'};
  return <>
    {fields && summary && quantity && <div className="pcb-group">
      <div className="pcb-heading">当前层 · {quantities[quantity][0]}</div>
      {summary.peak<0?<p>当前层没有该路径的场量，请切换图层。</p>:<>
        <Info name="最小值">{fmt(summary.min)} {units}</Info>
        <Info name="最大值" test="pcb-maximum">{fmt(summary.max)} {units}</Info>
        <button data-testid="pcb-hotspot" onClick={hotspot}>定位峰值单元</button>
        <Scalar label={'阈值 '+units} test="threshold" value={threshold} onChange={setThreshold} clear={()=>setThreshold()} placeholder="未设置"/>
        {Number.isFinite(threshold) && <Info name="超阈值面积" test="pcb-over">{fmt(summary.area)} mm²</Info>}
        <small>按原始单元面积统计。电位取三顶点平均值，电流密度显示矢量模。</small>
      </>}
    </div>}
    <div className="pcb-heading">对象与读数</div>
    {!selection && <p>在画布上点选焊盘、过孔或结果单元。滚轮缩放，按住拖动可平移。</p>}
    {selection && <>
      <Info name="板坐标" test="pcb-coordinate">{mm(selection.at)}</Info>
      <Info name="对象">{shape?(kind[shape.kind]??'铜对象'):hole?'钻孔':i!==undefined?'场单元':'空白区域'}</Info>
      {(shape||hole) && <>
        <Info name="网络" test="pcb-object-net">{(shape??hole)?.net||'无网络'}</Info>
        <Info name="原始 ID" test="pcb-object-id">{(shape??hole)?.id}</Info>
      </>}
      {pad && <>
        <Info name="焊盘" test="pcb-object-pad">{pad.reference}.{pad.pin}</Info>
        <Info name="原理图实例" test="pcb-object-instance">{pad.schematicPath||'未提供'}</Info>
        {setPort && <div className="pcb-row">
          <button data-testid="pcb-bind-inlet" onClick={()=>setPort('inlet',selection.copper!)}>设为注入端</button>
          <button data-testid="pcb-bind-outlet" onClick={()=>setPort('outlet',selection.copper!)}>设为流出端</button>
        </div>}
        {reference?<button data-testid="pcb-to-schematic" onClick={()=>onLocate(reference)}>定位到电路 · {reference}</button>
          :<small>当前电路中没有唯一匹配的位号。</small>}
      </>}
      {hole && <>
        <Info name="孔径">{fmt(hole.diameterM*1e3)} mm</Info>
        <Info name="层对">{hole.layers.map(n=>board.layers[n]?.name).join(' → ')}</Info>
        <Info name="孔壁">{hole.plated?'金属化':'非金属化'}</Info>
        {material&&hole.plated && <button data-testid="pcb-via-edit" onClick={material}>设置单孔镀层</button>}
      </>}
    </>}
    {fields && i!==undefined && i<fields.count && <>
      <div className="pcb-heading">单元 {i+1}</div>
      <Info name="平均电位" test="pcb-cell-voltage">{fmt(fields.value(i,'voltage'),7)} mV</Info>
      <Info name="电流密度" test="pcb-cell-current">{fmt(fields.value(i,'current'))} A/mm²</Info>
      <Info name="分量 X / Y">{fields.vector(i).map(n=>fmt(n)).join(' / ')} A/mm²</Info>
      <Info name="面损耗" test="pcb-cell-loss">{fmt(fields.value(i,'loss'))} W/mm²</Info>
      <Info name="中心">{mm(fields.center(i))}</Info>
      <div className="pcb-heading">原始铜对象</div>
      {fields.sources[i].map(k=><button key={k} type="button" className="pcb-id" onClick={()=>locateSource(k)}>
        {board.copper[k]?.net} · {board.copper[k]?.id}
      </button>)}
    </>}
    <div className="pcb-heading">只读版图</div>
    <Info name="格式">{board.version}</Info>
    <Info name="封装 / 铜区">{board.footprints} / {board.zones}</Info>
    <Info name="铜层 / 钻孔">{board.layers.length} / {board.holes.length}</Info>
    <Info name="标称板厚">{board.thicknessM===null?'未提供':fmt(board.thicknessM*1e3)+' mm'}</Info>
    <details className="pcb-details"><summary>源板摘要</summary><code>{board.sha256}</code></details>
  </>;
}

export function ResultTable({run,index,level,readCut,query}:{run:Snapshot;index:number;level:number;readCut():void;query?:number}) {
  const r=run.record, p=r.paths[index], a=p.levels[level], s=a.solution, m=a.stats;
  return <>
    <div className="pcb-heading">路径 {index+1} · {levelName(level,p.levels.length)}</div>
    <small>{pathLabel(r.study.paths[index])}</small>
    <Info name="压降" test="pcb-voltage">{fmt(s.voltageDropV*1e3,9)} mV</Info>
    <Info name="等效电阻" test="pcb-resistance">{fmt(s.resistanceOhm*1e3,9)} mΩ</Info>
    <Info name="总铜损" test="pcb-loss">{fmt(s.copperLossW,9)} W</Info>
    <Info name="流入 / 流出">{fmt(s.inletCurrentA)} / {fmt(s.outletCurrentA)} A</Info>
    <Info name="端口功率">{fmt(s.portPowerW,9)} W</Info>
    {r.paths.length>1 && <>
      <div className="pcb-heading">两段合计</div>
      <Info name="选段压降">{fmt(r.paths.reduce((sum,v)=>sum+v.levels[level].solution.voltageDropV,0)*1e3,9)} mV</Info>
      <Info name="选段铜损">{fmt(r.paths.reduce((sum,v)=>sum+v.levels[level].solution.copperLossW,0),9)} W</Info>
      <small>各路径使用独立电位参考。</small>
    </>}
    <div className="pcb-heading">分层损耗</div>
    {Object.entries(s.layerLossesW).map(([k,v])=><Info key={k} name={r.layers[Number(k)]?.name??k}>{fmt(v*1e3,8)} mW</Info>)}
    <Info name="孔段损耗">{fmt(s.vias.reduce((v,h)=>v+h.lossW,0)*1e3,8)} mW</Info>
    <div className="pcb-heading">测点与截面</div>
    {a.probeV.map((v,i)=><Info key={'p'+i} name={'测点 '+(i+1)}>{fmt(v*1e3,8)} mV</Info>)}
    {a.sectionApm2.map((v,i)=><Info key={'s'+i} name={'截面 '+(i+1)} test={'pcb-section-'+i}>{fmt(v*1e-6,6)} A/mm²</Info>)}
    <button data-testid="pcb-section-query" onClick={readCut}>划线查询截面均值</button>
    {query!==undefined && <Info name="法向均值" test="pcb-query-result">{fmt(query*1e-6,6)} A/mm²</Info>}
    <div className="pcb-heading">数值与收敛</div>
    <Info name="相对残差">{fmt(s.residual)}</Info>
    <Info name="电流误差">{fmt(s.currentError)}</Info>
    <Info name="功率误差">{fmt(s.powerError)}</Info>
    <Info name="单元 / 节点">{m.triangles} / {m.nodes}</Info>
    <Info name="未知量 / 迭代">{s.unknowns} / {s.iterations}</Info>
    <Info name="最大边长">{fmt(m.maxEdgeM*1e3)} mm</Info>
    <Info name="最小质量">{fmt(m.minQuality)}</Info>
    <Info name="导体面积">{fmt(m.areaM2*1e6)} mm²</Info>
    {p.changes.map((c,i)=><div className="pcb-stack" key={i}>
      <strong>{levelName(i,3)} → {levelName(i+1,3)} · {c.passed?'满足门限':'超出门限'}</strong>
      <Info name="压降变化">{fmt(c.voltageChange*1e6)} µV</Info>
      <Info name="铜损变化">{fmt(c.lossChange*1e6)} µW</Info>
      {c.diagnostics.map((d,k)=><p key={k}>{d.message}</p>)}
    </div>)}
    <RecordMeta run={run}/>
  </>;
}

function RecordMeta({run}:{run:Snapshot}) {
  const r=run.record;
  return <div className="pcb-meta">
    <div className="pcb-heading">归档记录</div>
    <Info name="耗时">{fmt(r.elapsedMs/1000)} s</Info>
    <Info name="进程峰值">{r.peakWorkingSetBytes===null?'未记录':fmt(r.peakWorkingSetBytes/2**20,2)+' MiB'}</Info>
    <Info name="运行 ID" test="pcb-run-id">{run.runId}</Info>
    <Info name="输入摘要" test="pcb-digest">{r.inputDigest}</Info>
    <small>在以下目录查看报告、端口表、过孔表和分层损耗表。</small>
    <code data-testid="pcb-run-dir">{run.dir}</code>
    <small>原始输入与本次分析结果一起保存，可复制以下命令在运行目录复算。</small>
    <code>ddea pcb run study.json --out &lt;新目录&gt;</code>
  </div>;
}

export function ViaTable({board,analysis,select,selected}:{board:Board;analysis:Analysis;select(h:Via):void;selected?:Selection}) {
  const [sort,order]=useState<'currentA'|'lossW'|'resistanceOhm'>('currentA');
  const [query,filter]=useState('');
  const holes=useMemo(()=>new Map(board.holes.map(h=>[h.id,h])),[board]);
  const rows=useMemo(()=>analysis.solution.vias.filter(v=>{
    const h=holes.get(v.id);
    return !query||[v.id,h?.net,h&&mm(h.center)].join(' ').toLowerCase().includes(query.toLowerCase().trim());
  }).sort((a,b)=>Math.abs(b[sort])-Math.abs(a[sort])),[analysis,holes,sort,query]);
  return <>
    <div className="pcb-heading">金属化孔段 · {rows.length}</div>
    <small>顶层流向底层为正，按所选量绝对值降序排列。点击对应行定位到上层。</small>
    <input type="search" placeholder="孔 ID、网络、坐标" aria-label="查找孔段" data-testid="pcb-via-filter" value={query} onChange={e=>filter(e.target.value)}/>
    <label className="pcb-line"><span>排序</span><select value={sort} data-testid="pcb-via-sort" onChange={e=>order(e.target.value as typeof sort)}>
      <option value="currentA">电流</option><option value="lossW">损耗</option><option value="resistanceOhm">电阻</option>
    </select></label>
    {!rows.length && <p>当前路径没有匹配的孔段。</p>}
    {rows.map(v=>{
      const h=holes.get(v.id);
      return <button className="pcb-via" key={v.id+v.layers.join('-')} data-testid="pcb-via-row" data-id={v.id} data-layers={v.layers.join('-')}
        aria-pressed={selected?.hole!==undefined&&board.holes[selected.hole]?.id===v.id} onClick={()=>select(v)}>
        <strong>{h?.net} · {v.layers.map(n=>board.layers[n]?.name).join(' → ')}</strong>
        <span>{fmt(v.currentA*1e3,6)} mA · {fmt(v.resistanceOhm*1e3,6)} mΩ · {fmt(v.lossW*1e6,6)} µW</span>
        <small>{h&&mm(h.center)} · {v.id}</small>
      </button>;
    })}
  </>;
}

export function Changes({value}:{value:Comparison}) {
  const [filter,search]=useState('');
  const entries=Object.entries(value.viaCurrentsA);
  function row(name:string, d:Delta, factor:number, unit:string) {
    const verdict=!value.comparable?'不可比':!d.resolved?'当前网格下差异未分辨':d.change>0?'增大':'减小';
    return <div className="pcb-stack" data-testid="pcb-delta" key={name}>
      <strong>{name} · {unit}</strong>
      <Info name="A">{fmt(d.a*factor,9)}</Info>
      <Info name="B">{fmt(d.b*factor,9)}</Info>
      <Info name="B−A">{fmt(d.change*factor,9)}</Info>
      <Info name="相对变化">{d.relativeChange===null?'—':fmt(d.relativeChange*100,6)+'%'}</Info>
      <p data-testid="pcb-verdict">{verdict}</p>
    </div>;
  }
  return <>
    <div className="pcb-heading">最细档 · 选段合计</div>
    {value.reasons.map((reason,i)=><p className="pcb-error" key={i}>{reason}</p>)}
    {row('压降',value.voltageDropV,1000,'mV')}
    {row('电阻',value.resistanceOhm,1000,'mΩ')}
    {row('铜损',value.copperLossW,1000,'mW')}
    {entries.length>0 && <>
      <div className="pcb-heading">孔段电流 · {entries.length}</div>
      <input type="search" value={filter} onChange={e=>search(e.target.value)} placeholder="筛选孔段 ID" aria-label="筛选孔段 ID"/>
      {entries.filter(([id])=>id.includes(filter.trim())).map(([id,d])=>row(id,d,1000,'mA'))}
    </>}
  </>;
}

export function Notes({items,locate}:{items:Diagnostic[];locate(d:Diagnostic):void}) {
  return <div data-testid="pcb-diagnostics">
    <div className="pcb-heading">诊断 · {items.length}</div>
    {!items.length && <p>当前没有诊断。</p>}
    {items.map((item,i)=><button className="pcb-note" key={i} data-testid="pcb-diagnostic" data-code={item.code}
      data-severity={item.severity} onClick={()=>locate(item)}>
      <strong>{item.severity==='error'?'错误':'提示'} · {item.message}</strong>
      <span>{item.suggestion}</span>
      <small>{[item.net,item.object,item.code].filter(Boolean).join(' · ')}</small>
    </button>)}
  </div>;
}
