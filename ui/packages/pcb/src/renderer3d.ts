import {
  BackSide, Box3, Box3Helper, CanvasTexture, Color, DirectionalLight, DoubleSide, FrontSide,
  Group, HemisphereLight, Mesh, MeshBasicMaterial, MeshStandardMaterial, OrthographicCamera,
  PCFSoftShadowMap, Raycaster, RingGeometry, Scene, SRGBColorSpace, Vector2, Vector3,
  WebGLRenderer, type BufferGeometry, type Material,
} from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';
import { makeCloud } from './nearCloud.js';
import { samplePlane, fieldUnit, type NearOverlay } from './nearField.js';
import type { Board, Point } from './model.js';
import { artwork, coordinates, modelsFor, modelKey, sourceFor, substrate } from './boardGeometry3d.js';

export type View3D='iso'|'back'|'top';
export interface Heat3D {
  layer:number; texture:HTMLCanvasElement; selected?:Point; label:string;
  onPick:(point:Point)=>void;
  sample:(layer:number,point:Point)=>string;
  scale:{min:string;max:string;unit:string};
  stack?:{textures:HTMLCanvasElement[];names:string[];pick:(layer:number,point:Point)=>void};
}
type Hooks={
  select:(ref:string)=>void;
  hover:(text:string,x:number,y:number)=>void;
  lost:()=>void;
  spot:(i:number,x:number,y:number)=>void;
  tag:(i:number,x:number,y:number,shown:boolean)=>void;
};
export type Viewer=Awaited<ReturnType<typeof createViewer>>;

export async function createViewer(canvas:HTMLCanvasElement, board:Board, hooks:Hooks, signal:AbortSignal) {
  const parts=modelsFor(board).map(p=>({...p,source:sourceFor(p)}));
  const library=new Map<string,Mesh<BufferGeometry,MeshStandardMaterial>>();
  if (parts.length) {
    const url=new URL('./ekaModels.glb',import.meta.url);
    const response=await fetch(url,{signal});
    if (!response.ok) throw Error('读取离线三维模型包失败，请检查安装目录。');
    const gltf=await new GLTFLoader().parseAsync(await response.arrayBuffer(),'');
    gltf.scene.traverse(node=>{
      if (node instanceof Mesh && node.userData.key) library.set(node.userData.key,node);
    });
    for(const part of parts) if(!library.has(modelKey(part))) throw Error('缺少封装模型 · '+part.ref);
  }
  signal.throwIfAborted();
  const {width,height,depth,ox,oy,toBoard,toWorld}=coordinates(board);
  const size=Math.max(width,height);
  const {face,body,cuts}=substrate(board);
  const context=canvas.getContext('webgl2',{antialias:true,alpha:true,preserveDrawingBuffer:true});
  if(!context) throw Error('WebGL 2 不可用，请检查 WebView2 和显卡驱动。');
  const gl=new WebGLRenderer({canvas,context,alpha:true,antialias:true,preserveDrawingBuffer:true});
  gl.setPixelRatio(Math.min(2,window.devicePixelRatio||1));
  gl.shadowMap.enabled=true;
  gl.shadowMap.type=PCFSoftShadowMap;
  gl.shadowMap.autoUpdate=false;
  const scene=new Scene();
  const camera=new OrthographicCamera(-1,1,1,-1,0.01,size*100);
  camera.up.set(0,0,1);
  camera.position.set(0,-1,1);
  const orbit=new OrbitControls(camera,canvas);
  orbit.zoomToCursor=true;
  orbit.screenSpacePanning=true;
  orbit.rotateSpeed=0.8;
  orbit.minZoom=0.25;
  orbit.maxZoom=48;
  const ambient=new HemisphereLight(0xf5faff,0xd9e7fa,1.65);
  ambient.position.set(0,0,1);
  const key=new DirectionalLight(0xfff7e8,2.5);
  key.position.set(-0.6*size,0.55*size,1.2*size);
  key.castShadow=true;
  key.shadow.mapSize.set(2048,2048);
  Object.assign(key.shadow.camera,{left:-size,right:size,top:size,bottom:-size,near:0.01,far:4*size});
  key.shadow.normalBias=size*0.001;
  key.shadow.bias=-0.00012;
  const fill=new DirectionalLight(0xe3efff,1.7);
  fill.position.set(size,-size,-size);
  const rim=new DirectionalLight(0xc0e3ff,0.95);
  rim.position.set(size,0.3*size,0.4*size);
  scene.add(ambient,key,fill,rim);
  const edge=new MeshStandardMaterial({color:0xb79865,roughness:0.76,side:DoubleSide});
  const core=new Mesh(body,[edge]);
  core.castShadow=true;
  scene.add(core);
  const components=new Group();
  const instances=new Map<string,Mesh<BufferGeometry,MeshStandardMaterial>>();
  const index=new Map(parts.map(p=>[p.ref,p]));
  for(const p of parts) {
    const item=library.get(modelKey(p))!;
    // GLB 的节点变换用于外部查看器，封装局部几何与板坐标都已采用毫米。
    const mesh=new Mesh(item.geometry,item.material);
    mesh.position.set(p.x-ox,oy-p.y,p.back?-depth:0);
    mesh.rotateZ(p.angle*Math.PI/180);
    if(p.back) mesh.rotateX(Math.PI);
    mesh.name=p.ref;
    mesh.castShadow=mesh.receiveShadow=true;
    components.add(mesh);
    instances.set(p.ref,mesh);
  }
  const selection=new Box3Helper(new Box3(),new Color(0x64ecff));
  selection.visible=false;
  const highlight=new MeshStandardMaterial({vertexColors:true,emissive:0x0097c4,side:DoubleSide});
  scene.add(components,selection);

  const probe=new Group();
  for(const [inner,outer,color] of [[0.66,1.15,0x152238],[0.81,1,0xffffff],[0,0.2,0xffffff]]) {
    const ring=new Mesh(new RingGeometry(inner,outer,40),
      new MeshBasicMaterial({color,side:DoubleSide,depthTest:false,depthWrite:false}));
    ring.renderOrder=10+probe.children.length;
    probe.add(ring);
  }
  probe.visible=false;
  scene.add(probe);
  const surfaces:Mesh<BufferGeometry,MeshBasicMaterial|MeshStandardMaterial>[]=[];
  const textures=new Map<HTMLCanvasElement,CanvasTexture>();
  function texture(image:HTMLCanvasElement) {
    if(!textures.has(image)) {
      const map=new CanvasTexture(image);
      map.colorSpace=SRGBColorSpace;
      map.anisotropy=Math.min(8,gl.capabilities.getMaxAnisotropy());
      textures.set(image,map);
    }
    return textures.get(image)!;
  }
  function clearSurfaces() {
    for(const s of surfaces) {scene.remove(s);s.material.dispose();}
    surfaces.length=0;
    for(const t of textures.values()) t.dispose();
    textures.clear();
  }
  function surface(image:HTMLCanvasElement,z:number,layer:number,side:typeof DoubleSide|typeof FrontSide|typeof BackSide) {
    const map=texture(image);
    const material=heat&&!onBoard ? new MeshBasicMaterial({map,side,alphaTest:0.48,toneMapped:false})
      :new MeshStandardMaterial({map,side,roughness:0.64,metalness:0.06});
    const mesh=new Mesh(face,material);
    mesh.userData.layer=layer;
    mesh.position.z=z;
    mesh.receiveShadow=!heat||onBoard;
    scene.add(mesh);surfaces.push(mesh);
  }

  // 整板热图是透明的板面涂层，保留丝印、焊盘、元件和独立的板温色标。
  const films:Mesh<BufferGeometry,MeshBasicMaterial>[]=[];
  function clearFilms() {
    for(const film of films) {scene.remove(film);film.material.map?.dispose();film.material.dispose();}
    films.length=0;
  }
  function cover(field?:Heat3D) {
    clearFilms();
    if(!field) return;
    const map=new CanvasTexture(field.texture);
    map.colorSpace=SRGBColorSpace;
    for(const back of [false,true]) {
      const film=new Mesh(face,new MeshBasicMaterial({map,side:back?BackSide:FrontSide,
        transparent:true,depthWrite:false,toneMapped:false,polygonOffset:true,polygonOffsetFactor:-1,polygonOffsetUnits:-2}));
      film.position.z=back?-depth:0;
      film.renderOrder=1;
      scene.add(film);films.push(film);
    }
  }
  let onBoard=false,near:NearOverlay|undefined,cloud:ReturnType<typeof makeCloud>|undefined;
  let heat:Heat3D|undefined, stacked=false, labels=true, chosen='';
  let span=0, initialized=false, fitting=true, updating=false;
  let radius=size*4;
  function draw() {
    if(!initialized||signal.aborted||updating) return;
    if(probe.visible) {
      if(near) probe.position.z=near.heightMm;
      else if(!stacked) probe.position.z=camera.position.z>=orbit.target.z?0:-depth;
      probe.quaternion.copy(camera.quaternion);
      probe.scale.setScalar(10*(camera.top-camera.bottom)/camera.zoom/Math.max(canvas.clientHeight,1));
    }
    gl.render(scene,camera);
    if(near) {
      const {heightMm,peaks}=near;
      peaks.forEach(({point},i)=>{
        const {x,y}=toWorld(point);
        const ndc=new Vector3(x,y,heightMm).project(camera);
        hooks.spot(i,(ndc.x+1)*canvas.clientWidth/2,(1-ndc.y)*canvas.clientHeight/2);
      });
    }
    if (stacked) {
      // 在每个切片投影的左侧边缘标注层名。正视时层重叠，避免叠印标签。
      let last=-Infinity;
      const w=canvas.clientWidth,h=canvas.clientHeight;
      surfaces.forEach((s,i)=>{
        let left=Infinity,y=0;
        for (const dx of [-1,1]) for (const dy of [-1,1]) {
          const p=new Vector3(dx*width/2,dy*height/2,s.position.z).project(camera);
          if (p.x<left) {left=p.x;y=p.y;}
        }
        const x=(1+left)*w/2,top=(1-y)*h/2;
        const shown=x>=48&&x<w&&top>10&&top<h-10&&Math.abs(top-last)>22;
        hooks.tag(i,x,top,shown);
        if(shown) last=top;
      });
    }
  }
  function aspect() {return (canvas.clientWidth||1)/(canvas.clientHeight||1);}
  function fit() {
    updating=true;
    const dir=camera.position.clone().sub(orbit.target).normalize();
    orbit.target.set(0,0,-depth/2);
    camera.position.copy(orbit.target).addScaledVector(dir,radius);
    camera.zoom=1;
    orbit.update();camera.updateMatrixWorld();
    const box=new Box3();
    function include(mesh:Mesh) {
      if (!mesh.geometry.boundingBox) mesh.geometry.computeBoundingBox();
      mesh.updateWorldMatrix(true,false);
      const m=camera.matrixWorldInverse.clone().multiply(mesh.matrixWorld);
      box.union(mesh.geometry.boundingBox!.clone().applyMatrix4(m));
    }
    for(const mesh of surfaces) include(mesh);
    if(cloud) include(cloud.body);
    if(components.visible) for(const mesh of instances.values()) include(mesh);
    // 竖屏下视口宽度先耗尽，给层名和纵向色标留出独立空间，板心仍在画布中心。
    const w=Math.max(1,canvas.clientWidth);
    const gutter=heat||near?Math.min(88,w*0.17):0;
    const halfWidth=Math.max(Math.abs(box.min.x),Math.abs(box.max.x));
    const halfHeight=Math.max(Math.abs(box.min.y),Math.abs(box.max.y));
    span=Math.max(halfWidth/aspect()*Math.max(1.1,w/(w-2*gutter)),halfHeight*1.1);
    fitting=true;
    updating=false;
    resizeLens();
  }
  function resizeLens() {
    camera.top=span;camera.bottom=-span;
    camera.right=span*aspect();camera.left=-camera.right;
    camera.updateProjectionMatrix();draw();
  }
  function preset(mode:View3D) {
    const dir=mode==='iso' ? new Vector3(0.42,-1,stacked?0.58:near?1.06:1.38) : new Vector3(0,-0.00001,mode==='top'?1:-1);
    camera.position.copy(orbit.target).addScaledVector(dir.normalize(),radius);
    fit();
  }
  function zoom(factor:number) {
    camera.zoom=Math.max(orbit.minZoom,Math.min(orbit.maxZoom,camera.zoom*factor));
    fitting=false;camera.updateProjectionMatrix();draw();
  }
  function resize() {
    if(!canvas.clientWidth||!canvas.clientHeight) return;
    gl.setSize(canvas.clientWidth,canvas.clientHeight,false);
    if(initialized&&fitting) fit();
    else resizeLens();
  }
  function mark(ref:string,focus=false) {
    if(chosen && chosen!==ref) {
      const old=index.get(chosen)!;
      instances.get(chosen)!.material=library.get(modelKey(old))!.material;
    }
    const item=instances.get(ref);
    chosen=item?ref:'';
    selection.visible=!!item&&components.visible;
    if(item) {
      item.material=highlight;
      selection.box.setFromObject(item).expandByScalar(0.24);
      if(focus) {
        const back=index.get(ref)!.back;
        const dir=new Vector3(-0.24,-0.48,back?-1.6:1.6).normalize();
        selection.box.getCenter(orbit.target);
        camera.position.copy(orbit.target).addScaledVector(dir,radius);
        const d=selection.box.getSize(new Vector3()).length();
        camera.zoom=Math.min(12,Math.max(1.35,span*Math.min(1,aspect())/Math.max(d*1.2,size*0.08)));
        fitting=false;camera.updateProjectionMatrix();orbit.update();
      }
    }
    draw();
  }
  function update(field:Heat3D|undefined,partsVisible:boolean,textVisible:boolean,ref:string,
    overlay?:NearOverlay,assembly=false,heatAlpha=0.76) {
    const cloudChanged=!!near!==!!overlay;
    if(cloud?.grid!==overlay?.grid) {
      cloud?.dispose();
      cloud=overlay?makeCloud(scene,overlay):undefined;
    }
    near=overlay;
    if(overlay) cloud!.update(overlay);
    if(assembly&&field?.texture!==heat?.texture) cover(field);
    for(const film of films) film.material.opacity=heatAlpha;
    onBoard=assembly;
    const stack=field?.stack;
    const reframe=!initialized||stacked!==!!stack;
    const remap=reframe||labels!==textVisible||(!onBoard&&(stack ? stack.textures!==heat?.stack?.textures :
      field?.texture!==heat?.texture||field?.layer!==heat?.layer));
    heat=field;labels=textVisible;stacked=!!stack;
    radius=size*4+size*0.4*(stack?.textures.length??0);
    const visible=partsVisible&&!stacked;
    if(remap||components.visible!==visible) gl.shadowMap.needsUpdate=true;
    components.visible=visible;
    core.visible=!stacked;
    key.castShadow=!heat||onBoard;
    if(remap) {
      clearSurfaces();
      if(stack) {
        stack.textures.forEach((img,i)=>{
          const z=((stack.textures.length-1)/2-i)*size*0.26-depth/2;
          surface(img,z,i,DoubleSide);
        });
      } else if(field&&!onBoard) {
        surface(field.texture,0,field.layer,FrontSide);
        surface(field.texture,-depth,field.layer,BackSide);
      } else {
        surface(artwork(board,false,labels),0,0,FrontSide);
        surface(artwork(board,true,labels),-depth,board.layers.length-1,BackSide);
      }
    }
    const at=near?near.selected:field?.selected;
    probe.visible=!!at;
    if(at) {
      const point=toWorld(at);
      probe.position.set(point.x,point.y,stack?surfaces[field!.layer]?.position.z??0:0);
    }
    initialized=true;
    if(reframe||cloudChanged) preset('iso');
    else if(onBoard&&fitting) fit();
    mark(ref);
  }

  // 按击中网格回算板坐标。拾取热层时跳过元件，返回求解单元的坐标系。
  const ray=new Raycaster();
  const start=new Vector2();
  function hit(e:PointerEvent|MouseEvent) {
    const box=canvas.getBoundingClientRect();
    ray.setFromCamera(new Vector2(2*(e.clientX-box.left)/box.width-1,1-2*(e.clientY-box.top)/box.height),camera);
    if(cloud) return ray.intersectObject(cloud.plane,false)[0];
    const targets:Mesh[]=[...surfaces];
    if(!heat&&components.visible) targets.push(...instances.values());
    return ray.intersectObjects(targets,false)[0];
  }
  function click(e:MouseEvent) {
    if(!initialized||e.button!==0||start.distanceTo(new Vector2(e.clientX,e.clientY))>4) return;
    const match=hit(e);
    if(near&&match) {
      const p=toBoard(match.point.x,match.point.y);
      near.pick(p);
      heat?.onPick(p);
      return;
    }
    if(!heat) {hooks.select(match?.object.name??'');return;}
    if(!match) return;
    const p=toBoard(match.point.x,match.point.y);
    if(heat.stack) heat.stack.pick(match.object.userData.layer,p);
    else heat.onPick(p);
  }
  function hover(e:PointerEvent) {
    if(!initialized||e.buttons) return;
    const match=hit(e);
    const part=index.get(match?.object.name??'');
    let title=part?part.ref+' · '+part.value:'';
    if(near&&match) {
      const p=toBoard(match.point.x,match.point.y);
      const value=samplePlane(near.grid,near.heightMm,p);
      title=[near.quantity+' '+Number(value.toPrecision(5))+' '+fieldUnit(near.quantity),
        heat?.sample(heat.layer,p),p.map(v=>(v*1000).toFixed(2)).join(' × ')+' mm'].filter(Boolean).join(' · ');
    } else if(heat&&match) {
      const p=toBoard(match.point.x,match.point.y);
      const layer=match.object.userData.layer;
      const name=[heat.stack?.names[layer]??heat.label,heat.sample(layer,p)].filter(Boolean).join(' · ');
      title=name+' · '+p.map(v=>(v*1000).toFixed(2)).join(' × ')+' mm';
    }
    canvas.style.cursor=title?'pointer':'grab';
    hooks.hover(title,e.offsetX,e.offsetY);
  }
  const options={signal};
  canvas.addEventListener('pointerdown',e=>{start.set(e.clientX,e.clientY);hooks.hover('',0,0);},options);
  canvas.addEventListener('pointermove',hover,options);
  canvas.addEventListener('pointerleave',()=>hooks.hover('',0,0),options);
  canvas.addEventListener('click',click,options);
  canvas.addEventListener('webglcontextlost',hooks.lost,options);
  orbit.addEventListener('change',()=>{if(!updating) {fitting=false;draw();}});
  const observer=new ResizeObserver(resize);
  observer.observe(canvas);resize();
  signal.addEventListener('abort',()=>{
    observer.disconnect();orbit.dispose();clearSurfaces();clearFilms();cloud?.dispose();
    const materials=new Set<Material>([edge,highlight]);
    const geometries=new Set<BufferGeometry>([body,face]);
    for(const item of library.values()) {
      materials.add(item.material);geometries.add(item.geometry);
    }
    for(const item of probe.children) if(item instanceof Mesh) {
      materials.add(item.material);geometries.add(item.geometry);
    }
    for(const mat of materials) mat.dispose();
    for(const g of geometries) g.dispose();
    selection.dispose();key.dispose();gl.dispose();
    // 卸载后立即释放 WebGL 上下文，避免频繁切页耗尽图形设备配额。
    if (!canvas.isConnected) gl.forceContextLoss();
  },{once:true});
  return {parts,width,height,depth,cuts,preset,zoom,fit,mark,update};
}
