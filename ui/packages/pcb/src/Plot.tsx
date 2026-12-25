import { useMemo, useState } from 'react';
import { fmt, type Point } from './model.js';

export interface Series {name:string;color?:string;values:Point[]}
const palette=['#46d9cb','#ffbc5d','#83b9ff','#e99df3','#fe8b82','#ddeb82'];
export function chartScales(data:Series[],log:boolean) {
  let xmin=Infinity,xmax=-Infinity,ymin=Infinity,ymax=-Infinity;
  for (const series of data) for (const [x,y] of series.values) {
    if (!Number.isFinite(y) || !Number.isFinite(x) || (log&&x<=0)) continue;
    const a=log?Math.log10(x):x;
    xmin=Math.min(xmin,a);xmax=Math.max(xmax,a);
    ymin=Math.min(ymin,y);ymax=Math.max(ymax,y);
  }
  if (!Number.isFinite(xmin)) return;
  if (xmin===xmax) {xmin-=0.5;xmax+=0.5;}
  const pad=(ymax-ymin)*0.08||Math.abs(ymin)*0.05||1;
  ymin-=pad;ymax+=pad;
  const px=(x:number)=>92+582*((log?Math.log10(x):x)-xmin)/(xmax-xmin);
  const py=(y:number)=>216-193*(y-ymin)/(ymax-ymin);
  const read=(a:number)=>log?10**(xmin+(xmax-xmin)*a):xmin+(xmax-xmin)*a;
  return {px,py,read,ymin,ymax};
}

function compact(x:number) {
  if (!x) return '0';
  if (Math.abs(x)<1e-3 || Math.abs(x)>=1e5) return x.toExponential(2);
  return Number(x.toPrecision(4)).toString();
}

export function Plot({title,unit,xLabel,data,log=false,test,onIndex,activeIndex}:{
  title:string;unit:string;xLabel:string;data:Series[];log?:boolean;test:string;onIndex?:(index:number)=>void;activeIndex?:number;
}) {
  const [localIndex,setIx]=useState<number>();
  const ix=activeIndex??localIndex;
  const scales=useMemo(()=>chartScales(data,log),[data,log]);
  const paths=useMemo(()=>{
    if (!scales) return [];
    return data.map(({values})=>{
      let path='',next='M';
      for (const [x,y] of values) {
        if (!Number.isFinite(x)||!Number.isFinite(y)||(log&&x<=0)) {next='M';continue;}
        path+=next+scales.px(x).toFixed(2)+','+scales.py(y).toFixed(2);
        if (next==='M') path+='h0';
        next='L';
      }
      return path;
    });
  },[data,scales,log]);
  if (!scales) return <p>未提供 {title} 曲线。</p>;
  const {px,py,read,ymin,ymax}=scales;
  const points=data[0].values, sample=ix===undefined?undefined:points[ix];
  function move(value:number) {
    let distance=Infinity,nearest=-1;
    points.forEach(([x],i)=>{
      if (log && x<=0) return;
      const d=Math.abs(px(x)-value);
      if (d<distance) {distance=d;nearest=i;}
    });
    if (nearest>=0) {setIx(nearest);onIndex?.(nearest);}
  }
  return <div className="pcb-plot" data-testid={'pcb-plot-'+test}>
    <div className="pcb-plot-title"><strong>{title} · {unit}</strong><span>{xLabel}{log?' · 对数轴':''}</span></div>
    <div className="pcb-plot-tags">
      {data.map((d,i)=><span key={i} style={{color:d.color??palette[i%palette.length]}}>{d.name}</span>)}
    </div>
    <svg viewBox="0 0 720 250" role="img" aria-label={title} tabIndex={0}
      onPointerMove={e=>{
        const svg=e.currentTarget;
        const matrix=svg.getScreenCTM();
        if (matrix) move(new DOMPoint(e.clientX,e.clientY).matrixTransform(matrix.inverse()).x);
      }}
      onKeyDown={e=>{
        if (e.key!=='ArrowLeft'&&e.key!=='ArrowRight') return;
        e.preventDefault();
        const first=log?points.findIndex(([x])=>x>0):0;
        const n=Math.max(first,Math.min(points.length-1,(ix??first)+(e.key==='ArrowLeft'?-1:1)));
        setIx(n);onIndex?.(n);
      }}>
      {[0,1,2,3,4,5].map(t=>{
        const x=read(t/5),y=ymin+(ymax-ymin)*t/5;
        return <g key={t}>
          <path stroke="#31495d" d={'M92 '+py(y)+'H674 M'+px(x)+' 23V216'}/>
          <text x={79} y={py(y)+5} textAnchor="end">{compact(y)}</text>
          <text x={px(x)} y={239} textAnchor="middle">{compact(x)}</text>
        </g>;
      })}
      {paths.map((d,i)=><path key={i} d={d} fill="none" stroke={data[i].color??palette[i%palette.length]} strokeWidth={1.7} strokeLinecap="round" vectorEffect="non-scaling-stroke"/>)}
      {sample && (!log||sample[0]>0) && <path stroke="#e4f4fb" strokeDasharray="4 3" d={'M'+px(sample[0])+' 23V216'}/>}
    </svg>
    <small>{!sample?'在曲线上移动指针或用左右方向键查看原始读数':
      [fmt(sample[0],8)+' '+xLabel,...data.map(d=>d.values[ix!]?.[0]===sample[0]?d.name+' '+fmt(d.values[ix!][1],8)+' '+unit:'')].filter(Boolean).join(' · ')}</small>
  </div>;
}
