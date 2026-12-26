import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { BoardNearField, hz, sig } from './BoardNearField.js';
import { BoardHeat } from './BoardHeat.js';
import type { Lab, OverlayMode } from './lab.js';
import { dynamicRangeDb, fieldStops, fieldUnit, samplePlane, type NearOverlay } from './nearField.js';
import { colorStops } from './fields.js';
import type { Board } from './model.js';
import type { Heat3D, Viewer, View3D } from './renderer3d.js';

type Props={
  board:Board; lab?:Lab; thermal?:Heat3D; selected?:string; references?:string[];
  locate?:(ref:string)=>void; schematic?:(ref:string)=>void;
};
const presets:[View3D,string][]=[['iso','轴测'],['top','正面'],['back','背面']];
const mm=(v:number)=>+v.toFixed(3);

export function Board3D(props:Props) {
  return <Stage key={props.board.sha256} {...props}/>;
}

const overlays:[OverlayMode,string][]=[['plain','整板外观'],['emi','电磁近场'],['heat','温度分布'],['both','近场 + 温度']];
function Stage({board,lab,thermal,selected,references,locate,schematic}:Props) {
  const [electric,setElectric]=useState<NearOverlay>();
  const [temperature,setTemperature]=useState<Heat3D>();
  const [heatAlpha,blend]=useState(0.76);
  const overlay=lab?.overlay??'plain';
  const hasNear=overlay==='emi'||overlay==='both';
  const hasHeat=overlay==='heat'||overlay==='both';
  const near=hasNear?electric:undefined;
  const plane=hasHeat?temperature:thermal;
  const spots=useRef<HTMLDivElement>(null);
  const canvas=useRef<HTMLCanvasElement>(null);
  const tags=useRef<HTMLDivElement>(null);
  const tip=useRef<HTMLDivElement>(null);
  const [viewer,setViewer]=useState<Viewer>();
  const [message,fail]=useState('');
  const [attempt,retry]=useState(0);
  const [parts,showParts]=useState(!thermal);
  const [labels,showLabels]=useState(true);
  const [chosen,select]=useState('');
  const [search,filter]=useState('');
  const [sidebar,details]=useState(true);
  const [large,enlarge]=useState(false);
  const [mode,setMode]=useState<View3D>();
  const stack=thermal?.stack;
  useEffect(()=>{
    const controller=new AbortController();
    const {signal}=controller;
    const host=canvas.current!;
    setViewer(undefined);
    fail('');
    void import('./renderer3d.js').then(async ({createViewer})=>{
      if(signal.aborted) return;
      const instance=await createViewer(host,board,{
        select(ref){select(ref);if(ref) details(true);},
        lost(){fail('已失去图形设备连接，请重新载入视图。');},
        spot(i,x,y) {
          const el=spots.current?.children[i] as HTMLElement|undefined;
          if(el) {el.style.left=x+'px';el.style.top=y+'px';}
        },
        tag(i,x,y,shown) {
          const el=tags.current?.children[i] as HTMLElement|undefined;
          if(el) {el.hidden=!shown;el.style.left=x+'px';el.style.top=y+'px';}
        },
        hover(label,x,y) {
          if(!tip.current) return;
          const el=tip.current;
          el.hidden=!label;
          el.textContent=label;
          el.style.left=Math.max(4,Math.min(x+14,host.clientWidth-el.offsetWidth-6))+'px';
          el.style.top=Math.max(4,y>host.clientHeight-60?y-34:y+16)+'px';
        },
      },signal);
      if(!signal.aborted) setViewer(instance);
    }).catch(e=>{
      if(signal.aborted) return;
      const hint=e instanceof Error&&/[\u4e00-\u9fff]/.test(e.message)?e.message:
        '三维视图加载失败，请检查模型包、WebView2 与图形设备。';
      fail(hint);
    });
    return ()=>controller.abort();
  },[board,attempt]);
  useLayoutEffect(()=>{
    if(!viewer||message) return;
    try {viewer.update(plane,parts,labels,overlay==='plain'?chosen:'',near,!!lab,heatAlpha);}
    catch {fail('三维板面生成失败，请核对板框和层数据。');}
  },[viewer,plane,parts,labels,chosen,message,near,heatAlpha,overlay,!!lab]);
  useEffect(()=>{setMode('iso');},[!!stack,viewer,!!near]);
  useEffect(()=>{
    if(!large) return;
    const close=(e:KeyboardEvent)=>{if(e.key==='Escape') enlarge(false);};
    window.addEventListener('keydown',close);
    return ()=>window.removeEventListener('keydown',close);
  },[large]);
  const all=viewer?.parts??[];
  const current=all.find(p=>p.ref===chosen);
  const term=search.trim().toUpperCase();
  const results=all.filter(p=>(p.ref+' '+p.value+' '+p.name).toUpperCase().includes(term))
    .sort((a,b)=>a.ref.localeCompare(b.ref,'en',{numeric:true}));
  const ready=!!viewer&&!message;
  const canReturn=chosen&&references?.filter(x=>x===chosen).length===1;
  function focus(ref:string) {
    select(ref);showParts(true);setMode(undefined);
    viewer?.mark(ref,true);
  }
  return <section className={'pcb-space'+(large?' pcb-space-large':'')+(thermal?' pcb-space-heat':'')}
    data-testid="pcb-3d" data-ready={ready} data-count={all.length} data-layer={plane?.layer}
    data-overlay={overlay} data-field-ready={ready&&!!near} data-heat-ready={ready&&!!plane}
    data-quantity={near?.quantity} data-frequency={near?.frequency} data-height={near?.heightMm}
    data-selected={chosen} aria-label={thermal?'三维热云图':'3D 整板预览'}>
    {lab&&<div className="pcb-overlay-bar" aria-label="整板结果图层">
      {overlays.map(([id,name])=><button key={id} data-testid={'pcb-overlay-'+id}
        aria-pressed={overlay===id} disabled={lab.w.busy} onClick={()=>{lab.setOverlay(id);details(true);}}>
        {name}
      </button>)}
      {lab.w.busy&&<button onClick={lab.w.cancel}>取消</button>}
      <span>{hasNear?'近场预估 · 顶铜上方':hasHeat?'板温映射 · 原始热单元':'只读装配'}</span>
    </div>}
    <div className="pcb-space-content">
    <div className="pcb-space-stage">
      <canvas ref={canvas} key={attempt} data-testid="pcb-3d-canvas" aria-label={thermal?.label??'电路板三维视图'}
        onPointerMove={e=>{if(e.buttons===1)setMode(undefined);}}/>
      {near&&<div className="pcb-spot-layer" ref={spots}>
        {near.peaks.map((p,i)=><button key={i} data-testid={'pcb-nf-pin-'+i}
          aria-pressed={near.selected===p.point} title={sig(p.value)+' '+fieldUnit(near.quantity)}
          aria-label={'定位近场热点 '+(i+1)} onClick={()=>{near.pick(p.point);plane?.onPick(p.point);}}>{i+1}</button>)}
      </div>}
      <div className="pcb-space-bar">
        {presets.map(([id,name])=><button key={id} data-testid={'pcb-3d-'+id} disabled={!ready}
          aria-pressed={id===mode} onClick={()=>{viewer?.preset(id);setMode(id);}}>{name}</button>)}
        <span/>
        <button data-testid="pcb-3d-out" aria-label="缩小" disabled={!ready} onClick={()=>viewer?.zoom(0.8)}>−</button>
        <button data-testid="pcb-3d-fit" disabled={!ready} onClick={()=>viewer?.fit()}>适应</button>
        <button data-testid="pcb-3d-in" aria-label="放大" disabled={!ready} onClick={()=>viewer?.zoom(1.25)}>＋</button>
        {all.length>0&&!stack&&<><span/>
          <button data-testid="pcb-3d-components" aria-pressed={parts} onClick={()=>showParts(!parts)}>元件</button>
          {!thermal&&<button data-testid="pcb-3d-labels" aria-pressed={labels} onClick={()=>showLabels(!labels)}>文字</button>}
        </>}
        <span/>
        {!thermal&&(all.length>0||overlay!=='plain')&&<button data-testid="pcb-3d-sidebar" aria-pressed={sidebar}
          onClick={()=>details(!sidebar)}>{overlay==='plain'?'清单':'参数'}</button>}
        <button data-testid="pcb-3d-expand" aria-pressed={large} onClick={()=>enlarge(!large)}>{large?'还原':'大图'}</button>
      </div>
      {!ready&&<div role="status" className="pcb-space-wait">{message||'正在构建三维板面…'}
        {message&&<button data-testid="pcb-3d-retry" onClick={()=>retry(attempt+1)}>重新载入</button>}</div>}
      {ready&&<div className="pcb-space-meta">
        <div>{near?near.quantity+' · '+hz(near.frequency)+' · 距顶铜 '+near.heightMm+' mm':thermal?stack?'分层展开 · 层距已放大':thermal.label+' · 板面映射':
          all.length?'EKA · '+all.length+' 个元件':'裸板 · 无匹配的元件库'}</div>
        {thermal&&stack?<div>{thermal.label} · 全层同色标</div>:
          <div>{mm(viewer.width)} × {mm(viewer.height)} × {mm(viewer.depth)} mm{!board.thicknessM?' · 假设板厚':''}</div>}
      </div>}
      {ready&&near?.selected&&<div className="pcb-space-reading" data-testid="pcb-nf-reading">
        {near.heightMm} mm　<strong>{sig(samplePlane(near.grid,near.heightMm,near.selected))} {fieldUnit(near.quantity)}</strong>
        {plane&&<span>　{plane.label}　<strong>{plane.sample(plane.layer,near.selected)||'无有效单元'}</strong></span>}
      </div>}
      {ready&&near&&<div className="pcb-space-scale pcb-nf-scale" data-testid="pcb-nf-scale">
        <b>{fieldUnit(near.quantity)}</b><span>{sig(near.grid.max)}</span>
        <div style={{background:'linear-gradient(to top,'+fieldStops.join(',')+')'}}/>
        <span>{sig(near.grid.max*10**(-dynamicRangeDb/20))}</span>
        <b>对数</b>
      </div>}
      {ready&&plane&&<>
        <div className="pcb-space-scale" data-testid="pcb-3d-scale">
          <b>{plane.scale.unit}</b><span>{plane.scale.max}</span>
          <div style={{background:'linear-gradient(to top,'+colorStops.join(',')+')'}}/>
          <span>{plane.scale.min}</span>
        </div>
        {plane.selected&&!near&&<div className="pcb-space-reading" data-testid="pcb-3d-reading">
          {plane.label}　<strong>{plane.sample(plane.layer,plane.selected)}</strong>
        </div>}
        {stack&&<div ref={tags} className="pcb-space-tags">{stack.names.map((name,i)=>
          <span key={i} data-current={i===plane.layer}>{name}</span>)}</div>}
      </>}
      <div className="pcb-space-tip" ref={tip} hidden/>
      <div className="pcb-space-help">拖动旋转 · 右键平移 · 滚轮缩放 · {plane||near?'单击取值':'单击选件'}</div>
    </div>
    {lab&&overlay!=='plain'&&<aside className="pcb-overlay-panel" hidden={!sidebar} aria-label="结果设置">
      {hasNear&&<>
        <h3>电磁近场 <span>1–20 mm</span></h3>
        <BoardNearField lab={lab} board={board} show={setElectric}/>
      </>}
      {hasHeat&&<>
        <h3>板上温度 <span>{plane?.label}</span></h3>
        {hasNear&&<small className="pcb-overlay-note">同板结果按坐标叠加，分别采用各自工况。单击切面同时查看下方板温。</small>}
        <label className="pcb-slider pcb-overlay-alpha"><span>板温不透明度 <b>{Math.round(heatAlpha*100)}%</b></span>
          <input type="range" min={5} max={100} data-testid="pcb-heat-opacity" value={Math.round(heatAlpha*100)}
            onChange={e=>blend(+e.target.value/100)}/>
        </label>
        <BoardHeat lab={lab} board={board} show={setTemperature} open={()=>lab.c.navigate('thermal')}/>
      </>}
    </aside>}
    {!thermal&&overlay==='plain'&&sidebar&&all.length>0&&<aside className="pcb-parts">
      <div className="pcb-part-head">
        <strong>装配清单</strong><span>{results.length} / {all.length}</span>
      </div>
      <div className="pcb-part-input">
        <input type="search" aria-label="查找位号、型号或封装" placeholder="查找位号、型号或封装"
          data-testid="pcb-3d-search" value={search} onChange={e=>filter(e.target.value)}
          onKeyDown={e=>{if(e.key==='Enter'&&results.length) focus((results.find(p=>p.ref===term)??results[0]).ref);}}/>
      </div>
      {selected&&all.some(p=>p.ref===selected)&&<button className="pcb-part-source" data-testid="pcb-3d-from-schematic"
        onClick={()=>focus(selected)}>定位电路选择 · {selected}</button>}
      <div className="pcb-part-info">
        {current?<><div className="pcb-part-head"><strong>{current.ref} · {current.value}</strong>
          <button aria-label="取消选择" onClick={()=>select('')}>×</button></div>
          <small>{current.name.split(':').pop()}</small>
          <small>{current.back?'背面':'正面'} · {current.source} · {current.angle}°</small>
          <small>X {current.x} mm　Y {current.y} mm</small>
          <div className="pcb-row">
            {locate&&<button data-testid="pcb-3d-to-board" onClick={()=>locate(chosen)}>定位版图</button>}
            {canReturn&&schematic&&<button data-testid="pcb-3d-to-schematic" onClick={()=>schematic(chosen)}>定位原理图</button>}
          </div>
        </>:<>
          <strong>{board.layers.length} 层板 · {viewer?.cuts} 个通孔</strong>
          <small>{all.filter(p=>!p.back).length} 个正面元件 · {all.filter(p=>p.back).length} 个背面元件</small>
          <small>单击清单中的位号，查看封装与模型来源。</small>
        </>}
      </div>
      <div className="pcb-part-list" aria-label="元件位号">
        {!results.length&&<p>没有匹配的元件</p>}
        {results.map(p=><button key={p.ref} data-testid={'pcb-3d-part-'+p.ref}
          aria-pressed={chosen===p.ref} title={p.value+' · '+p.source} onClick={()=>focus(p.ref)}>
          <b>{p.ref}</b><span>{p.value}</span><em>{p.back?'背面':'正面'}</em>
        </button>)}
      </div>
      <div className="pcb-part-note">
        {['KiCad WRL','STEP 转换','尺寸建模'].map(key=><div key={key}>{key}<b>{all.filter(p=>p.source===key).length}</b></div>)}
        <small>F1 与四只 MOSFET 按尺寸建模，仅供外观预览。</small>
      </div>
    </aside>}
    </div>
  </section>;
}
