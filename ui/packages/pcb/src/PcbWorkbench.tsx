import { useState } from 'react';
import { Board3D } from './Board3D.js';
import { BoardCanvas } from './BoardCanvas.js';
import { colorStops, quantities, type View } from './fields.js';
import { fmt, levelName, type Snapshot } from './model.js';
import { layerColor } from './geometry.js';
import { Changes, Notes, Observation, ResultTable, ViaTable, runLabel, type Panel } from './Results.js';
import { Setup } from './Setup.js';
import { demoCases, useWorkspace } from './workspace.js';
import { useExperiments } from './lab.js';
import { useScene, type Workspace, type SceneController } from './scene.js';
import type { PcbWorkbenchProps } from './extension.js';

type Page={w:Workspace; scene:SceneController; props:PcbWorkbenchProps};
const panes: Record<Panel,string>={info:'查询',results:'结果',vias:'孔段',history:'历史',compare:'对照',diagnostics:'诊断'};
const views: Record<View,string>={layout:'版图',mesh:'网格',voltage:'电位',current:'电流密度',direction:'方向',loss:'面损耗'};

function Toolbar({w,scene,props}:Page) {
  const [pending,replace]=useState<'demo'|'open'|'history'>();
  async function open(action:'demo'|'open'|'history') {
    replace(undefined);
    if (await w.open(action)) { scene.reset(); if (scene.page==='3d'&&action!=='history') scene.navigate('3d'); if (action==='history') scene.show('results'); }
  }
  function confirm(action:'demo'|'open'|'history') {
    if (w.dirty) replace(action);
    else void open(action);
  }
  const disabled=w.busy || !props.available;
  const blocked=disabled || !w.study || w.sourceChanged || !w.valid || w.frozen;
  return <>
    <div className="pcb-toolbar" aria-label="PCB 文件与作业">
      <div className="pcb-cluster">
        <button data-testid="pcb-open" disabled={disabled} onClick={()=>confirm('open')}>打开版图或配置</button>
        <button data-testid="pcb-save" disabled={blocked} onClick={()=>void w.save()}>另存配置</button>
        <button data-testid="pcb-history" disabled={disabled} onClick={()=>confirm('history')}>重开记录</button>
      </div>
      <div className="pcb-cluster">
        <select data-testid="pcb-demo-select" disabled={disabled} value={w.demo} aria-label="EKA 工况" onChange={e=>w.setDemo(e.target.value)}>
          {demoCases.map(([id,label])=><option key={id} value={id}>{label}</option>)}
        </select>
        <button data-testid="pcb-demo" disabled={disabled} onClick={()=>confirm('demo')}>打开 EKA</button>
      </div>
      {scene.page!=='3d'&&<>
      <div className="pcb-cluster">
        <button data-testid="pcb-preview" disabled={blocked} onClick={()=>void scene.compute('preview')}>预览网格</button>
        <button className="pcb-primary" data-testid="pcb-run" disabled={blocked} onClick={()=>void scene.compute('run')}>▶ 运行直流</button>
        <button className="pcb-stop" data-testid="pcb-cancel" disabled={!w.busy} onClick={w.cancel}>取消</button>
      </div>
      <button data-testid="pcb-comparison" disabled={w.busy||!w.runs.length} onClick={()=>scene.show('compare')}>A/B 对照</button>
      </>}
      <span className="pcb-filename" title={w.doc?.boardPath}>{w.doc?.name}{w.dirty?' *':''}</span>
    </div>
    {pending && <div role="alert" className="pcb-banner pcb-warning">
      当前配置有未保存的修改，继续打开将放弃这些修改。
      <button data-testid="pcb-discard" disabled={disabled} onClick={()=>void open(pending)}>放弃修改并继续</button>
      <button data-testid="pcb-keep" onClick={()=>replace(undefined)}>保留编辑</button>
    </div>}
  </>;
}

function History({w,scene}:Page) {
  return <>
    <div className="pcb-heading">本次会话 · {w.runs.length}</div>
    <small>查看历史记录时保留当前编辑。使用“重开记录”可从磁盘校验并读取整个运行目录。</small>
    {w.runs.map(run=><div className="pcb-stack" key={run.runId} data-testid="pcb-history-row" data-run-id={run.runId}>
      <button type="button" className="pcb-id" aria-pressed={w.activeRun?.runId===run.runId} onClick={()=>scene.replay(run)}>{runLabel(run)}</button>
      <small>{run.record.study.boardPath}</small>
      <small>{run.record.converged?'末两档收敛':'未经收敛验证'} · {run.record.elapsedMs} ms</small>
      <div className="pcb-row">
        <button data-testid="pcb-as-a" onClick={()=>w.selectPair(run.runId,w.b)}>设为 A</button>
        <button data-testid="pcb-as-b" onClick={()=>w.selectPair(w.a,run.runId)}>设为 B</button>
      </div>
    </div>)}
  </>;
}

function ComparisonPanel({w,scene}:Page) {
  return <>
    <div className="pcb-heading">运行记录对照</div>
    {!w.runs.length?<p>请先运行或重开记录。</p>:<>
      {(['a','b'] as const).map(key=><label key={key} className="pcb-line pcb-pair-label">
        <span>{key.toUpperCase()}</span>
        <select data-testid={'pcb-compare-'+key} value={w[key]} onChange={e=>w.selectPair(key==='a'?e.target.value:w.a,key==='b'?e.target.value:w.b)}>
          {w.runs.map(r=><option key={r.runId} value={r.runId}>{runLabel(r)}</option>)}
        </select>
      </label>)}
      {w.a===w.b && <small>已选择相同记录，可用于核对零差值。</small>}
      <div className="pcb-row">
        <button data-testid="pcb-compare" onClick={()=>void w.compare(false)}>计算差异</button>
        <button data-testid="pcb-export" onClick={()=>void w.compare(true)}>导出对照报告</button>
      </div>
      {w.comparison?.comparable && <button data-testid="pcb-pair-fields" onClick={()=>void scene.compareFields()}>并排查看场量 · 共同色标</button>}
      {w.comparison && <Changes value={w.comparison}/>}
    </>}
  </>;
}

function RightPanel(page:Page) {
  const {w,scene:c,props}=page;
  const board=c.activeBoard!;
  const selected=c.selection;
  const ref=selected?.copper!==undefined?board.copper[selected.copper]?.pad?.reference:undefined;
  const inspect=c.panel;
  return <aside className="pcb-panel pcb-right" aria-label="结果与记录">
    <div className="pcb-tabs">
      {(Object.keys(panes) as Panel[]).map(key=><button key={key} type="button" data-testid={'pcb-tab-'+key}
        aria-pressed={inspect===key} onClick={()=>c.show(key)}>{panes[key]}{key==='diagnostics'&&w.diagnostics.length?' '+w.diagnostics.length:''}</button>)}
    </div>
    <div className="pcb-scroll" key={inspect}>
      <fieldset disabled={w.busy}>
        {inspect==='info' && <Observation board={board} fields={c.fields} selection={selected} quantity={c.quantity}
          threshold={c.threshold} setThreshold={c.limit} summary={c.readout} hotspot={c.peak}
          reference={ref && props.references.filter(x=>x===ref).length===1?ref:undefined}
          onLocate={props.onLocate} locateSource={c.locatePad} setPort={w.frozen?undefined:c.bindPort}
          material={w.frozen?undefined:()=>c.edit('materials')}/>}
        {inspect==='history' && <History {...page}/>}
        {inspect==='compare' && <ComparisonPanel {...page}/>}
        {inspect==='diagnostics' && <Notes items={w.diagnostics} locate={c.goDiagnostic}/>}
        {(inspect==='results'||inspect==='vias') && (w.pair?<p>请单独查看 A 或 B 的历史记录以核对逐档结果。</p>
          :!c.data || !w.activeRun?<p>请运行当前配置，或从历史记录打开完整结果。</p>
          :inspect==='results'?<ResultTable run={w.activeRun} index={c.index} level={c.level}
            readCut={()=>c.cutLine('query')} query={c.query}/>
          :<ViaTable board={board} analysis={c.data} selected={selected} select={h=>{
            const hole=board.holes.findIndex(v=>v.id===h.id);
            if (hole>=0) {c.locateHole(hole,h.layers[0]);c.show('info');}
          }}/>)}
      </fieldset>
    </div>
  </aside>;
}

function Viewport({w,scene:c}:Page) {
  const board=w.board!;
  const picking=c.mode;
  function canvas(run: Snapshot, which:0|1) {
    const side=which===0?'a':'b';
    return <BoardCanvas key={side} board={run.board} path={run.record.study.paths[c.index]} layer={c.layer}
      net={c.net} fields={w.pair![which]} range={c.scale} labels={c.labels} grid={c.grid}
      selection={c.side===which?c.selection:undefined} focus={c.focus} view={c.view} title={side.toUpperCase()+' · '+run.runId.slice(0,8)}
      side={side} onPoint={p=>void c.selectPoint(p,which)}/>;
  }
  return <section className="pcb-stage" aria-label="版图与场量">
    <div className="pcb-strip">
      {(Object.keys(views) as View[]).map(view=><button key={view} type="button" data-testid={'pcb-view-'+view} aria-pressed={c.view===view}
        disabled={w.busy||(!w.activeRun && view!=='layout' && !(view==='mesh'&&c.preview))}
        onClick={()=>void c.chooseView(view)}>{views[view]}</button>)}
    </div>
    <div className="pcb-strip">
      <select data-testid="pcb-layer" disabled={w.busy} aria-label="活动铜层" value={c.layer} onChange={e=>c.selectLayer(Number(e.target.value))}>
        {board.layers.map((l,i)=><option value={i} key={l.name}>{l.name}</option>)}
      </select>
      <i style={{background:layerColor(c.layer,board.layers.length)}}/>
      <select data-testid="pcb-network" aria-label="高亮网络" value={c.net} onChange={e=>c.highlight(e.target.value)}>
        <option value="">全部网络</option>
        {c.networks.map(net=><option value={net} key={net}>{net}</option>)}
      </select>
      <label className="pcb-check"><input type="checkbox" checked={c.labels} onChange={e=>c.tag(e.target.checked)}/>位号</label>
      <label className="pcb-check"><input type="checkbox" checked={c.grid} onChange={e=>c.dots(e.target.checked)}/>坐标网格</label>
    </div>
    {(w.activeRun||c.preview) && <div className="pcb-strip pcb-level">
      {w.study!.paths.length>1 && <select disabled={w.busy} value={c.index} aria-label="当前路径" data-testid="pcb-result-path"
        onChange={e=>c.setIndex(Number(e.target.value))}>{w.study!.paths.map((p,i)=><option key={i} value={i}>{p.name}</option>)}</select>}
      {!w.pair && <select value={c.level} disabled={w.busy} aria-label="当前档位" data-testid="pcb-level" onChange={e=>c.setLevel(Number(e.target.value))}>
        {Array.from({length:c.levels},(_,i)=><option key={i} value={i}>{levelName(i,c.levels)}</option>)}
      </select>}
      <span data-testid="pcb-convergence">{w.pair?'最细档 · 共同色标':c.caption||'网格预览'}</span>
      {c.view==='mesh' && <span>{c.fields?'全部单元':'抽样单元'}</span>}
      {c.data && <span>{fmt(c.data.solution.voltageDropV*1e3,6)} mV · {fmt(c.data.solution.copperLossW*1e3,6)} mW</span>}
    </div>}
    <div className={'pcb-plots'+(w.pair?' pcb-twin':'')}>
      {w.pair?<>{canvas(w.left!,0)}{canvas(w.right!,1)}</>
        :<BoardCanvas board={board} path={c.path!} layer={c.layer} labels={c.labels} grid={c.grid} net={c.net}
          preview={c.preview?.[c.level]?.sample} fields={c.fields} range={c.scale} selection={c.selection}
          focus={c.focus} mode={picking} view={c.view} section={c.section} onPoint={p=>void c.selectPoint(p)}/>}
    </div>
    {c.quantity && <div className="pcb-legend" data-testid="pcb-legend">
      <span>{quantities[c.quantity].join(' · ')}</span>
      {c.scale?<><span>{fmt(c.scale[0])}</span>
        <div style={{background:'linear-gradient(to right,'+colorStops.join(',')+')'}}/>
        <span>{fmt(c.scale[1])}</span></>:<span>当前层无场量</span>}
    </div>}
    <div className="pcb-stage-end">
      {picking?<button data-testid="pcb-stop-pick" onClick={c.stop}>结束选取 · Esc</button>
        :<span>{c.net?'高亮 '+c.net:'全部网络'} · {board.layers[c.layer]?.name} · 原板只读</span>}
      <span>未经同板实测校准</span>
    </div>
  </section>;
}

export function PcbWorkbench(props:PcbWorkbenchProps) {
  const w=useWorkspace(props.client);
  const scene=useScene(w);
  const lab=useExperiments(props.client,w,scene);
  if (!props.active) return null;
  const page={props,w,scene};
  const selected=props.selected.find(id=>props.references.includes(id));
  const extension=props.extensions?.find(item=>item.id===scene.page);
  const spatial=scene.page==='3d';
  const ready=w.doc&&w.study&&w.board&&scene.path;
  return <section className="pcb-root" data-testid="pcb-workbench" data-busy={w.busy}
    onKeyDown={e=>{if(e.key==='Escape') scene.stop();}}>
    <nav aria-label="PCB 分析类型" className="pcb-strip pcb-modes">
      <button type="button" data-testid="pcb-page-dc" disabled={w.busy} aria-pressed={!extension&&!spatial} onClick={()=>scene.navigate('dc')}>直流分析</button>
      <button type="button" data-testid="pcb-page-3d" disabled={w.busy} aria-pressed={spatial} onClick={()=>scene.navigate('3d')}>3D 整板</button>
      {props.extensions?.map(item=><button key={item.id} data-testid={'pcb-page-'+item.id} aria-pressed={scene.page===item.id}
        disabled={w.busy} onClick={()=>scene.navigate(item.id)}>{item.title}</button>)}
    </nav>
    {extension?extension.render({lab,client:props.client,available:props.available,document:w.doc,study:w.study,
      activeRun:w.activeRun,selected:props.selected,locate:scene.locate}):<>
      <Toolbar {...page}/>
      {w.frozen && <div className="pcb-banner" data-testid="pcb-frozen">
        {w.pair?'两版场量对照':'查看历史记录 · '+w.replay!.runId}
        <button data-testid="pcb-return-current" disabled={w.busy} onClick={()=>scene.replay(null)}>返回当前配置</button>
      </div>}
      {!w.valid && w.study && <div className="pcb-banner pcb-warning">数值字段为空或格式错误，请补齐后重试。</div>}
      {w.stale && <div className="pcb-banner pcb-warning" data-testid="pcb-stale">
        配置已修改，上次结果已过期。
        <button disabled={w.busy} data-testid="pcb-previous" onClick={()=>scene.replay(w.last)}>查看上次完整记录</button>
      </div>}
      {w.diagnostic && <div className="pcb-banner pcb-error" role="alert" data-testid="pcb-error" data-code={w.diagnostic.code}>
        {w.diagnostic.message}。{w.diagnostic.suggestion}
        {ready && <button onClick={()=>scene.show('diagnostics')}>查看诊断</button>}
      </div>}
      {spatial&&w.board?<Board3D board={w.board} lab={lab} locate={scene.locate} references={props.references}
        schematic={props.onLocate} selected={selected}/>:ready?<div className="pcb-layout">
        <Setup doc={w.replay?{...w.doc!,board:w.replay.board}:w.doc!} study={w.study!} setStudy={scene.update} selected={scene.selection}
          layer={scene.layer} index={scene.index} setIndex={scene.setIndex} pick={scene.pick} setPick={scene.setPick}
          edited={scene.edited} edit={scene.edit} locatePad={scene.locatePad} locateHole={scene.locateHole}
          preview={scene.preview} level={scene.level} setLevel={scene.setLevel}
          onCut={()=>scene.cutLine('add')} frozen={w.busy||w.frozen}/>
        <Viewport {...page}/>
        <RightPanel {...page}/>
      </div>:<div className="pcb-welcome">
        <div>
          <svg viewBox="0 0 116 68" width="116" height="68" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
            <rect x="2" y="2" width="112" height="64" rx="6"/>
            <path d="M12 17h20l8 8h15m0 19H40l-9 9H12m52-28h11l11-11h17M64 44h11l10 10h18M12 35h33m33 0h25"/>
            <g fill="#12334b">{[[12,17],[12,35],[12,53],[103,14],[103,35],[103,54]].map(([x,y])=><circle key={x+'-'+y} cx={x} cy={y} r="4"/>)}</g>
            <rect x="45" y="18" width="25" height="33" rx="2" fill="#204f60"/><path d="M51 24h13v21H51z"/>
          </svg>
          {spatial?<><h2>3D 整板预览</h2>
            <p>选择“打开 EKA”查看装配与丝印，或打开 KiCad 版图检查板框、铜箔与钻孔。</p>
            <small>仅原版 EKA 使用随附元件库，其他版图以裸板显示。</small></>:<>
          <h2>PCB 直流分析</h2>
          <p>检查铜箔与过孔的压降、电流分布和损耗</p>
          {props.available?<><p>打开 KiCad 版图或分析配置，选择注入端与流出端，再预览网格。</p>
            <small>可从工具栏载入 EKA 双相 Buck，比较同一回流路径的两种孔铜厚度假设。</small></>
            :<p data-testid="pcb-host-unavailable">请在 DDEAsim 桌面应用中打开版图、运行分析或读取记录。</p>}</>}
        </div>
      </div>}
      <footer className="pcb-status">
        <span role="status" data-testid="pcb-status" title={w.status}>{w.status}</span>
        {w.busy && <progress value={w.fraction} max={1} aria-label="作业进度"/>}
        {!spatial && selected && ready && <button data-testid="pcb-from-schematic" disabled={w.busy} onClick={()=>scene.locate(selected)}>定位电路选择 · {selected}</button>}
        {!spatial && w.diagnostics.length>0&&ready && <button data-testid="pcb-open-diagnostics" onClick={()=>scene.show('diagnostics')}>诊断 {w.diagnostics.length}</button>}
      </footer>
    </>}
  </section>;
}
