import { useEffect, useMemo, useRef, useState } from 'react';
import { draw, type Scene } from './draw.js';
import { boardBounds, projection, clamp, type Focus, type Camera } from './geometry.js';
import { fmt, mm, type Point } from './model.js';

interface Props extends Scene {
  focus?: Focus;
  onPoint(p:Point): void;
  mode?: string;
  title?: string;
  side?: 'a' | 'b';
}

export function BoardCanvas(props: Props) {
  const { board, onPoint, focus, mode, title, side, layer, net, view, path, range,
    fields, preview, labels, grid, selection, section }=props;
  const ref=useRef<HTMLCanvasElement>(null);
  const extent=useMemo(()=>boardBounds(board),[board]);
  const [size,resize]=useState([0,0]);
  const [width,height]=size;
  const [camera,setCamera]=useState<Camera>({zoom:1,center:extent.center});
  const cursor=useRef<HTMLSpanElement>(null);
  const drag=useRef<{point:Point; center:Point; panned:boolean} | null>(null);
  const t=useMemo(()=>projection(extent,width,height,camera),[extent,width,height,camera]);
  const min=range?.[0], max=range?.[1];
  useEffect(()=>{
    const canvas=ref.current!;
    const measure=()=>resize([canvas.clientWidth,canvas.clientHeight]);
    const observer=new ResizeObserver(measure);
    observer.observe(canvas);
    measure();
    return ()=>observer.disconnect();
  },[]);
  useEffect(()=>{
    if (focus) {
      setCamera({zoom:clamp(Math.min(extent.width,extent.height)/Math.max(focus.size,0.0004),1.25,100),center:focus.point});
    } else setCamera({zoom:1,center:extent.center});
  },[extent,focus]);
  useEffect(()=>{
    const canvas=ref.current!;
    const wheel=(e:WheelEvent)=>{
      e.preventDefault();
      const box=canvas.getBoundingClientRect();
      setCamera(previous=>projection(extent,width,height,previous)
        .zoomBy(Math.exp(-Math.sign(e.deltaY)*0.2),[e.clientX-box.left,e.clientY-box.top]));
    };
    canvas.addEventListener('wheel',wheel,{passive:false});
    return ()=>canvas.removeEventListener('wheel',wheel);
  },[extent,width,height]);
  useEffect(()=>{
    if (!width || !height) return;
    const canvas=ref.current!;
    const frame=requestAnimationFrame(()=>{
      const ctx=canvas.getContext('2d');
      if (!ctx) return;
      const density=Math.min(2,window.devicePixelRatio||1);
      canvas.width=Math.round(width*density); canvas.height=Math.round(height*density);
      ctx.setTransform(density,0,0,density,0,0);
      draw(ctx,{board,layer,net,view,path,fields,preview,labels,grid,selection,section,
        range:min!=null&&max!=null?[min,max]:undefined},t,width,height);
    });
    return ()=>cancelAnimationFrame(frame);
  },[board,layer,net,view,path,fields,preview,labels,grid,selection,section,t,width,height,min,max]);

  return <div className="pcb-canvas-frame" data-side={side}>
    <canvas ref={ref} data-testid={side?'pcb-canvas-'+side:'pcb-canvas'} data-layer={board.layers[layer]?.name}
      data-zoom={camera.zoom} data-view={view} data-focus={selection?.copper!==undefined?board.copper[selection.copper]?.id:undefined}
      aria-label={'PCB '+board.layers[layer]?.name+' 版图'} style={{cursor:mode?'crosshair':'grab'}}
      onPointerDown={e=>{
        if (e.button!==0 && e.button!==1) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current={point:[e.clientX,e.clientY], center:camera.center, panned:e.button===1};
      }}
      onPointerMove={e=>{
        const d=drag.current;
        const r=e.currentTarget.getBoundingClientRect();
        if (cursor.current) cursor.current.textContent=mm(t.toBoard([e.clientX-r.left,e.clientY-r.top]));
        if (!d || !e.currentTarget.hasPointerCapture(e.pointerId)) return;
        const dx=e.clientX-d.point[0], dy=e.clientY-d.point[1];
        if (d.panned || Math.hypot(dx,dy)>3) {
          d.panned=true;
          setCamera({zoom:camera.zoom, center:[d.center[0]-dx/t.scale,d.center[1]-dy/t.scale]});
        }
      }}
      onPointerCancel={()=>{drag.current=null;}}
      onPointerUp={e=>{
        const d=drag.current;
        drag.current=null;
        if (!d || d.panned) return;
        const r=e.currentTarget.getBoundingClientRect();
        onPoint(t.toBoard([e.clientX-r.left,e.clientY-r.top]));
      }}/>
    <div className="pcb-camera">
      <button data-testid="pcb-fit" onClick={()=>setCamera({zoom:1,center:extent.center})}>适应板框</button>
      <button aria-label="缩小" data-testid="pcb-zoom-out" onClick={()=>setCamera(t.zoomBy(0.8,[width/2,height/2]))}>−</button>
      <span>{fmt(camera.zoom*100,0)}%</span>
      <button aria-label="放大" data-testid="pcb-zoom-in" onClick={()=>setCamera(t.zoomBy(1.25,[width/2,height/2]))}>＋</button>
    </div>
    {title && <strong className="pcb-canvas-title">{title}</strong>}
    {mode && <span className="pcb-pick-label">{mode}</span>}
    <span className="pcb-coordinates" ref={cursor} />
  </div>;
}
