import {
  BoxGeometry, Color, Data3DTexture, DoubleSide, EdgesGeometry, LinearFilter,
  LineBasicMaterial, LineSegments, Mesh, PlaneGeometry, RedFormat, Scene,
  ShaderMaterial, Vector3,
} from 'three';
import { dynamicRangeDb, fieldStops, type NearOverlay } from './nearField.js';

// 两个图元共用体纹理。提高或降低探头仅移动切面，不改变全体色标或场的物理高度。
// 网格索引与纹素中心对齐，KiCad 的 Y 正向对应纹理的下一行。
const vertexShader=`
  varying vec3 world;
  void main(){
    vec4 w=modelMatrix*vec4(position,1.);
    world=w.xyz;
    gl_Position=projectionMatrix*viewMatrix*w;
  }`;
const fragmentShader=`
  precision highp sampler3D;
  uniform sampler3D volume;
  uniform vec3 extent;
  uniform vec3 cells;
  uniform vec3 ramp[7];
  uniform float strength;
  varying vec3 world;
  float scalar(vec3 p){
    p.y=1.-p.y;
    return texture(volume,(clamp(p,0.,1.)*(cells-1.)+.5)/cells).r;
  }
  vec3 palette(float t){
    float x=clamp(t*6.,0.,5.99999);
    int i=int(floor(x));
    return mix(ramp[i],ramp[i+1],fract(x));
  }
  void main(){
    vec3 origin=vec3(world.xy,world.z-1.)/extent+vec3(.5,.5,0.);
    #ifdef IS_SLICE
      float t=scalar(origin);
      float f=t*9.;
      float edge=1.-smoothstep(0.,max(.01,1.3*fwidth(f)),abs(fract(f+.5)-.5));
      vec3 col=mix(palette(t),vec3(.87,.97,1.),edge*.20);
      float alpha=strength*(.11+.75*smoothstep(.02,.76,t));
      gl_FragColor=vec4(col,alpha);
    #else
      // 正交相机的视线与像素位置无关。仅在与空气采样盒相交的线段上前向积分。
      vec3 d=-vec3(viewMatrix[0][2],viewMatrix[1][2],viewMatrix[2][2]);
      vec3 ray=d/extent;
      vec3 farPlane=mix(vec3(0.),vec3(1.),step(vec3(0.),ray));
      vec3 path=abs(farPlane-origin)/max(abs(ray),vec3(.0000001));
      float stepMm=min(path.x,min(path.y,path.z))/64.;
      vec3 delta=ray*stepMm;
      vec3 p=origin+delta*.5;
      vec4 acc=vec4(0.);
      for(int j=0;j<64;j++){
        float t=scalar(p);
        float opacity=(.07*smoothstep(.39,.69,t)+.5*smoothstep(.62,.96,t))*strength;
        float weight=(1.-acc.a)*(1.-exp(-opacity*stepMm));
        acc.rgb+=palette(t)*weight;
        acc.a+=weight;
        if(acc.a>.985) break;
        p+=delta;
      }
      if(acc.a<.004) discard;
      gl_FragColor=vec4(acc.rgb/acc.a,acc.a);
    #endif
    #include <colorspace_fragment>
  }`;

export function makeCloud(scene:Scene,field:NearOverlay) {
  const {grid}=field;
  const w=grid.width*1000,h=grid.height*1000,z=grid.nz-1;
  const bytes=new Uint8Array(grid.values.length);
  if(grid.max>0) grid.values.forEach((v,i)=>{
    bytes[i]=Math.round(255*Math.max(0,1+20*Math.log10(v/grid.max)/dynamicRangeDb));
  });
  const texture=new Data3DTexture(bytes,grid.nx,grid.ny,grid.nz);
  texture.format=RedFormat;
  texture.minFilter=texture.magFilter=LinearFilter;
  texture.needsUpdate=true;
  const uniforms={
    volume:{value:texture},extent:{value:new Vector3(w,h,z)},cells:{value:new Vector3(grid.nx,grid.ny,grid.nz)},
    ramp:{value:fieldStops.map(c=>new Color(c))},strength:{value:1},
  };
  const shader={uniforms,vertexShader,fragmentShader,transparent:true,depthWrite:false,toneMapped:false};
  const body=new Mesh(new BoxGeometry(w,h,z),new ShaderMaterial(shader));
  body.position.z=1+z/2;body.renderOrder=4;
  const plane=new Mesh(new PlaneGeometry(w,h),new ShaderMaterial({...shader,side:DoubleSide,defines:{IS_SLICE:1}}));
  plane.renderOrder=3;
  const border=new LineSegments(new EdgesGeometry(plane.geometry),
    new LineBasicMaterial({color:0x99e8ff,transparent:true,opacity:0.65,depthWrite:false}));
  border.renderOrder=5;
  scene.add(plane,border,body);
  function update(next:NearOverlay) {
    plane.position.z=border.position.z=next.heightMm;
    plane.visible=border.visible=next.mode!=='volume';
    body.visible=next.mode!=='slice';
    uniforms.strength.value=next.opacity;
  }
  function dispose() {
    for(const mesh of [body,plane,border]) {
      scene.remove(mesh);mesh.geometry.dispose();mesh.material.dispose();
    }
    texture.dispose();
  }
  return {plane,body,grid,update,dispose};
}
