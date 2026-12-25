import { useEffect, useMemo, useState } from 'react';
import type { useWorkspace } from './workspace.js';
import { binding, levelName, type Diagnostic, type Point, type Snapshot, type Study } from './model.js';
import { componentFocus, hitBoard, type Focus, type Selection } from './geometry.js';
import type { Quantity, View } from './fields.js';
import { pickLabel, withPort, type Editor, type Pick } from './Setup.js';
import type { Panel } from './Results.js';

export type Workspace=ReturnType<typeof useWorkspace>;
export type SceneController=ReturnType<typeof useScene>;

export function useScene(w:Workspace) {
  const {board,study:s,activeRun,diagnostic}=w;
  const [pathIndex,setPath]=useState(0);
  const [levelNumber,changeLevel]=useState(2);
  const [layer,setLayer]=useState(0);
  const [selection,select]=useState<Selection>();
  const [focus,zoom]=useState<Focus>();
  const [net,highlight]=useState('');
  const [panel,show]=useState<Panel>('info');
  const [edited,edit]=useState<Editor>('paths');
  const [pick,target]=useState<Pick>();
  const [cut,line]=useState<'query'|'add'>();
  const [section,mark]=useState<Point[]>();
  const [query,mean]=useState<number>();
  const [view,display]=useState<View>('layout');
  const [threshold,limit]=useState<number>();
  const [labels,tag]=useState(true);
  const [grid,dots]=useState(true);
  const [side,inspect]=useState<0|1>(0);
  const [page,navigate]=useState('dc');
  const index=pathIndex<(s?.paths.length??0)?pathIndex:0;
  const levels=s?.mesh.levels??1;
  const level=levelNumber<levels?levelNumber:levels-1;
  const path=s?.paths[index];
  const current=w.pair?(side===0?w.left:w.right):activeRun;
  const data=current?.record.paths[index]?.levels[level];
  const fields=w.pair?w.pair[side]:w.fieldsFor(index,level);
  const activeBoard=current?.board??board;
  const preview=w.currentPreview?.paths[index];
  const quantity:Quantity|undefined=view==='layout'||view==='mesh'?undefined:view;
  const readout=useMemo(()=>fields&&quantity?fields.summary(layer,quantity,threshold??Infinity):undefined,
    [fields,quantity,threshold,layer]);
  const scale=useMemo<[number,number]|undefined>(()=>{
    if (!readout || !quantity) return;
    let {min,max}=readout;
    if (w.pair) {
      const other=w.pair[side===0?1:0].summary(layer,quantity,Infinity);
      min=Math.min(min,other.min); max=Math.max(max,other.max);
    }
    return Number.isFinite(min)?[min,max]:undefined;
  },[readout,w.pair,quantity,side,layer]);
  const networks=useMemo(()=>board?[...new Set(board.copper.map(c=>c.net).filter(Boolean))]
    .sort((a,b)=>a.localeCompare(b,'zh-CN',{numeric:true})):[],[board]);
  const mode=pick?'请选择'+pickLabel(pick):cut?'点选截面'+(section?.length?'终点':'起点'):undefined;
  useEffect(()=>{ if (diagnostic) show('diagnostics'); },[diagnostic]);

  function stop() { target(undefined);line(undefined);mark(undefined);mean(undefined); }
  function reset(run?:Snapshot) {
    stop();highlight('');select(undefined);zoom(undefined);setLayer(0);setPath(0);
    changeLevel(run?run.record.study.mesh.levels-1:2);
    display('layout');edit('paths');show(run?'results':'info');w.setPair(undefined);inspect(0);
    limit(undefined);navigate('dc');
  }
  function replay(run:Snapshot|null) {
    w.setReplay(run);reset(run??undefined);
    w.say(run?'正在查看历史记录，当前编辑保留':'已返回当前分析');
  }
  function update(study:Study) {
    w.edit(study);display('layout');limit(undefined);
    line(undefined);mark(undefined);mean(undefined);
    if (selection?.cell!==undefined) select({...selection,cell:undefined});
    if (panel==='results'||panel==='vias') show('info');
  }
  function selectLayer(i:number) {
    setLayer(i);select(undefined);zoom(undefined);line(undefined);mark(undefined);mean(undefined);
  }
  function setIndex(i:number) {
    stop();setPath(i);select(undefined);display(w.currentPreview?'mesh':'layout');
    if (w.pair) {w.setPair(undefined);inspect(0);}
  }
  function setLevel(i:number) {
    stop();changeLevel(i);select(undefined);
    display(preview?'mesh':'layout');
  }
  function setPick(p?:Pick) {
    stop();target(p);show('info');display('layout');
  }
  function cutLine(kind:'query'|'add') {
    stop();line(kind);
    show(kind==='query'?'results':'info');
  }
  function locatePad(i:number) {
    const c=activeBoard?.copper[i]; if (!c) return;
    if (c.layer!==layer) selectLayer(c.layer);
    const at=c.pad?.center??c.polygon[0];
    select({copper:i,at});zoom({point:at,size:0.015});show('info');
  }
  function locateHole(i:number,preferred?:number) {
    const hole=activeBoard?.holes[i]; if (!hole || !activeBoard) return;
    const top=preferred??hole.layers[0];
    selectLayer(top);
    select({...hitBoard(activeBoard,top,hole.center),hole:i});
    zoom({point:hole.center,size:0.009});
  }
  function locate(id:string,pin?:string) {
    if (!board) {w.say('请先打开关联版图');return;}
    const b=componentFocus(board,id,pin);
    if (!b) {w.say('没有匹配的焊盘 · '+id);return;}
    navigate('dc');stop();w.setPair(undefined);inspect(0);display('layout');highlight('');
    const i=b.indices.find(k=>board.copper[k].layer===layer)??b.indices[0];
    selectLayer(board.copper[i].layer);
    select({copper:i,at:board.copper[i].pad!.center});
    zoom({point:b.point,size:Math.max(0.008,b.size)});show('info');edit('paths');
    w.say('已定位 '+id+' · '+b.indices.length+' 个匹配焊盘面');
  }
  function bindPort(p:Pick,i:number) {
    if (!board?.copper[i]?.pad || !s || !path || w.frozen || w.busy) return;
    update({...s,paths:s.paths.map((v,k)=>k===index?withPort(v,p,binding(board,i)):v)});
    target(undefined);edit('paths');w.say('已设置'+pickLabel(p));
  }
  async function selectPoint(at:Point,which:0|1=side) {
    if (w.busy || !board || !s) return;
    if (cut) {
      if (!section) {mark([at]);return;}
      const start=section[0];
      mark([start,at]);line(undefined);
      if (cut==='add') {
        update({...s,paths:s.paths.map((p,i)=>i!==index?p:{...p,sections:[...p.sections,{start,end:at,layer:board.layers[layer].name}]})});
        w.say('已添加截面，运行后查看法向均值');
      } else mean(await w.query(index,level,layer,start,at));
      return;
    }
    const b=w.pair?(which===0?w.left!:w.right!).board:board;
    const hit=hitBoard(b,layer,at);
    if (pick) {
      if (hit.copper===undefined || !b.copper[hit.copper].pad) {w.say('该位置没有可选焊盘，请切换图层或从列表选择');return;}
      bindPort(pick,hit.copper);
    }
    const f=w.pair?w.pair[which]:fields;
    const cell=view==='layout'?-1:f?.hit(layer,at)??-1;
    if (cell>=0) {
      hit.cell=cell;
      hit.copper??=f?.sources[cell]?.[0];
    }
    select(hit);show('info');inspect(which);
  }
  function peak() {
    if (!fields || !readout || readout.peak<0) return;
    const cell=readout.peak, at=fields.center(cell);
    select({at,cell,copper:fields.sources[cell][0]});zoom({point:at,size:0.008});show('info');
  }
  function goDiagnostic(d:Diagnostic) {
    if (!board) return;
    const key=d.object??'';
    if (d.net) highlight(d.net);
    const i=board.copper.findIndex(c=>c.id===key);
    const h=board.holes.findIndex(h=>h.id===key);
    if (h>=0) {locateHole(h);edit('materials');return;}
    if (i>=0) {locatePad(i);return;}
    const layerNumber=board.layers.findIndex(l=>l.name===key||key.endsWith('.'+l.name));
    if (layerNumber>=0) selectLayer(layerNumber);
    edit(key.startsWith('mesh')?'mesh':key.startsWith('material')||layerNumber>=0?'materials':'paths');
  }
  async function chooseView(next:View) {
    if (next!=='layout'&&!w.pair) {
      if (activeRun && !(next==='mesh'&&preview&&!fields)) {
        if (!await w.fetchFields(index,level)) return;
      } else if (!preview || next!=='mesh') return;
    }
    stop();display(next);select(undefined);
    if (view!==next) limit(undefined);
    if (!w.pair) show('info');
  }
  async function compareFields() {
    const i=(w.left?.record.paths[index]&&w.right?.record.paths[index])?index:0;
    if (!w.left || !await w.compareFields(i)) return;
    w.setReplay(w.left);
    stop();setPath(i);inspect(0);changeLevel(w.left.record.study.mesh.levels-1);
    highlight('');select(undefined);setLayer(0);zoom(undefined);limit(undefined);
    display('current');show('compare');
  }
  async function compute(action:'preview'|'run') {
    stop();
    if (!await w.compute(action)) return;
    select(undefined);changeLevel(levels-1);
    if (action==='run') {show('results');display('layout');}
    else {edit('mesh');display('mesh');show('info');}
  }
  const caption=activeRun?levelName(level,levels)+' · '+(activeRun.record.converged?'末两档收敛':levels===1?'未检查网格收敛':'末两档未收敛'):'';

  return {index,level,levels,path,panel,show,edited,edit,pick,setPick,selection,focus,
    layer,selectLayer,net,highlight,networks,grid,dots,labels,tag,view,chooseView,
    stop,update,reset,replay,mode,locate,locateHole,locatePad,bindPort,cutLine,section,query,
    caption,setIndex,setLevel,data,fields,activeBoard,readout,scale,quantity,threshold,limit,
    preview,selectPoint,peak,side,compareFields,goDiagnostic,page,navigate,compute};
}
