import { useMemo, useState } from 'react';
import { binding, emptyPort, fmt, levelName, mm, newPath, pathLabel, portName, resolvePort } from './model.js';
import type { Board, DocumentData, Estimate, Path, Point, Port, Section, Study } from './model.js';
import { holeVisible, layerColor, type Selection } from './geometry.js';

export type Editor = 'paths' | 'materials' | 'mesh';
export type Pick = 'inlet' | 'outlet' | { index:number; pole:0|1 };
export type SetStudy = (s:Study)=>void;
export const pickLabel = (p:Pick) => typeof p==='object'?'测点 '+(p.index+1)+(p.pole===0?' 正端':' 负端')
  :p==='inlet'?'注入端':'流出端';
export function withPort(path:Path, target:Pick, port:Port):Path {
  if (typeof target==='string') return {...path,[target]:port};
  const probes=path.probes.slice();
  const pair:[Port,Port]=[...probes[target.index]];
  pair[target.pole]=port;
  probes[target.index]=pair;
  return {...path,probes};
}

interface ScalarProps {
  label:string; value?:number|null; scale?:number; test:string;
  onChange(n:number):void; placeholder?:string; clear?:()=>void;
}
export function Scalar({label,value,scale=1,test,onChange,clear,placeholder}:ScalarProps) {
  const [draft,setDraft]=useState<string|null>(null);
  const shown=draft??(value===null || value===undefined || !Number.isFinite(value)?'':String(Number((value*scale).toPrecision(14))));
  return <label className="pcb-line"><span>{label}</span>
    <input data-testid={'pcb-'+test} type="number" step="any" value={shown} placeholder={placeholder} aria-label={label}
      aria-invalid={value!==undefined && value!==null && !Number.isFinite(value)} onChange={e=>{
        const field=e.currentTarget;
        setDraft(field.value);
        if (!field.value && !field.validity.badInput && clear) clear();
        else onChange(field.valueAsNumber/scale);
      }} onBlur={()=>setDraft(null)}/></label>;
}

interface SetupProps {
  doc: DocumentData; study: Study; setStudy:SetStudy; selected?:Selection; layer:number;
  index:number; setIndex(i:number):void; pick?:Pick; setPick(p?:Pick):void;
  edited:Editor; edit(tab:Editor):void; locatePad(i:number):void; locateHole(i:number):void;
  preview?: Estimate[]; level:number; setLevel(i:number):void;
  onCut():void; frozen:boolean;
}

function Paths({doc:{board},study:s,setStudy:set,index,setIndex,pick,setPick,selected,layer,locatePad,onCut}:SetupProps) {
  const p=s.paths[index];
  const update=(patch: Partial<Path>)=>set({...s,paths:s.paths.map((v,i)=>i===index?{...v,...patch}:v)});
  const [query,filter]=useState('');
  const pads=useMemo(()=>{
    const result:number[]=[];
    board.copper.forEach((c,i)=>{
      if (!c.pad||c.layer!==layer) return;
      if ([c.pad.reference+'.'+c.pad.pin,c.net,c.id].join(' ').toLowerCase().includes(query.trim().toLowerCase())) result.push(i);
    });
    return result.sort((a,b)=>board.copper[a].pad!.reference.localeCompare(board.copper[b].pad!.reference,'zh',{numeric:true}));
  },[board,layer,query]);
  const strip=board.copper[0]?.kind==='strip';
  function editor(target:Pick, port:Port, id:string) {
    const i=resolvePort(board,port);
    const c=board.copper[i];
    const active=pick!==undefined&&pickLabel(pick)===pickLabel(target);
    return <div className="pcb-binding" data-pole={id}>
      <span>{pickLabel(target)}</span>
      <button data-testid={'pcb-port-'+id} type="button" aria-pressed={active} disabled={strip}
        onClick={()=>setPick(active?undefined:target)} title={port.id||'从版图或焊盘列表点选'}>
        {active?'点选焊盘…':portName(port)}
      </button>
      {c?.pad?<button type="button" data-testid={'pcb-find-'+id} onClick={()=>locatePad(i)} title={mm(c.pad.center)}>定位</button>:null}
      {c?.net && <small>{c.net}</small>}
      {!strip && port.reference && !c && <small className="pcb-error">未唯一匹配，请重选</small>}
    </div>;
  }
  return <>
    <div className="pcb-row">
      {s.paths.map((v,i)=><button type="button" key={i} data-testid={'pcb-path-'+i} aria-pressed={index===i} onClick={()=>setIndex(i)}>{i+1} · {v.name||'未命名'}</button>)}
      {!strip && (s.paths.length===1?<button data-testid="pcb-return-add" onClick={()=>{
        set({...s,paths:[p,newPath('回流',p.currentA)]});setIndex(1);
      }}>＋ 回流</button>:<button data-testid="pcb-return-remove" onClick={()=>{setIndex(0);set({...s,paths:[s.paths[0]]});}}>移除回流</button>)}
    </div>
    <label className="pcb-line"><span>路径名称</span><input value={p.name} data-testid="pcb-path-name" onChange={e=>update({name:e.target.value})}/></label>
    <Scalar label="激励电流 A" value={p.currentA} test="current" onChange={v=>set({...s,paths:s.paths.map(row=>({...row,currentA:v}))})}/>
    {s.paths.length===2 && <small>两段独立注流，电流幅值同步。</small>}
    <div className="pcb-heading">端口与方向<button data-testid="pcb-reverse" onClick={()=>update({inlet:p.outlet,outlet:p.inlet})}>交换方向</button></div>
    {editor('inlet',p.inlet,'inlet')}
    {editor('outlet',p.outlet,'outlet')}
    {strip?<p>铜条试片使用两条完整端边作为等势接触。</p>:<>
      <div className="pcb-heading">本层焊盘<span>{pads.length}</span></div>
      <input type="search" aria-label="查找焊盘" data-testid="pcb-pad-filter" placeholder="位号.引脚、网络、对象 ID"
        value={query} onChange={e=>filter(e.target.value)}/>
      <div className="pcb-pad-list" data-testid="pcb-pads">
        {pads.length===0 && <p>当前图层未找到焊盘。</p>}
        {pads.map(i=>{
          const c=board.copper[i], pad=c.pad!;
          return <button key={i} type="button" data-testid={'pcb-pad-'+i} data-ref={pad.reference} data-pin={pad.pin}
            data-id={c.id} title={mm(pad.center)+' · '+c.id} aria-pressed={selected?.copper===i}
            onClick={()=>{locatePad(i); if (pick) { update(withPort(p,pick,binding(board,i))); setPick(); }}}>
            <b>{pad.reference}.{pad.pin}</b><span>{c.net||'无网络'}</span><small>{c.id.slice(0,6)}</small>
          </button>;
        })}
      </div>
      <div className="pcb-heading">差分测点<button data-testid="pcb-probe-add" onClick={()=>{
        update({probes:[...p.probes,[emptyPort(),emptyPort()]]});setPick({index:p.probes.length,pole:0});
      }}>＋ 测点</button></div>
      {p.probes.map(([a,b],i)=><div key={i}>
        {editor({index:i,pole:0},a,'probe-'+i+'-0')}
        {editor({index:i,pole:1},b,'probe-'+i+'-1')}
        <button onClick={()=>{setPick();update({probes:p.probes.filter((_,k)=>k!==i)});}}>移除测点 {i+1}</button>
      </div>)}
    </>}
    <div className="pcb-heading">截面平均值<button data-testid="pcb-section-add" onClick={onCut}>在版图划线</button></div>
    {p.sections.map((v,i)=>{
      const updateSection=(change:Partial<Section>)=>update({sections:p.sections.map((item,j)=>i===j?{...v,...change}:item)});
      return <details key={i} className="pcb-details"><summary>截面 {i+1} · {v.layer}</summary>
        {(['start','end'] as const).flatMap(end=>[0,1].map(axis=><Scalar key={end+axis}
          label={(end==='start'?'起点':'终点')+(axis?' Y':' X')+' mm'} test={'section-'+i+'-'+end+axis}
          value={v[end][axis]} scale={1000} onChange={n=>{
            const point:Point=[...v[end]];
            point[axis]=n;
            updateSection({[end]:point});
          }}/>))}
        <button onClick={()=>update({sections:p.sections.filter((_,j)=>i!==j)})}>移除截面</button>
      </details>;
    })}
    <div className="pcb-heading">原理图关联</div>
    <input data-testid="pcb-schematic-path" aria-label="原理图相对路径" value={s.schematicPath??''}
      placeholder="相对配置文件的路径" onChange={e=>set({...s,schematicPath:e.target.value||null})}/>
    <small>关联路径仅供溯源。点击焊盘查看层次路径，按位号与当前电路互相定位。</small>
  </>;
}

function Materials({doc:{board},study:s,setStudy:set,selected,locateHole,layer}:SetupProps) {
  const m=s.material;
  const update=(patch:Partial<Study['material']>)=>set({...s,material:{...m,...patch}});
  function override(key:'thicknessM'|'zM'|'viaPlatingM',id:string, value?:number) {
    const map={...m[key]};
    if (value===undefined) delete map[id];
    else map[id]=value;
    update({[key]:map});
  }
  const hole=selected?.hole===undefined?null:board.holes[selected.hole];
  const nominal=(v:number|null,scale:number)=>v===null?'待补':fmt(v*scale,6);
  return <>
    <div className="pcb-heading">导体与环境</div>
    <Scalar label="工作温度 ℃" test="temperature" value={s.temperatureC} onChange={n=>set({...s,temperatureC:n})}/>
    <Scalar label="材料温度 ℃" test="material-temperature" value={m.temperatureC} onChange={n=>update({temperatureC:n})}/>
    <Scalar label="电阻率 nΩ·m" test="resistivity" value={m.resistivityOhmM} scale={1e9} onChange={n=>update({resistivityOhmM:n})}/>
    {m.temperatureC!==s.temperatureC && <p className="pcb-error">请填写该工作温度下的材料数据。</p>}
    <label>材料来源及假设<textarea data-testid="pcb-material-source" rows={3} value={m.source} onChange={e=>update({source:e.target.value})}/></label>
    <div className="pcb-heading">叠层与铜厚</div>
    <small>空白项沿用板文件值。中心面高度向下递增，跨层长度取两层之差。</small>
    {board.layers.map((l,i)=><div key={l.name} className="pcb-stack">
      <strong><i style={{background:layerColor(i,board.layers.length)}}/>{l.name}</strong>
      <small>原值 {nominal(l.thicknessM,1e6)} µm · {nominal(l.zM,1e3)} mm</small>
      <Scalar label="铜厚 µm" test={'layer-t-'+i} value={m.thicknessM[l.name]} scale={1e6} placeholder={nominal(l.thicknessM,1e6)}
        clear={()=>override('thicknessM',l.name)} onChange={n=>override('thicknessM',l.name,n)}/>
      <Scalar label="中心高度 mm" test={'layer-z-'+i} value={m.zM[l.name]} scale={1e3} placeholder={nominal(l.zM,1e3)}
        clear={()=>override('zM',l.name)} onChange={n=>override('zM',l.name,n)}/>
    </div>)}
    {board.holes.some(h=>h.plated) && <>
      <div className="pcb-heading">孔铜与工艺</div>
      <label className="pcb-check"><input data-testid="pcb-diameter" type="checkbox" checked={m.diameterKind==='finished'}
        onChange={e=>update({diameterKind:e.target.checked?'finished':null})}/>孔径按成品内径处理</label>
      <Scalar label="单侧孔铜 µm" test="plating" value={m.platingM} scale={1e6} placeholder="未指定" clear={()=>update({platingM:null})} onChange={n=>update({platingM:n})}/>
      {hole?.plated && holeVisible(hole,layer)?<>
        <p>选孔 {mm(hole.center)} · 孔径 {fmt(hole.diameterM*1e3)} mm</p>
        <Scalar label="单孔覆盖 µm" test="via-plating" value={m.viaPlatingM[hole.id]} scale={1e6} placeholder="沿用全板"
          clear={()=>override('viaPlatingM',hole.id)} onChange={n=>override('viaPlatingM',hole.id,n)}/>
        <button data-testid="pcb-via-variable" onClick={()=>set({...s,researchVariable:'material.viaPlatingM.'+hole.id})}>设为单孔研究变量</button>
      </>:<small>从板上或过孔表选择孔，可单独设置镀层。</small>}
      {Object.entries(m.viaPlatingM).map(([id,n])=>{
        const i=board.holes.findIndex(h=>h.id===id);
        return <div key={id} className="pcb-row"><button title={id} disabled={i<0} onClick={()=>locateHole(i)}>{id.slice(0,8)} · {fmt(n*1e6)} µm</button>
          <button onClick={()=>override('viaPlatingM',id)}>清除</button></div>;
      })}
    </>}
    <label>研究变量<input data-testid="pcb-variable" value={s.researchVariable??''} placeholder="单变量对照标识"
      onChange={e=>set({...s,researchVariable:e.target.value||null})}/></label>
    <small>两版应声明相同的研究变量，保留材料假设及原始板文件。</small>
  </>;
}

export function Estimates({data,level,setLevel}:{data:Estimate[];level:number;setLevel(i:number):void}) {
  return <div data-testid="pcb-estimates">
    {data.map((e,i)=><button type="button" key={i} data-testid={'pcb-estimate-'+i} className="pcb-estimate"
      aria-pressed={i===level} onClick={()=>setLevel(i)}>
      <strong>{levelName(i,data.length)} · {e.triangles.toLocaleString('zh-CN')} 单元</strong>
      <span>{e.nodes} 节点 · {e.unknowns} 未知量</span>
      <span>{e.barrels} 孔段 · 预计 {fmt(e.estimatedBytes/2**20,2)} MiB</span>
      <small>预览抽样 {e.sample.length} 单元</small>
    </button>)}
  </div>;
}

function Mesh({study:s,setStudy:set,preview,level,setLevel,index}:SetupProps) {
  const m=s.mesh;
  const update=(patch:Partial<Study['mesh']>)=>set({...s,mesh:{...m,...patch}});
  return <>
    <div className="pcb-heading">网格设置</div>
    <label className="pcb-line"><span>加密档位</span><select data-testid="pcb-levels" value={m.levels} onChange={e=>update({levels:Number(e.target.value)})}>
      <option value={3}>三档复算</option><option value={1}>单档试算</option>
    </select></label>
    <Scalar label="目标边长 mm" test="edge" value={m.edgeM} scale={1e3} onChange={n=>update({edgeM:n})}/>
    <Scalar label="单档单元上限" test="budget" value={m.maxTriangles} onChange={n=>update({maxTriangles:n})}/>
    <Scalar label="迭代上限" test="iterations" value={m.maxIterations} onChange={n=>update({maxIterations:n})}/>
    <Scalar label="残差容限" test="tolerance" value={m.tolerance} onChange={n=>update({tolerance:n})}/>
    <small>每次加密将目标边长减半。单档不判定网格收敛，不参与布局优劣比较。</small>
    <div className="pcb-heading">资源预估</div>
    <p>{pathLabel(s.paths[index])}</p>
    {preview?<Estimates data={preview} level={level} setLevel={setLevel}/>:<small>预览后查看各档网格规模和内存估计。</small>}
  </>;
}

export function Setup(props: SetupProps) {
  const {edited,edit,doc,study:s,setStudy:set}=props;
  return <aside className="pcb-panel pcb-setup" aria-label="分析配置">
    <div className="pcb-tabs">{(['paths','materials','mesh'] as const).map((id,i)=>
      <button key={id} data-testid={'pcb-tab-'+id} aria-pressed={edited===id} onClick={()=>edit(id)}>{['路径','材料','网格'][i]}</button>)}</div>
    <div className="pcb-scroll" key={edited}>
      <fieldset disabled={props.frozen}>
        {s.boardSha256!==doc.board.sha256 && <div className="pcb-warning" data-testid="pcb-source-stale">
          <strong>源板已变更</strong><p>原摘要 {s.boardSha256.slice(0,12)}<br/>现摘要 {doc.board.sha256.slice(0,12)}</p>
          请复核叠层、材料和所有接触映射。未匹配的端口必须手动重选。
          <button data-testid="pcb-rebind" disabled={!canRebind(doc.board,s)} onClick={()=>set({...s,boardSha256:doc.board.sha256})}>已复核，绑定新版</button>
        </div>}
        {edited==='paths'?<Paths {...props}/>:edited==='materials'?<Materials {...props}/>:<Mesh {...props}/>}
      </fieldset>
    </div>
  </aside>;
}

export function canRebind(board: Board, study: Study) {
  return study.paths.every(p=>[p.inlet,p.outlet,...p.probes.flat()].every(port=>
    board.copper[0]?.kind==='strip'?port.reference==='EDGE'&&['1','2'].includes(port.pin):resolvePort(board,port)>=0));
}
